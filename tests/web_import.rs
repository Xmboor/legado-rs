//! 网络书源导入链路端到端验证（与 UI「导入」按钮走完全相同的代码）：
//!   Fetcher.get_text(url) → parse_book_sources → Store.put_many → 重新读出
//!
//! 跑法：cargo test --test web_import -- --ignored --nocapture

use legado_rs::net::Fetcher;
use legado_rs::source::parse_book_sources;
use legado_rs::storage::{Store, SOURCES};

#[test]
#[ignore]
fn 从yiove链接导入书源() {
    let url = "https://shuyuan-api.yiove.com/import/book-source/528a6422-7215-4b6b-8c38-6ecaf6512e44";
    let fetcher = Fetcher::default();
    let t0 = std::time::Instant::now();
    let text = fetcher.get_text(url);
    println!("拉取耗时 {}ms，{} 字节", t0.elapsed().as_millis(), text.len());
    let trimmed = text.trim_start();
    assert!(
        trimmed.starts_with('[') || trimmed.starts_with('{'),
        "链接未返回 JSON，前 80 字：{}",
        text.chars().take(80).collect::<String>()
    );

    let sources = parse_book_sources(&text);
    assert!(!sources.is_empty(), "解析不出书源");
    println!(
        "解析出 {} 个书源：{}",
        sources.len(),
        sources
            .iter()
            .map(|s| s.book_source_name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );

    // 入库（与 UI 完全相同的写入路径）
    let dir = std::env::temp_dir().join(format!("legado-rs-webimport-{}", std::process::id()));
    let store = Store::open(dir.join("t.redb")).expect("建库");
    let pairs: Vec<(String, String)> = sources
        .iter()
        .map(|s| {
            (
                s.book_source_url.clone(),
                serde_json::to_string(s).unwrap(),
            )
        })
        .collect();
    store.put_many(SOURCES, &pairs).expect("入库");
    let back = store.entries(SOURCES).unwrap();
    assert_eq!(back.len(), pairs.len(), "回读数量不一致");
    // 回读后还能再次解析（格式往返正确）
    let re = parse_book_sources(&back[0].1);
    assert_eq!(re.len(), 1, "回读 JSON 无法再解析");
    println!("入库回读验证通过：{} 个书源", back.len());
}
