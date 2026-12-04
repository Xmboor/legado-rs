//! 检索调度：有界工作池 + 响应时间优先级 + 超时预算 + 提前收敛 + 流式回传。
//!
//! 安卓端 legado 的搜索是「所有书源一起开协程，等全部结束再汇总」，实际体验是
//! 慢源把整页拖死。这里的策略：
//!
//! 1. **有界池**：并发度 = 池大小（默认 `min(源数, CPU×4, 32)`），避免几十上百源
//!    同时打满连接与 CPU（正则/JS 解析是 CPU 活，无界并发只会互相拖慢）。
//! 2. **优先级**：按 EWMA 响应时间把快源排前面，快源先回结果。
//! 3. **超时预算**：整次搜索一个 deadline，到点不再派发新任务，已回的结果照常展示。
//! 4. **提前收敛**：结果数达标或用户取消，立刻停止派发。
//! 5. **流式回传**：每来一个源的结果就回调，UI 边到边渲染，不等最慢的那个。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// 每源响应统计（EWMA），用于下次检索的派发顺序
#[derive(Default, Clone)]
pub struct SourceStats {
    inner: Arc<Mutex<HashMap<String, Stat>>>,
}

#[derive(Clone, Copy, Default)]
struct Stat {
    ewma_ms: f64,
    ok: u32,
    fail: u32,
}

impl SourceStats {
    pub fn record(&self, key: &str, elapsed: Duration, ok: bool) {
        let ms = elapsed.as_secs_f64() * 1000.0;
        let mut g = self.inner.lock().unwrap();
        let e = g.entry(key.to_string()).or_default();
        // α=0.3：既跟上站点波动，又不会被单次抖动彻底带偏
        e.ewma_ms = if e.ewma_ms == 0.0 {
            ms
        } else {
            e.ewma_ms * 0.7 + ms * 0.3
        };
        if ok {
            e.ok += 1;
        } else {
            e.fail += 1;
        }
    }

    pub fn score(&self, key: &str) -> f64 {
        let g = self.inner.lock().unwrap();
        match g.get(key) {
            // 未知源给个中性值，排在已知快源之后、慢源之前
            None => 3000.0,
            Some(s) => {
                let fail_rate = s.fail as f64 / (s.ok + s.fail).max(1) as f64;
                s.ewma_ms * (1.0 + fail_rate * 4.0)
            }
        }
    }
}

/// 有界池派发结果
pub struct DispatchReport {
    pub started: usize,
    pub finished: usize,
    pub stopped_early: bool,
    pub elapsed: Duration,
}

/// 在 `concurrency` 个 worker 线程里跑 `tasks`，每条结果即时回调。
///
/// - `should_stop`：返回 true 时不再派发新任务（正在跑的让它跑完）
/// - `deadline`：绝对时刻，超过后停止派发
/// - `on_result`：在调用线程执行（不是 worker），因此回调里可以直接碰 UI 状态
pub fn dispatch<T, R, F, On>(
    tasks: Vec<T>,
    concurrency: usize,
    deadline: Option<Instant>,
    should_stop: &AtomicBool,
    mut work: F,
    mut on_result: On,
) -> DispatchReport
where
    T: Send + 'static,
    R: Send + 'static,
    F: FnMut(T) -> R + Send + Clone + 'static,
    On: FnMut(R),
{
    let started_at = Instant::now();
    let total = tasks.len();
    let workers = concurrency.clamp(1, total.max(1));
    let queue = Arc::new(Mutex::new(tasks));
    let finished = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = channel::<R>();

    thread::scope(|scope| {
        for _ in 0..workers {
            let queue = queue.clone();
            let mut work = work.clone();
            let tx: Sender<R> = tx.clone();
            let finished = finished.clone();
            let deadline = deadline.clone();
            scope.spawn(move || loop {
                if should_stop.load(Ordering::Relaxed) {
                    break;
                }
                if let Some(d) = deadline {
                    if Instant::now() >= d {
                        break;
                    }
                }
                let task = { queue.lock().unwrap().pop() };
                let Some(task) = task else { break };
                let out = (|| work(task))();
                finished.fetch_add(1, Ordering::Relaxed);
                if tx.send(out).is_err() {
                    break;
                }
            });
        }
        drop(tx);
        // 主线程边收边回调，做到「一个源回来就渲染一个源」
        for item in rx.iter() {
            on_result(item);
        }
    });

    DispatchReport {
        started: total,
        finished: finished.load(Ordering::Relaxed),
        stopped_early: should_stop.load(Ordering::Relaxed)
            || deadline.map(|d| Instant::now() >= d).unwrap_or(false),
        elapsed: started_at.elapsed(),
    }
}

/// 并发度建议：IO 密集 + 解析 CPU 开销的折中
pub fn suggested_concurrency(sources: usize) -> usize {
    let cpus = thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    sources.clamp(1, (cpus * 4).min(32))
}

#[derive(Clone, Debug)]
pub struct BookHit {
    pub source_name: String,
    pub source_url: String,
    pub book: crate::web_book::BookInfo,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

/// 多源并发找书：快源先回、结果达标或超时就收，逐源流式回传
pub fn search_books(
    clients: &[Arc<crate::fetch_book::SourceClient>],
    stats: &SourceStats,
    key: &str,
    concurrency: usize,
    budget: Duration,
    target_hits: usize,
    stop: Arc<AtomicBool>,
    mut on_hit: impl FnMut(BookHit),
) -> DispatchReport {
    // 按历史响应时间排序，快源先派发
    let mut ordered: Vec<Arc<crate::fetch_book::SourceClient>> = clients.to_vec();
    ordered.sort_by(|a, b| {
        stats
            .score(&a.source.book_source_url)
            .partial_cmp(&stats.score(&b.source.book_source_url))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let counted = Arc::new(AtomicUsize::new(0));
    let stop_clone = stop.clone();
    let counted_clone = counted.clone();
    let target = target_hits;
    let stats = stats.clone();
    let key = key.to_string();

    let report = dispatch(
        ordered,
        concurrency,
        Some(Instant::now() + budget),
        &stop,
        move |client: Arc<crate::fetch_book::SourceClient>| {
            let t0 = Instant::now();
            let has_search = !client.source.search_url.trim().is_empty();
            let result = if has_search {
                client.search(&key, 1).map_err(|e| e.to_string())
            } else {
                Ok(Vec::new())
            };
            let elapsed = t0.elapsed();
            stats.record(&client.source.book_source_url, elapsed, result.is_ok());
            let elapsed_ms = elapsed.as_millis() as u64;
            match result {
                Ok(books) if has_search => books
                    .into_iter()
                    .map(|b| BookHit {
                        source_name: client.source.book_source_name.clone(),
                        source_url: client.source.book_source_url.clone(),
                        book: b,
                        elapsed_ms,
                        error: None,
                    })
                    .collect(),
                Ok(_) => vec![BookHit {
                    source_name: client.source.book_source_name.clone(),
                    source_url: client.source.book_source_url.clone(),
                    book: Default::default(),
                    elapsed_ms,
                    error: Some("该书源无站内搜索".to_string()),
                }],
                Err(e) => vec![BookHit {
                    source_name: client.source.book_source_name.clone(),
                    source_url: client.source.book_source_url.clone(),
                    book: Default::default(),
                    elapsed_ms,
                    error: Some(e),
                }],
            }
        },
        move |hits: Vec<BookHit>| {
            for h in hits {
                let useful = h.error.is_none();
                on_hit(h);
                if useful {
                    let n = counted_clone.fetch_add(1, Ordering::Relaxed) + 1;
                    if target > 0 && n >= target {
                        stop_clone.store(true, Ordering::Relaxed);
                    }
                }
            }
        },
    );
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    #[test]
    fn 并发度受池大小限制() {
        let inflight = Arc::new(AtomicU32::new(0));
        let peak = Arc::new(AtomicU32::new(0));
        let stop = AtomicBool::new(false);
        let (i, p) = (inflight.clone(), peak.clone());
        dispatch(
            (0..64).collect::<Vec<i32>>(),
            8,
            None,
            &stop,
            move |_| {
                let now = i.fetch_add(1, Ordering::SeqCst) + 1;
                p.fetch_max(now, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(3));
                i.fetch_sub(1, Ordering::SeqCst);
            },
            |_| {},
        );
        let peak = peak.load(Ordering::SeqCst);
        assert!(peak <= 8, "并发峰值 {peak} 超过了池大小 8");
        assert!(peak >= 2, "并发峰值 {peak} 过低，池没跑起来");
    }

    #[test]
    fn 结果流式回传并且全部处理完() {
        let stop = AtomicBool::new(false);
        let mut got = Vec::new();
        let report = dispatch(
            (0..20).collect::<Vec<i32>>(),
            6,
            None,
            &stop,
            |x| x * 2,
            |v| got.push(v),
        );
        assert_eq!(report.finished, 20);
        assert_eq!(got.len(), 20);
        assert_eq!(got.iter().sum::<i32>(), (0..20).map(|x| x * 2).sum::<i32>());
    }

    #[test]
    fn 提前收敛后不再派发新任务() {
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(AtomicUsize::new(0));
        let got = Arc::new(AtomicUsize::new(0));
        let s2 = stop.clone();
        let seen2 = seen.clone();
        let got2 = got.clone();
        dispatch(
            (0..400).collect::<Vec<i32>>(),
            2,
            None,
            &stop,
            move |x| {
                seen2.fetch_add(1, Ordering::SeqCst);
                x
            },
            move |_| {
                if got2.fetch_add(1, Ordering::SeqCst) >= 5 {
                    s2.store(true, Ordering::Relaxed);
                }
            },
        );
        assert!(got.load(Ordering::SeqCst) >= 6);
        // 400 个任务，只跑了远小于一半
        assert!(
            seen.load(Ordering::SeqCst) < 200,
            "提前收敛没起作用，实跑 {}",
            seen.load(Ordering::SeqCst)
        );
    }

    #[test]
    fn 超时预算会停止派发() {
        let stop = AtomicBool::new(false);
        let ran = Arc::new(AtomicUsize::new(0));
        let ran2 = ran.clone();
        let report = dispatch(
            (0..200).collect::<Vec<i32>>(),
            1,
            Some(Instant::now() + Duration::from_millis(60)),
            &stop,
            move |_| {
                ran2.fetch_add(1, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(12));
            },
            |_| {},
        );
        assert!(report.stopped_early);
        assert!(
            ran.load(Ordering::SeqCst) < 20,
            "预算没生效，跑了 {} 个",
            ran.load(Ordering::SeqCst)
        );
    }

    #[test]
    fn 统计排序让快源优先() {
        let st = SourceStats::default();
        st.record("slow", Duration::from_millis(4000), true);
        st.record("fast", Duration::from_millis(200), true);
        st.record("broken", Duration::from_millis(300), false);
        st.record("broken", Duration::from_millis(300), false);
        assert!(st.score("fast") < st.score("slow"));
        assert!(st.score("fast") < st.score("broken"), "失败源应被降权");
    }
}
