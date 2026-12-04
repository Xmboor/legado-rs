//! `AnalyzeUrl` 的移植：URL 规则 → 可执行请求。
//!
//! 处理顺序与 legado 完全一致（顺序错了会把带 `<>` 的内嵌规则切坏）：
//! 1. `{{...}}` 内嵌求值（URL 语境下是 **JS 表达式**，不是 default 规则）；
//! 2. `<(a,b,c)>` 页数占位替换；
//! 3. 按 `\s*,\s*(?=\{)` 切出 `,{"charset":"gbk","method":"POST",...}` 参数；
//! 4. 相对 URL 相对 `baseUrl` 绝对化；`js` 参数可再改写 URL。

use serde_json::Value as Json;

#[derive(Clone, Debug, Default)]
pub struct UrlOption {
    pub charset: Option<String>,
    pub method: Option<String>,
    pub body: Option<String>,
    pub form: Option<String>,
    pub x_www_form_urlencoded: Option<String>,
    pub header: Vec<(String, String)>,
    pub js: Option<String>,
    pub body_js: Option<String>,
    pub web_js: Option<String>,
    pub use_web_view: Option<String>,
    pub r#type: Option<String>,
    pub retry: Option<usize>,
    pub dns_ip: Option<String>,
    pub server_id: Option<String>,
    pub web_view_delay_time: Option<i64>,
    pub timeout: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct ResolvedUrl {
    pub url: String,
    pub method: String,
    pub body: Option<String>,
    pub headers: Vec<(String, String)>,
    pub charset: Option<String>,
    pub content_type: Option<String>,
    pub retry: usize,
    pub timeout_ms: Option<u64>,
    pub url_no_query: String,
}

/// `paramPattern`：第一个 `,{` 之前是 URL
fn split_option(rule: &str) -> (String, Option<String>) {
    let bytes: Vec<char> = rule.chars().collect();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == ',' {
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j] == ' ' || bytes[j] == '\t') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == '{' {
                return (bytes[..i].iter().collect(), Some(bytes[j..].iter().collect()));
            }
        }
        i += 1;
    }
    (rule.to_string(), None)
}

fn as_str(v: &Json) -> Option<String> {
    match v {
        Json::String(s) => Some(s.clone()),
        Json::Number(n) => Some(n.to_string()),
        Json::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// `headers` 既可能是对象，也可能是 JSON 字符串
fn parse_headers(v: &Json) -> Vec<(String, String)> {
    match v {
        Json::Object(m) => m
            .iter()
            .filter_map(|(k, val)| as_str(val).map(|s| (k.clone(), s)))
            .collect(),
        Json::String(s) => match serde_json::from_str::<Json>(s) {
            Ok(Json::Object(m)) => m
                .iter()
                .filter_map(|(k, val)| as_str(val).map(|x| (k.clone(), x)))
                .collect(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

impl UrlOption {
    fn from_json(text: &str) -> UrlOption {
        let v: Json = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(_) => return UrlOption::default(),
        };
        let get = |k: &str| v.get(k).and_then(as_str);
        let header = v
            .get("headers")
            .or_else(|| v.get("header"))
            .map(parse_headers)
            .unwrap_or_default();
        UrlOption {
            charset: get("charset"),
            method: get("method"),
            body: get("body"),
            form: get("form"),
            x_www_form_urlencoded: get("x-www-form-urlencoded"),
            header,
            js: get("js"),
            body_js: get("bodyJs"),
            web_js: get("webJs"),
            use_web_view: get("webView"),
            r#type: get("type"),
            retry: get("retry").and_then(|s| s.parse().ok()),
            dns_ip: get("dnsIp"),
            server_id: get("serverId"),
            web_view_delay_time: get("webViewDelayTime").and_then(|s| s.parse().ok()),
            timeout: get("timeout").and_then(|s| s.parse().ok()),
        }
    }
}

/// `replaceKeyPageJs` + `analyzeUrl`
///
/// `js_eval` 负责 `{{...}}` 内嵌求值与 `js` 参数改写 URL。
pub fn analyze(
    rule: &str,
    base_url: &str,
    page: Option<usize>,
    vars: &std::collections::HashMap<String, String>,
    js_eval: &mut dyn FnMut(&str) -> Option<String>,
) -> ResolvedUrl {
    // 先把 {{}} 换成变量值或 JS 结果
    let mut rule_url = expand_inner(rule, vars, js_eval);
    // 页数占位 <1,2,3>
    if let Some(p) = page {
        rule_url = replace_page(&rule_url, p);
    }
    let (url_no_option, option_text) = split_option(&rule_url);
    let mut url = crate::rule::analyze::absolute_url(
        if base_url.trim().is_empty() {
            None
        } else {
            Some(base_url)
        },
        url_no_option.trim(),
    );

    let mut out = ResolvedUrl {
        url: url.clone(),
        method: "GET".to_string(),
        body: None,
        headers: Vec::new(),
        charset: None,
        content_type: None,
        retry: 0,
        timeout_ms: None,
        url_no_query: url.clone(),
    };

    if let Some(opt) = option_text.as_deref() {
        let o = UrlOption::from_json(opt);
        if let Some(m) = o.method.as_deref() {
            let m = m.to_ascii_uppercase();
            if m == "POST" || m == "HEAD" {
                out.method = m;
            }
        }
        for (k, v) in o.header {
            out.headers.push((k, v));
        }
        out.body = o.body;
        out.charset = o.charset;
        out.retry = o.retry.unwrap_or(0);
        out.timeout_ms = o.timeout;
        out.content_type = o.r#type.clone();
        if let Some(js) = o.js.as_deref() {
            if let Some(new_url) = js_eval(js) {
                if !new_url.trim().is_empty() {
                    url = new_url;
                    out.url = url.clone();
                    out.url_no_query = url.clone();
                }
            }
        }
        // form / x-www-form-urlencoded 直接转成 POST 表单体
        if let Some(form) = o.form.as_deref().or(o.x_www_form_urlencoded.as_deref()) {
            out.method = "POST".to_string();
            out.body = Some(form.to_string());
            if out.content_type.is_none() {
                out.content_type = Some("form".to_string());
            }
        }
    }

    if let Some(q) = out.url.find('#') {
        out.url_no_query = out.url[..q].to_string();
    }
    if let Some(q) = out.url_no_query.find('?') {
        out.url_no_query = out.url_no_query[..q].to_string();
    }
    out
}

/// `RuleAnalyzer.innerRule("{{", "}}")` 的等价实现
fn expand_inner(
    s: &str,
    vars: &std::collections::HashMap<String, String>,
    js_eval: &mut dyn FnMut(&str) -> Option<String>,
) -> String {
    if !(s.contains("{{") && s.contains("}}")) {
        return s.to_string();
    }
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if i + 1 < chars.len() && chars[i] == '{' && chars[i + 1] == '{' {
            // 找配对的 }}，跳过字符串字面量里的括号
            let mut j = i + 2;
            let mut in_s = false;
            let mut in_d = false;
            let mut end = None;
            while j + 1 < chars.len() {
                let c = chars[j];
                if c == '\'' && !in_d {
                    in_s = !in_s;
                } else if c == '"' && !in_s {
                    in_d = !in_d;
                } else if !in_s && !in_d && c == '}' && chars[j + 1] == '}' {
                    end = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(e) = end {
                let inner: String = chars[i + 2..e].iter().collect();
                let inner = inner.trim().to_string();
                let val = lookup_var(&inner, vars)
                    .or_else(|| js_eval(&inner))
                    .unwrap_or_default();
                out.push_str(&val);
                i = e + 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// 纯标识符的 `{{name}}` 优先走变量表，避免无谓的 JS 调用
fn lookup_var(
    inner: &str,
    vars: &std::collections::HashMap<String, String>,
) -> Option<String> {
    let ok = !inner.is_empty()
        && inner.chars().next().unwrap().is_alphabetic()
        && inner
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$');
    if ok {
        vars.get(inner).cloned()
    } else {
        None
    }
}

/// `pagePattern = <(..*?)>`：第 n 页取第 n 段，超出取最后一段
fn replace_page(s: &str, page: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '<' {
            if let Some(rel) = (1..).find(|k| i + k >= chars.len() || chars[i + k] == '>') {
                if i + rel < chars.len() {
                    let inner: String = chars[i + 1..i + rel].iter().collect();
                    let pages: Vec<&str> = inner.split(',').map(|x| x.trim()).collect();
                    let idx = (page.max(1) - 1).min(pages.len().saturating_sub(1));
                    out.push_str(pages.get(idx).copied().unwrap_or(""));
                    i += rel + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn no_js(_s: &str) -> Option<String> {
        None
    }

    #[test]
    fn charset_option() {
        let r = analyze(
            "https://m2.tyvvxw.cc/sort/1_1/,{\"charset\":\"gbk\"}",
            "",
            None,
            &HashMap::new(),
            &mut no_js,
        );
        assert_eq!(r.url, "https://m2.tyvvxw.cc/sort/1_1/");
        assert_eq!(r.charset.as_deref(), Some("gbk"));
        assert_eq!(r.method, "GET");
    }

    #[test]
    fn post_with_headers_and_body() {
        let r = analyze(
            "/search,{\"method\":\"POST\",\"body\":\"kw={{key}}\",\"headers\":{\"Referer\":\"https://x/\"}}",
            "https://x/",
            None,
            &HashMap::from([("key".to_string(), "凡人".to_string())]),
            &mut no_js,
        );
        assert_eq!(r.method, "POST");
        assert_eq!(r.url, "https://x/search");
        assert_eq!(r.body.as_deref(), Some("kw=凡人"));
        assert_eq!(r.headers[0].0, "Referer");
    }

    #[test]
    fn page_placeholder() {
        let r = analyze(
            "https://x/list_<1,2,3>.html",
            "",
            Some(2),
            &HashMap::new(),
            &mut no_js,
        );
        assert_eq!(r.url, "https://x/list_2.html");
        let r = analyze("https://x/list_<1,2>.html", "", Some(9), &HashMap::new(), &mut no_js);
        assert_eq!(r.url, "https://x/list_2.html");
    }

    #[test]
    fn relative_url_is_absolute() {
        let r = analyze("/ty14119/all.html", "https://m2.tyvvxw.cc/ty14119/", None, &HashMap::new(), &mut no_js);
        assert_eq!(r.url, "https://m2.tyvvxw.cc/ty14119/all.html");
    }
}
