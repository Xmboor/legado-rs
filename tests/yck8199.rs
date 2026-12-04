//! 离线回归：用用户提供的真实书源（yckceo id=8199 天意文学网 v3）
//! 配上本地抓取的 GBK 页面快照，验证规则引擎的还原度。
//!
//! 跑法：`cargo test --test yck8199`
//! 页面快照来源：m2.tyvvxw.cc（GBK 编码，站内无搜索接口）

use legado_rs::net::decode;
use legado_rs::source::parse_book_sources;
use legado_rs::web_book;
use std::path::PathBuf;
use std::sync::OnceLock;

struct Fixtures {
    source: legado_rs::source::BookSource,
    sort: String,
    book: String,
    toc: String,
    chapter: String,
}

fn load(name: &str) -> Vec<u8> {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("fixtures");
    p.push(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("读取 fixture {} 失败: {e}", p.display()))
}

fn fixtures() -> &'static Fixtures {
    static F: OnceLock<Fixtures> = OnceLock::new();
    F.get_or_init(|| {
        let src_text = String::from_utf8_lossy(&load("yck8199.json")).to_string();
        let mut sources = parse_book_sources(&src_text);
        assert_eq!(sources.len(), 1, "书源 JSON 应解析出 1 个源");
        let source = sources.remove(0);
        // 站点声明 gbk，URL 内联参数里也带 charset；这里按声明解码
        let sort = decode(&load("html/sort_1_1.html"), Some("gbk"));
        let book = decode(&load("html/book_ty14119.html"), Some("gbk"));
        let toc = decode(&load("html/toc_all.html"), Some("gbk"));
        let chapter = decode(&load("html/chapter_2764923.html"), Some("gbk"));
        Fixtures {
            source,
            sort,
            book,
            toc,
            chapter,
        }
    })
}

#[test]
fn 书源字段解析正确() {
    let f = fixtures();
    assert_eq!(f.source.book_source_name, "天意文学网-v3");
    assert!(f.source.book_source_url.starts_with("https://m2.tyvvxw.cc"));
    assert!(
        f.source.search_url.is_empty(),
        "该站无站内搜索，searchUrl 应为空"
    );
    let entries = f.source.explore_entries();
    assert!(entries.len() >= 8, "发现页应有 8 个以上分类，实得 {}", entries.len());
    assert!(!f.source.header_map().is_empty(), "header 应解析出 user-agent");
    assert!(
        !f.source.rule_book_info.name.is_empty()
            && !f.source.rule_toc.chapter_list.is_empty()
            && !f.source.rule_content.content.is_empty(),
        "关键规则不能为空"
    );
}

#[test]
fn 发现页能取出书籍列表() {
    let f = fixtures();
    let books = web_book::parse_explore(&f.source, &f.sort, "https://m2.tyvvxw.cc/sort/1_1/", None);
    assert!(!books.is_empty(), "发现页一本都没解析出来");
    let b = &books[0];
    assert!(!b.name.is_empty(), "书名不能为空");
    assert!(
        b.book_url.starts_with("http"),
        "书籍链接必须绝对化，实得 {}",
        b.book_url
    );
    // 该源的 bookUrlPattern = ^https?://[^/]+/ty\d+/$
    let re = fancy_regex::Regex::new(&f.source.book_url_pattern).unwrap();
    assert!(
        re.is_match(&b.book_url).unwrap_or(false),
        "书籍链接不符合 bookUrlPattern: {}",
        b.book_url
    );
    let with_author = books.iter().filter(|x| !x.author.is_empty()).count();
    assert!(
        with_author as f64 / books.len() as f64 > 0.6,
        "作者字段命中率过低 {}/{}",
        with_author,
        books.len()
    );
    let with_cover = books.iter().filter(|x| !x.cover_url.is_empty()).count();
    assert!(with_cover > 0, "封面字段全空");
    println!(
        "发现页 {} 本，样书：{} / {} / {}",
        books.len(),
        b.name,
        b.author,
        b.book_url
    );
}

#[test]
fn 详情页能取出书名作者封面与目录地址() {
    let f = fixtures();
    let info = web_book::parse_book_info(&f.source, &f.book, "https://m2.tyvvxw.cc/ty14119/", None);
    assert_eq!(info.name, "春光灿烂杨家将");
    assert!(!info.author.is_empty(), "作者为空（:containsOwn + ## 正则链）");
    assert!(!info.kind.is_empty(), "分类为空（@html + js 链）");
    assert!(info.intro.chars().count() > 4, "简介过短: {}", info.intro);
    assert!(
        info.cover_url.starts_with("http"),
        "封面未绝对化: {}",
        info.cover_url
    );
    assert!(
        info.toc_url.ends_with("all.html"),
        "tocUrl 应由 {{{{baseUrl}}}}all.html 推导，实得 {}",
        info.toc_url
    );
    println!(
        "详情：{} | {} | {} | {}",
        info.name, info.author, info.kind, info.toc_url
    );
}

#[test]
fn 目录页能取出章节列表() {
    let f = fixtures();
    let chapters = web_book::parse_toc(&f.source, &f.toc, "https://m2.tyvvxw.cc/ty14119/all.html", None);
    assert!(
        chapters.len() > 20,
        "章节数量异常，实得 {}",
        chapters.len()
    );
    let c = &chapters[0];
    assert!(!c.title.is_empty(), "章节名为空");
    assert!(
        c.url.starts_with("http") || c.url.starts_with('/'),
        "章节链接异常: {}",
        c.url
    );
    let bad = chapters.iter().filter(|x| x.title.contains("<")).count();
    assert_eq!(bad, 0, "章节名里残留标签");
    println!(
        "目录 {} 章，首章：{} -> {}",
        chapters.len(),
        c.title,
        c.url
    );
}

#[test]
fn 正文能净化并且可翻页() {
    let f = fixtures();
    let c = web_book::parse_content(
        &f.source,
        &f.chapter,
        "https://m2.tyvvxw.cc/ty14119/2764923.html",
        None,
    );
    assert!(!c.body.is_empty(), "正文为空");
    assert!(
        c.body.chars().count() > 200,
        "正文过短，疑似只取到了外壳: {}",
        c.body.chars().count()
    );
    assert!(!c.body.contains("<script"), "正文残留 script");
    assert!(!c.body.contains("天意小说"), "正文残留站名水印");
    assert!(
        !c.body.contains("http") || c.body.matches("http").count() < 3,
        "正文残留大量链接，净化未生效"
    );
    if !c.next_url.is_empty() {
        assert!(
            web_book::is_same_site("https://m2.tyvvxw.cc/ty14119/2764923.html", &c.next_url),
            "翻页链接跳出本站，疑似广告站: {}",
            c.next_url
        );
    }
    println!(
        "正文 {} 字，下一页：{}",
        c.body.chars().count(),
        if c.next_url.is_empty() { "无" } else { &c.next_url }
    );
    println!("正文片段：{}", c.body.chars().take(60).collect::<String>());
}
