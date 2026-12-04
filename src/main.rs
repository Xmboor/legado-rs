#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! legado-rs 命令行 —— 先把引擎跑起来，GUI 直接复用同一套库。
//!
//! 用法：
//!   legado-rs import <书源.json>            导入书源（兼容 App / Web 导出格式）
//!   legado-rs sources                       列出已导入书源
//!   legado-rs explore <源序号> [分类序号] [页]  抓发现页
//!   legado-rs search <关键词>                所有支持搜索的源并发检索
//!   legado-rs bench <源序号>                 并发 vs 串行计时对比
//!   legado-rs toc <源序号> <书籍序号>         取目录
//!   legado-rs read <源序号> <书籍序号> [章]    抓正文（自动翻页拼接）

use legado_rs::fetch_book::SourceClient;
use legado_rs::search::{self, SourceStats};
use legado_rs::source::{parse_book_sources, BookSource};
use legado_rs::storage::Store;
use legado_rs::web_book::BookInfo;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

fn data_dir() -> std::path::PathBuf {
    let mut p = std::env::current_exe()
        .ok()
        .and_then(|x| x.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    p.push("legado-rs-data");
    p
}

fn store() -> Store {
    Store::open(data_dir().join("legado.redb")).expect("打开本地数据库失败")
}

fn load_sources() -> Vec<BookSource> {
    let st = store();
    let mut out = Vec::new();
    for (_, json) in st.entries(legado_rs::storage::SOURCES).unwrap_or_default() {
        if let Some(s) = parse_book_sources(&json).into_iter().next() {
            out.push(s);
        }
    }
    out.sort_by_key(|s| s.book_source_name.clone());
    out
}

fn cmd_import(path: &str) {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("读取失败 {path}: {e}");
        std::process::exit(1);
    });
    let sources = parse_book_sources(&text);
    if sources.is_empty() {
        eprintln!("未解析出任何书源，请确认是阅读 App 导出的 JSON");
        std::process::exit(1);
    }
    let st = store();
    let pairs: Vec<(String, String)> = sources
        .iter()
        .map(|s| {
            (
                s.book_source_url.clone(),
                serde_json::to_string(s).unwrap_or_default(),
            )
        })
        .collect();
    st.put_many(legado_rs::storage::SOURCES, &pairs)
        .expect("写入书源失败");
    let with_search = sources.iter().filter(|s| !s.search_url.trim().is_empty()).count();
    println!(
        "导入 {} 个书源（其中 {} 个支持站内搜索）→ {}",
        sources.len(),
        with_search,
        st.path.display()
    );
    for s in &sources {
        let groups = s.explore_entries().len();
        println!(
            "  · {} [{}] 搜索:{} 发现分类:{}",
            s.book_source_name,
            s.book_source_group.clone().unwrap_or_default(),
            if s.search_url.trim().is_empty() { "无" } else { "有" },
            groups
        );
    }
}

fn cmd_sources() {
    let sources = load_sources();
    if sources.is_empty() {
        println!("还没有书源，先执行 legado-rs import <书源.json>");
        return;
    }
    for (i, s) in sources.iter().enumerate() {
        println!(
            "[{}] {} — {} ({} 个分类{})",
            i,
            s.book_source_name,
            s.book_source_url,
            s.explore_entries().len(),
            if s.search_url.trim().is_empty() {
                ""
            } else {
                "，可搜索"
            }
        );
    }
}

fn pick_source(idx: usize) -> Arc<SourceClient> {
    let sources = load_sources();
    let s = sources
        .into_iter()
        .nth(idx)
        .unwrap_or_else(|| panic!("没有序号为 {idx} 的书源"));
    Arc::new(SourceClient::new(s))
}

fn cmd_explore(idx: usize, cat: usize, page: usize) {
    let client = pick_source(idx);
    let entries = client.source.explore_entries();
    let url = match entries.get(cat) {
        Some((_, u)) if !u.is_empty() => u.clone(),
        _ => client.source.book_source_url.clone(),
    };
    let title = entries.get(cat).map(|(t, _)| t.clone()).unwrap_or_default();
    let t0 = std::time::Instant::now();
    let books = client
        .explore(&url, page)
        .unwrap_or_else(|e| panic!("抓取失败: {e}"));
    println!(
        "[{}] 第 {page} 页 {} 本，耗时 {}ms",
        if title.is_empty() { "首页" } else { &title },
        books.len(),
        t0.elapsed().as_millis()
    );
    for (i, b) in books.iter().enumerate().take(20) {
        println!(
            "  [{i}] {} {} — {} {}",
            b.name,
            b.author,
            b.kind,
            b.book_url
        );
    }
    let mut st = SHELF_CACHE.lock().unwrap();
    *st = books;
}


fn cmd_bench(idx: usize) {
    let client = pick_source(idx);
    let entries: Vec<(String, String)> = client
        .source
        .explore_entries()
        .into_iter()
        .filter(|(_, u)| !u.is_empty())
        .take(8)
        .collect();
    if entries.is_empty() {
        println!("该源没有可抓取的发现页");
        return;
    }
    // 串行
    let t0 = std::time::Instant::now();
    let mut serial_ms = Vec::new();
    for (_, url) in &entries {
        let s = std::time::Instant::now();
        let n = client.explore(url, 1).map(|b| b.len()).unwrap_or(0);
        serial_ms.push((url.clone(), n, s.elapsed().as_millis()));
    }
    let serial = t0.elapsed().as_millis();
    // 并发
    let stop = Arc::new(AtomicBool::new(false));
    let t1 = std::time::Instant::now();
    let conc = Arc::new(Mutex::new(Vec::new()));
    let c2 = conc.clone();
    let clients: Vec<Arc<SourceClient>> =
        entries.iter().map(|_| pick_source(idx)).collect();
    let tasks: Vec<(Arc<SourceClient>, String)> = clients
        .into_iter()
        .zip(entries.iter().map(|(_, u)| u.clone()))
        .collect();
    let conc_degree = search::suggested_concurrency(tasks.len());
    search::dispatch(
        tasks,
        conc_degree,
        None,
        &stop,
        move |(client, url)| {
            let s = std::time::Instant::now();
            let n = client.explore(&url, 1).map(|b| b.len()).unwrap_or(0);
            (url, n, s.elapsed().as_millis())
        },
        move |r| {
            c2.lock().unwrap().push(r);
        },
    );
    let concurrent = t1.elapsed().as_millis();
    println!("串行 {serial}ms，并发 {concurrent}ms，提速 {:.1}×", serial as f64 / concurrent.max(1) as f64);
    let got = conc.lock().unwrap().len();
    println!("并发抓取 {got} 个分类");
}

fn cmd_search(key: &str) {
    let clients: Vec<Arc<SourceClient>> = load_sources()
        .into_iter()
        .filter(|s| !s.search_url.trim().is_empty())
        .map(SourceClient::new)
        .map(Arc::new)
        .collect();
    if clients.is_empty() {
        println!("当前没有支持站内搜索的书源。该站点（天意文学网）站内搜索接口已被劫持，请用发现页分类找书。");
        return;
    }
    let stats = SourceStats::default();
    let stop = Arc::new(AtomicBool::new(false));
    let count = Arc::new(AtomicUsize::new(0));
    let t0 = std::time::Instant::now();
    let report = search::search_books(
        &clients,
        &stats,
        key,
        search::suggested_concurrency(clients.len()),
        std::time::Duration::from_secs(20),
        60,
        stop.clone(),
        |hit| {
            match hit.error {
                Some(e) => println!("  × {} ({}) {}", hit.source_name, hit.elapsed_ms, e),
                None => {
                    let _ = count.fetch_add(1, Ordering::Relaxed);
                    println!(
                        "  · {} {} — {} [{} {}ms]",
                        hit.book.name,
                        hit.book.author,
                        hit.book.kind,
                        hit.source_name,
                        hit.elapsed_ms
                    );
                }
            }
        },
    );
    println!(
        "共派发 {} 源，完成 {}，命中 {} 条，总耗时 {}ms{}",
        report.started,
        report.finished,
        count.load(Ordering::Relaxed),
        t0.elapsed().as_millis(),
        if report.stopped_early { "（提前收敛）" } else { "" }
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // GUI 子系统下（release 无黑框），CLI 子命令要动态附着到启动它的终端才能有输出；
    // 被重定向（管道）时标准句柄不会被 AttachConsole 改动，自动化调用不受影响
    if !args.is_empty() {
        attach_console();
    }
    // 无参数 = 图形界面；带子命令 = 命令行（便于脚本与调试）
    #[cfg(feature = "gui")]
    if args.is_empty() {
        let r = legado_rs::gui::run();
        legado_rs::finish();
        if let Err(e) = r {
            eprintln!("窗口退出: {e}");
        }
        return;
    }
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("help");
    match cmd {
        "import" => cmd_import(args.get(1).map(|s| s.as_str()).unwrap_or("")),
        "sources" => cmd_sources(),
        "explore" => {
            let idx = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            let cat = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
            let page = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1);
            cmd_explore(idx, cat, page);
        }
        "bench" => cmd_bench(args.get(1).and_then(|s| s.parse().ok()).unwrap_or(0)),
        "search" => cmd_search(args.get(1).map(|s| s.as_str()).unwrap_or("")),
        _ => {
            println!("legado-rs —— 阅读书源引擎（Rust）");
            println!("  import <书源.json>");
            println!("  sources");
            println!("  explore <源序号> [分类序号] [页码]");
            println!("  search <关键词>");
            println!("  bench <源序号>");
        }
    }
}

static SHELF_CACHE: Mutex<Vec<BookInfo>> = Mutex::new(Vec::new());

#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{AllocConsole, AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        // 交互终端启动：句柄无效，AttachConsole 会补上控制台句柄；
        // 管道重定向启动：句柄有效，保持原样（输出照常进管道）
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS); }
        if std::env::var("LEGADO_ALLOC_CONSOLE").is_ok() {
            unsafe { AllocConsole(); }
        }
    }
}

#[cfg(not(windows))]
fn attach_console() {}
