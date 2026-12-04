//! 书源解析流水线（纯函数版，先不碰网络）。
//!
//! 与安卓端 `WebBook` 的对应关系：
//! - `parse_explore` ↔ `getExploreBooks`（发现页）
//! - `parse_book_info` ↔ `getBookInfo`（详情页，含 tocUrl 推导）
//! - `parse_toc` ↔ `getChapterList`
//! - `parse_content` ↔ `getContent`（返回正文与 nextContentUrl，翻页由上层循环）
//!
//! 全部接受「已解码的 HTML + 当前 URL」，因此可以用本地 fixture 做离线回归。

use crate::rule::analyze::{absolute_url, Analyze, AnalyzeValue};
use crate::net::Fetcher;
use crate::source::BookSource;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct BookInfo {
    pub name: String,
    pub author: String,
    pub kind: String,
    pub word_count: String,
    pub intro: String,
    pub cover_url: String,
    pub last_chapter: String,
    pub book_url: String,
    pub toc_url: String,
    /// 书架分组（追更中 / 养肥区 / 已读完 / 空=未分组）
    #[serde(default)]
    pub group: String,
    pub variables: HashMap<String, String>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Chapter {
    pub index: usize,
    pub title: String,
    pub url: String,
    pub is_volume: bool,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Content {
    pub title: String,
    pub body: String,
    pub next_url: String,
}

fn some_if(s: &str) -> Option<&str> {
    if s.trim().is_empty() {
        None
    } else {
        Some(s)
    }
}

/// 发现页 / 搜索结果页
pub fn parse_explore(
    src: &BookSource,
    html: &str,
    page_url: &str,
    fetcher: Option<&Arc<Fetcher>>,
) -> Vec<BookInfo> {
    let rule = if !src.rule_explore.book_list.is_empty() {
        src.rule_explore.book_list.clone()
    } else if !src.rule_search.book_list.is_empty() {
        src.rule_search.book_list.clone()
    } else {
        return Vec::new();
    };
    let r = if !src.rule_explore.book_list.is_empty() {
        &src.rule_explore
    } else {
        &src.rule_search
    };
    let mut a = Analyze::from_html(html, Some(page_url)).maybe_fetcher(fetcher);
    let items = a.get_items(&rule);
    items
        .into_iter()
        .map(|item| {
            let mut sub = Analyze::from_value(&item, Some(page_url)).maybe_fetcher(fetcher);
            BookInfo {
                name: sub.get_string(&r.name, false),
                author: sub.get_string(&r.author, false),
                kind: sub.get_string(&r.kind, false),
                word_count: sub.get_string(&r.word_count, false),
                intro: sub.get_string(&r.intro, false),
                cover_url: sub.get_string(&r.cover_url, true),
                last_chapter: sub.get_string(&r.last_chapter, false),
                book_url: sub.get_string(&r.book_url, true),
                ..Default::default()
            }
        })
        .filter(|b: &BookInfo| !b.name.is_empty() && !b.book_url.is_empty())
        .collect()
}

/// 详情页
pub fn parse_book_info(
    src: &BookSource,
    html: &str,
    book_url: &str,
    fetcher: Option<&Arc<Fetcher>>,
) -> BookInfo {
    let ri = &src.rule_book_info;
    let mut a = Analyze::from_html(html, Some(book_url)).maybe_fetcher(fetcher);
    if !ri.init.is_empty() {
        a.get_string(&ri.init, false);
    }
    let mut info = BookInfo {
        name: a.get_string(&ri.name, false),
        author: a.get_string(&ri.author, false),
        kind: a.get_string(&ri.kind, false),
        word_count: a.get_string(&ri.word_count, false),
        intro: a.get_string(&ri.intro, false),
        cover_url: a.get_string(&ri.cover_url, true),
        last_chapter: a.get_string(&ri.last_chapter, false),
        book_url: book_url.to_string(),
        ..Default::default()
    };
    let toc_rule = ri.toc_url.clone();
    info.toc_url = if toc_rule.is_empty() {
        book_url.to_string()
    } else {
        a.get_string(&toc_rule, true)
    };
    if info.toc_url.is_empty() {
        info.toc_url = book_url.to_string();
    }
    info
}

/// 目录页
pub fn parse_toc(
    src: &BookSource,
    html: &str,
    toc_url: &str,
    fetcher: Option<&Arc<Fetcher>>,
) -> Vec<Chapter> {
    let rt = &src.rule_toc;
    if rt.chapter_list.is_empty() {
        return Vec::new();
    }
    let mut a = Analyze::from_html(html, Some(toc_url)).maybe_fetcher(fetcher);
    let items = a.get_items(&rt.chapter_list);
    let mut out = Vec::new();
    for item in &items {
        let mut sub = Analyze::from_value(item, Some(toc_url)).maybe_fetcher(fetcher);
        let title = sub.get_string(&rt.chapter_name, false);
        let url = sub.get_string(&rt.chapter_url, true);
        if title.trim().is_empty() {
            continue;
        }
        out.push(Chapter {
            index: out.len(),
            title,
            url,
            is_volume: false,
        });
    }
    out
}

/// 正文页
pub fn parse_content(
    src: &BookSource,
    html: &str,
    chapter_url: &str,
    fetcher: Option<&Arc<Fetcher>>,
) -> Content {
    let rc = &src.rule_content;
    let mut a = Analyze::from_html(html, Some(chapter_url)).maybe_fetcher(fetcher);
    let body = a.get_string(&rc.content, false);
    let title = if rc.title.is_empty() {
        String::new()
    } else {
        a.get_string(&rc.title, false)
    };
    let next = if rc.next_content_url.is_empty() {
        String::new()
    } else {
        a.get_string(&rc.next_content_url, true)
    };
    Content {
        title,
        body,
        next_url: next,
    }
}

/// 供上层做「正文翻页」的辅助：把相对链接绝对化
pub fn join_url(base: &str, rel: &str) -> String {
    absolute_url(some_if(base), rel)
}

/// 判断章节 URL 是否指向站内（避免翻页跳到广告站）
pub fn is_same_site(base: &str, url: &str) -> bool {
    fn host(u: &str) -> Option<String> {
        let rest = u.split("://").nth(1)?;
        let h = rest.split('/').next()?;
        Some(h.split(':').next().unwrap_or(h).to_lowercase())
    }
    match (host(base), host(url)) {
        (Some(a), Some(b)) => a == b || a.rsplit_once('.').map(|x| x.0) == b.rsplit_once('.').map(|x| x.0),
        _ => false,
    }
}

/// 从 AnalyzeValue 直接取文本（测试辅助）
pub fn value_text(v: &AnalyzeValue) -> String {
    v.to_string_lossy()
}
