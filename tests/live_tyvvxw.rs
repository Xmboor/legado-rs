//! 真联网冒烟（默认跳过，`cargo test --test live_tyvvxw -- --ignored --nocapture`）。
//!
//! 用用户提供的书源跑完整链路，验证 URL 内联参数 / GBK / 限速 / 翻页 / 连接复用。

use legado_rs::fetch_book::SourceClient;
use legado_rs::source::parse_book_sources;

#[test]
#[ignore]
fn 天意文学网全流程() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/yck8199.json"))
        .expect("读取书源失败");
    let mut sources = parse_book_sources(&text);
    assert_eq!(sources.len(), 1);
    let source = sources.remove(0);
    let client = SourceClient::new(source);

    let t0 = std::time::Instant::now();
    let books = client.explore("https://m2.tyvvxw.cc/sort/1_1/,{\"charset\":\"gbk\"}", 1).unwrap();
    let explore_ms = t0.elapsed().as_millis();
    assert!(!books.is_empty(), "发现页为空");
    println!("[{}ms] 发现页 {} 本，样书 {}", explore_ms, books.len(), books[0].name);

    let book = &books[0];
    let t1 = std::time::Instant::now();
    let info = client.book_info(&book.book_url).unwrap();
    println!(
        "[{}ms] 详情 {} / {} / {} -> toc {}",
        t1.elapsed().as_millis(),
        info.name,
        info.author,
        info.kind,
        info.toc_url
    );
    assert!(!info.name.is_empty());

    let t2 = std::time::Instant::now();
    let chapters = client.toc(&info.book_url, &info.toc_url).unwrap();
    println!(
        "[{}ms] 目录 {} 章，首章 {}",
        t2.elapsed().as_millis(),
        chapters.len(),
        chapters.first().map(|c| c.title.as_str()).unwrap_or("")
    );
    assert!(!chapters.is_empty());

    // 取中间一章（正文常有分页），验证 nextContentUrl 续抓
    let target = &chapters[chapters.len() / 2];
    let t3 = std::time::Instant::now();
    let content = client.content(&target.url, 5).unwrap();
    println!(
        "[{}ms] 正文《{}》{} 字",
        t3.elapsed().as_millis(),
        target.title,
        content.body.chars().count()
    );
    assert!(content.body.chars().count() > 100, "正文过短");
    assert!(!content.body.contains("<script"), "正文残留 script");

    // 连接复用效果：连续抓 5 章，第二轮起应显著变快
    let mut times = Vec::new();
    for c in chapters.iter().skip(1).take(5) {
        let s = std::time::Instant::now();
        let _ = client.content(&c.url, 1).unwrap();
        times.push(s.elapsed().as_millis());
    }
    println!("连续 5 章耗时(ms)：{:?}", times);
    println!(
        "总耗时 {}ms，UA {}",
        t0.elapsed().as_millis(),
        client.fetcher().user_agent()
    );
}

/// 多源并发检索的骨架验证：这里用同一源的多个分类页并发抓取
#[test]
#[ignore]
fn 并发抓取多分类() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/yck8199.json"))
        .expect("读取书源失败");
    let mut sources = parse_book_sources(&text);
    let source = sources.remove(0);
    let client = std::sync::Arc::new(SourceClient::new(source));
    let categories: Vec<(String, String)> = client
        .source
        .explore_entries()
        .into_iter()
        .filter(|(_, u)| !u.is_empty())
        .take(8)
        .collect();
    assert!(!categories.is_empty(), "发现页分类为空");

    let rt = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, usize, u128)>::new()));
    let t0 = std::time::Instant::now();
    let handles: Vec<_> = categories
        .into_iter()
        .map(|(title, url)| {
            let client = client.clone();
            let rt = rt.clone();
            std::thread::spawn(move || {
                let s = std::time::Instant::now();
                let n = client.explore(&url, 1).map(|b| b.len()).unwrap_or(0);
                rt.lock().unwrap().push((title, n, s.elapsed().as_millis()));
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let total = t0.elapsed().as_millis();
    let mut rows = rt.lock().unwrap().clone();
    rows.sort_by_key(|r| r.0.clone());
    for (t, n, ms) in &rows {
        println!("{t}: {n} 本 / {ms}ms");
    }
    let sum: u128 = rows.iter().map(|r| r.2).sum();
    println!("并发总耗时 {total}ms，串行理论耗时约 {sum}ms");
    assert!(rows.iter().filter(|r| r.1 > 0).count() >= 3, "多数分类抓取失败");
    assert!(total < sum, "并发没有快于串行累加，说明调度没生效");
}
