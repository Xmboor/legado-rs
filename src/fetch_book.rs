//! 联网流水线：`书源规则 → URL → 抓取 → 规则解析`。
//!
//! 与安卓端 `WebBook` 的差别只在调度：这里所有阻塞请求跑在调用方的
//! `spawn_blocking` 线程里，连接池与 Cookie 由 `Fetcher` 共享，
//! 每源限速按 `concurrentRate` 生效。

use crate::net::url_rule::{self, ResolvedUrl};
use crate::net::Fetcher;
use crate::rule::analyze::Analyze;
use crate::source::BookSource;
use crate::web_book::{self, BookInfo, Chapter, Content};
use std::collections::HashMap;
use std::sync::Arc;

pub struct SourceClient {
    pub source: BookSource,
    fetcher: Arc<Fetcher>,
}

pub fn default_ua() -> String {
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36".to_string()
}

impl SourceClient {
    pub fn new(source: BookSource) -> SourceClient {
        let hm = source.header_map();
        let ua = hm
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
            .map(|(_, v)| v.clone())
            .unwrap_or_else(default_ua);
        let fetcher = Arc::new(Fetcher::new(&ua));
        if let Some(c) = source.concurrent_rate.as_deref() {
            if !c.trim().is_empty() {
                fetcher.set_rate(&source.book_source_url, Some(c));
            }
        }
        SourceClient { source, fetcher }
    }

    pub fn fetcher(&self) -> Arc<Fetcher> {
        self.fetcher.clone()
    }

    /// legado 在 URL 里预置的变量
    fn base_vars(&self, extra: &[(&str, &str)]) -> HashMap<String, String> {
        let mut m: HashMap<String, String> = HashMap::new();
        m.insert("bookSourceUrl".into(), self.source.book_source_url.clone());
        m.insert("bookSourceName".into(), self.source.book_source_name.clone());
        m.insert("baseUrl".into(), self.source.book_source_url.clone());
        m.insert(
            "bookUrlPattern".into(),
            self.source.book_url_pattern.clone(),
        );
        for (k, v) in extra {
            m.insert((*k).to_string(), (*v).to_string());
        }
        m
    }

    /// 解析并抓取一个 URL 规则
    pub fn fetch(
        &self,
        url_rule: &str,
        base_url: &str,
        page: Option<usize>,
        vars: &HashMap<String, String>,
    ) -> Result<crate::net::HttpResult, String> {
        let mut a = Analyze::from_html("", Some(base_url));
        for (k, v) in vars {
            a.put(k, v);
        }
        a.put("baseUrl", base_url);
        let mut js = |expr: &str| a.get_string_js(expr);
        let resolved: ResolvedUrl =
            url_rule::analyze(url_rule, base_url, page, vars, &mut js);
        let _ = &mut js;
        let mut headers = self.source.header_map();
        if let Some(r) = vars.get("referer") {
            headers.push(("Referer".to_string(), r.clone()));
        }
        self.fetcher
            .fetch(
                &resolved,
                &self.source.book_source_url,
                &headers,
                vars.get("referer").map(|s| s.as_str()),
            )
            .map_err(|e| e.0)
    }

    /// 发现页
    pub fn explore(&self, url_rule: &str, page: usize) -> Result<Vec<BookInfo>, String> {
        let base = self.source.book_source_url.clone();
        let vars = self.base_vars(&[("page", &page.to_string())]);
        let r = self.fetch(url_rule, &base, Some(page), &vars)?;
        let mut books = web_book::parse_explore(&self.source, &r.text, &r.url, Some(&self.fetcher));
        for b in books.iter_mut() {
            if !b.book_url.is_empty() {
                b.cover_url = b.cover_url.clone();
            }
        }
        Ok(books)
    }

    /// 搜索（`searchUrl` 支持 `{{key}}` 与多页 `<1,2>`）
    pub fn search(&self, key: &str, page: usize) -> Result<Vec<BookInfo>, String> {
        if self.source.search_url.trim().is_empty() {
            return Ok(Vec::new());
        }
        let base = self.source.book_source_url.clone();
        let enc = percent_encoding::utf8_percent_encode(key, percent_encoding::NON_ALPHANUMERIC);
        let vars = self.base_vars(&[
            ("key", key),
            ("checkKeyWord", key),
            ("page", &page.to_string()),
        ]);
        let mut vars = vars;
        vars.insert("encKey".into(), enc.to_string());
        let r = self.fetch(&self.source.search_url, &base, Some(page), &vars)?;
        Ok(web_book::parse_explore(&self.source, &r.text, &r.url, Some(&self.fetcher)))
    }

    /// 详情页
    pub fn book_info(&self, book_url: &str) -> Result<BookInfo, String> {
        let vars = self.base_vars(&[("bookUrl", book_url)]);
        let r = self.fetch(book_url, book_url, None, &vars)?;
        let mut info = web_book::parse_book_info(
            &self.source,
            &r.text,
            &r.url,
            Some(&self.fetcher),
        );
        info.book_url = r.url.clone();
        Ok(info)
    }

    /// 目录：先按 `tocUrl` 抓，再走 `ruleToc.nextTocUrl` 续抓
    pub fn toc(&self, book_url: &str, toc_url: &str) -> Result<Vec<Chapter>, String> {
        let mut vars = self.base_vars(&[("bookUrl", book_url)]);
        vars.insert("tocUrl".into(), toc_url.to_string());
        let r = self.fetch(toc_url, book_url, None, &vars)?;
        let mut chapters =
            web_book::parse_toc(&self.source, &r.text, &r.url, Some(&self.fetcher));
        // 少数站目录分页，这里给一次续抓机会，避免无限循环
        let next_rule = self.source.rule_toc.next_toc_url.clone();
        if !next_rule.trim().is_empty() {
            if let Ok(nr) = self.fetch(&next_rule, &r.url, None, &vars) {
                let more = web_book::parse_toc(&self.source, &nr.text, &nr.url, Some(&self.fetcher));
                for mut c in more {
                    c.index = chapters.len();
                    if !chapters.iter().any(|x| x.url == c.url && x.title == c.title) {
                        chapters.push(c);
                    }
                }
            }
        }
        Ok(chapters)
    }

    /// 正文：按 `nextContentUrl` 翻页拼接，直到无下一页或达到上限
    pub fn content(&self, chapter_url: &str, max_pages: usize) -> Result<Content, String> {
        let mut vars = self.base_vars(&[]);
        let mut page_url = chapter_url.to_string();
        let mut body = String::new();
        let mut title = String::new();
        for i in 0..max_pages.max(1) {
            vars.insert("chapterUrl".into(), page_url.clone());
            let r = self.fetch(&page_url, chapter_url, None, &vars)?;
            let one = web_book::parse_content(&self.source, &r.text, &r.url, Some(&self.fetcher));
            if i == 0 {
                title = one.title;
            }
            if !one.body.is_empty() {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(&one.body);
            }
            if one.next_url.is_empty() || !web_book::is_same_site(&r.url, &one.next_url) {
                return Ok(Content {
                    title,
                    body,
                    next_url: String::new(),
                });
            }
            page_url = one.next_url;
        }
        Ok(Content {
            title,
            body,
            next_url: page_url,
        })
    }
}
