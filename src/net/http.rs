//! HTTP 层：连接复用 + 编码解码 + 每源限速 + 重试。
//!
//! 为什么用 blocking 客户端而不是全异步：legado 的规则里 `@js:` 可能同步调
//! `java.getString()`，而 boa 的求值栈是同步的。所以引擎整体跑在
//! `spawn_blocking` 的有界线程池上（这也是并发优化的地方：并发度 = 池大小，
//! 而不是像安卓端那样按源开协程），线程内部用同步请求最省事也最好做超时预算。

use crate::net::charset::decode;
use crate::net::url_rule::ResolvedUrl;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct HttpResult {
    pub text: String,
    pub url: String,
    pub status: u16,
    pub elapsed_ms: u64,
}

/// `concurrentRate`：`"1/1000"` 表示 1000ms 内最多 1 次；`"1000"` 表示两次间隔 1000ms
struct RateGate {
    per: usize,
    window: Duration,
    hits: VecDeque<Instant>,
}

impl RateGate {
    fn parse(spec: &str) -> Option<RateGate> {
        let s = spec.trim();
        if s.is_empty() {
            return None;
        }
        let (per, ms) = match s.split_once('/') {
            Some((a, b)) => (a.trim().parse::<usize>().ok()?.max(1), b.trim().parse::<u64>().ok()?),
            None => (1usize, s.parse::<u64>().ok()?),
        };
        Some(RateGate {
            per,
            window: Duration::from_millis(ms),
            hits: VecDeque::new(),
        })
    }

    /// 返回需要等待的时间
    fn wait(&mut self, now: Instant) -> Duration {
        while let Some(front) = self.hits.front() {
            if now.duration_since(*front) >= self.window {
                self.hits.pop_front();
            } else {
                break;
            }
        }
        if self.hits.len() < self.per {
            self.hits.push_back(now);
            Duration::ZERO
        } else {
            let oldest = *self.hits.front().unwrap();
            self.hits.push_back(now);
            let w = self.window.saturating_sub(now.duration_since(oldest));
            // 防止多个线程同时放行后无限堆积等待
            w.min(Duration::from_millis(15_000))
        }
    }
}

#[derive(Clone)]
pub struct Fetcher {
    client: Arc<reqwest::blocking::Client>,
    gates: Arc<Mutex<HashMap<String, RateGate>>>,
    user_agent: String,
}

#[derive(Clone, Debug)]
pub struct FetchError(pub String);
impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for FetchError {}

impl Default for Fetcher {
    fn default() -> Self {
        Self::new("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
    }
}

impl Fetcher {
    pub fn new(user_agent: &str) -> Fetcher {
        // 连接池复用是「检索慢」最直接的解法之一：legado 每次搜索都会新建连接，
        // 这里共享一个客户端，keep-alive + 池上限按并发度放大。
        let client = reqwest::blocking::Client::builder()
            .user_agent(user_agent.to_string())
            .cookie_store(true)
            .gzip(true)
            .brotli(true)
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(24)
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(10))
            .use_native_tls()
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        Fetcher {
            client: Arc::new(client),
            gates: Arc::new(Mutex::new(HashMap::new())),
            user_agent: user_agent.to_string(),
        }
    }

    /// 注册某源的 `concurrentRate`
    pub fn set_rate(&self, source_key: &str, spec: Option<&str>) {
        let gate = spec.and_then(RateGate::parse);
        let mut g = self.gates.lock().unwrap();
        match gate {
            Some(gate) => {
                g.insert(source_key.to_string(), gate);
            }
            None => {
                g.remove(source_key);
            }
        }
    }

    fn acquire(&self, source_key: &str) {
        let wait = {
            let mut g = self.gates.lock().unwrap();
            match g.get_mut(source_key) {
                Some(gate) => gate.wait(Instant::now()),
                None => Duration::ZERO,
            }
        };
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }

    /// 抓取一个已解析的 URL；`declared_charset` 优先级：URL 内联参数 > 源规则 > 响应头/meta
    pub fn fetch(
        &self,
        resolved: &ResolvedUrl,
        source_key: &str,
        default_headers: &[(String, String)],
        referer: Option<&str>,
    ) -> Result<HttpResult, FetchError> {
        let started = Instant::now();
        let attempts = resolved.retry + 1;
        let mut last_err = String::from("未知错误");
        for _ in 0..attempts {
            self.acquire(source_key);
            match self.once(resolved, default_headers, referer) {
                Ok(mut r) => {
                    r.elapsed_ms = started.elapsed().as_millis() as u64;
                    return Ok(r);
                }
                Err(e) => last_err = e,
            }
        }
        Err(FetchError(last_err))
    }

    fn once(
        &self,
        resolved: &ResolvedUrl,
        default_headers: &[(String, String)],
        referer: Option<&str>,
    ) -> Result<HttpResult, String> {
        let mut req = match resolved.method.as_str() {
            "POST" => self.client.post(&resolved.url),
            "HEAD" => self.client.head(&resolved.url),
            _ => self.client.get(&resolved.url),
        };
        if let Some(t) = resolved.timeout_ms {
            req = req.timeout(Duration::from_millis(t.max(1000)));
        }
        for (k, v) in default_headers {
            req = req.header(k.as_str(), v.as_str());
        }
        for (k, v) in &resolved.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(r) = referer {
            if !r.is_empty() {
                req = req.header("Referer", r);
            }
        }
        if let Some(body) = resolved.body.as_deref() {
            match resolved.content_type.as_deref() {
                Some("form") | Some("x-www-form-urlencoded") => {
                    req = req.header("Content-Type", "application/x-www-form-urlencoded");
                    req = req.body(body.to_string());
                }
                Some("json") => {
                    req = req.header("Content-Type", "application/json");
                    req = req.body(body.to_string());
                }
                _ => req = req.body(body.to_string()),
            }
        }
        let resp = req.send().map_err(|e| format!("请求失败: {e}"))?;
        let status = resp.status().as_u16();
        let url = resp.url().to_string();
        // 响应头 charset 作为兜底声明
        let header_charset = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| {
                v.to_ascii_lowercase()
                    .split("charset=")
                    .nth(1)
                    .map(|s| s.trim_matches(['"', ';', ' ']).to_string())
            });
        let bytes = resp.bytes().map_err(|e| format!("读取响应失败: {e}"))?;
        let text = decode(
            &bytes,
            resolved.charset.as_deref().or(header_charset.as_deref()),
        );
        Ok(HttpResult {
            text,
            url,
            status,
            elapsed_ms: 0,
        })
    }

    /// 抓取原始字节（封面图用）
    pub fn get_bytes(&self, url: &str) -> Vec<u8> {
        let resolved = ResolvedUrl {
            url: url.to_string(),
            method: "GET".to_string(),
            body: None,
            headers: Vec::new(),
            charset: None,
            content_type: None,
            retry: 1,
            timeout_ms: Some(12_000),
            url_no_query: url.to_string(),
        };
        match self.fetch_raw(url) {
            Ok(b) => b,
            Err(_) => Vec::new(),
        }
    }

    /// 抓取原始字节（带结果）
    pub fn fetch_raw(&self, url: &str) -> Result<Vec<u8>, FetchError> {
        let resolved = ResolvedUrl {
            url: url.to_string(),
            method: "GET".to_string(),
            body: None,
            headers: Vec::new(),
            charset: None,
            content_type: None,
            retry: 1,
            timeout_ms: Some(12_000),
            url_no_query: url.to_string(),
        };
        let headers = vec![("User-Agent".to_string(), self.user_agent.clone())];
        let started = Instant::now();
        self.acquire("");
        let resp = self
            .client
            .get(self.build_url(url))
            .headers(self.collect_headers(&headers, None))
            .send();
        let _ = started;
        match resp {
            Ok(r) => r.bytes().map(|b| b.to_vec()).map_err(|e| FetchError(format!("图片读取失败: {e}"))),
            Err(e) => Err(FetchError(format!("图片请求失败: {e}"))),
        }
    }

    fn build_url(&self, url: &str) -> reqwest::Url {
        reqwest::Url::parse(url).unwrap_or_else(|_| reqwest::Url::parse("https://invalid.local/").unwrap())
    }

    fn collect_headers(
        &self,
        default_headers: &[(String, String)],
        referer: Option<&str>,
    ) -> reqwest::header::HeaderMap {
        let mut map = reqwest::header::HeaderMap::new();
        for (k, v) in default_headers {
            if let (Ok(name), Ok(val)) = (
                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                reqwest::header::HeaderValue::from_str(v),
            ) {
                map.insert(name, val);
            }
        }
        if let Some(r) = referer {
            if !r.is_empty() {
                if let Ok(val) = reqwest::header::HeaderValue::from_str(r) {
                    map.insert(reqwest::header::REFERER, val);
                }
            }
        }
        map
    }

    /// 最简 GET（供 `java.getString` / `java.ajax` 使用）
    pub fn get_text(&self, url: &str) -> String {
        let resolved = ResolvedUrl {
            url: url.to_string(),
            method: "GET".to_string(),
            body: None,
            headers: Vec::new(),
            charset: None,
            content_type: None,
            retry: 1,
            timeout_ms: None,
            url_no_query: url.to_string(),
        };
        let headers = vec![("User-Agent".to_string(), self.user_agent.clone())];
        match self.fetch(&resolved, "", &headers, None) {
            Ok(r) => r.text,
            Err(e) => e.0,
        }
    }

    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }
}
