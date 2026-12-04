//! 订阅源抓取管线（纯解析版 + 联网客户端）。
//!
//! 与安卓端 `RssArticle` 的对应：
//! - `parse_articles` ↔ `getArticles`（列表页）
//! - `parse_content` ↔ `getContent`（文章页，正文优先 `ruleContent.content`）

use crate::net::Fetcher;
use crate::rule::analyze::Analyze;
use crate::source::rss::{Article, RssSource};
use std::collections::HashMap;
use std::sync::Arc;

/// 列表页 → 文章列表
pub fn parse_articles(
    src: &RssSource,
    html: &str,
    page_url: &str,
    fetcher: Option<&Arc<Fetcher>>,
) -> Vec<Article> {
    let ra = &src.rule_articles;
    if ra.list.is_empty() {
        // singleUrl 类源：整页就是一篇文章
        if src.single_url {
            let body = parse_content(src, html, page_url, fetcher);
            let _ = body;
            return vec![Article {
                title: src.source_name.clone(),
                link: page_url.to_string(),
                desc: String::new(),
                origin: src.source_url.clone(),
                ..Default::default()
            }];
        }
        return Vec::new();
    }
    let mut a = Analyze::from_html(html, Some(page_url)).maybe_fetcher(fetcher);
    let items = a.get_items(&ra.list);
    let mut out = Vec::new();
    for item in &items {
        let mut sub = Analyze::from_value(item, Some(page_url)).maybe_fetcher(fetcher);
        let title = sub.get_string(&ra.title, false);
        let link = sub.get_string(&ra.link, true);
        if title.trim().is_empty() {
            continue;
        }
        out.push(Article {
            title,
            link,
            image: sub.get_string(&ra.image, true),
            desc: sub.get_string(&ra.desc, false),
            time: sub.get_string(&ra.time, false),
            origin: src.source_url.clone(),
            order: out.len() as i64,
            ..Default::default()
        });
    }
    out
}

/// 文章页 → 正文（未应用净化替换规则，应用点在 UI/上层）
pub fn parse_content(
    src: &RssSource,
    html: &str,
    page_url: &str,
    fetcher: Option<&Arc<Fetcher>>,
) -> String {
    let mut a = Analyze::from_html(html, Some(page_url)).maybe_fetcher(fetcher);
    let content = src.rule_content.content.clone();
    if content.trim().is_empty() {
        // 无正文规则：取整页文本兜底
        let items = a.get_string_list("body@textNodes", false);
        return items.join("\n");
    }
    a.get_string(&content, false)
}

/// 订阅源联网客户端
pub struct RssClient {
    pub source: RssSource,
    fetcher: Arc<Fetcher>,
}

impl RssClient {
    pub fn new(source: RssSource) -> RssClient {
        let hm = source.header_map();
        let ua = hm
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
            .map(|(_, v)| v.clone())
            .unwrap_or_else(crate::fetch_book::default_ua);
        let fetcher = Arc::new(Fetcher::new(&ua));
        if let Some(c) = source.concurrent_rate.as_deref() {
            if !c.trim().is_empty() {
                fetcher.set_rate(&source.source_url, Some(c));
            }
        }
        RssClient { source, fetcher }
    }

    pub fn fetcher(&self) -> Arc<Fetcher> {
        self.fetcher.clone()
    }

    fn vars(&self, url: &str, extra: &[(&str, &str)]) -> HashMap<String, String> {
        let mut m = HashMap::new();
        m.insert("baseUrl".into(), self.source.source_url.clone());
        m.insert("sourceUrl".into(), self.source.source_url.clone());
        m.insert("link".into(), url.to_string());
        for (k, v) in extra {
            m.insert((*k).to_string(), (*v).to_string());
        }
        m
    }

    fn fetch(
        &self,
        url_rule: &str,
        base: &str,
        page: Option<usize>,
        vars: &HashMap<String, String>,
    ) -> Result<String, String> {
        let mut a = Analyze::from_html("", Some(base)).maybe_fetcher(Some(&self.fetcher));
        for (k, v) in vars {
            a.put(k, v);
        }
        a.put("baseUrl", base);
        let mut js = |expr: &str| a.get_string_js(expr);
        let resolved = crate::net::url_rule::analyze(url_rule, base, page, vars, &mut js);
        let headers = self.source.header_map();
        self.fetcher
            .fetch(&resolved, &self.source.source_url, &headers, None)
            .map(|r| r.text)
            .map_err(|e| e.0)
    }

    /// 某个分类页的文章列表
    pub fn articles(&self, url_rule: &str, page: usize) -> Result<Vec<Article>, String> {
        let base = self.source.source_url.clone();
        let vars = self.vars(&base, &[("page", &page.to_string())]);
        let html = self.fetch(url_rule, &base, Some(page), &vars)?;
        Ok(parse_articles(&self.source, &html, &base, Some(&self.fetcher)))
    }

    /// 文章正文
    pub fn content(&self, url: &str) -> Result<String, String> {
        let vars = self.vars(url, &[]);
        let html = self.fetch(url, url, None, &vars)?;
        Ok(parse_content(&self.source, &html, url, Some(&self.fetcher)))
    }
}
