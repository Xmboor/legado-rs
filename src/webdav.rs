//! WebDAV 备份/恢复：把书源、订阅源、净化规则、书架、阅读进度打包成
//! 一份 JSON 推到远端（飞牛 fnOS / 坚果云），换设备或重装后一键拉回。
//!
//! 坚果云要点：必须用 **安全密码**（坚果云账户→安全选项→添加应用密码），
//! 地址固定 `https://dav.jianguoyun.com/dav/<目录>`。
//! 飞牛要点：在 fnOS 桌面「WebDAV 服务」里开启并设账号，地址形如
//! `http://<NAS-IP>:5443/dav/<目录>`（启用 HTTPS 时端口/协议以面板为准）。

use crate::storage::Store;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde::{Deserialize, Serialize};

/// 坚果云官方 WebDAV 根
pub const PRESET_JIANYUN: &str = "https://dav.jianguoyun.com/dav/legado-rs";
/// 飞牛示例（占位，需替换成实际 NAS 地址）
pub const PRESET_FNOS_TEMPLATE: &str = "http://192.168.1.10:5443/dav/legado-rs";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WebDavConfig {
    pub url: String,
    pub username: String,
    pub password: String,
}

#[derive(Clone, Debug)]
pub struct DavEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: String,
}

pub struct WebDav {
    pub cfg: WebDavConfig,
    client: reqwest::blocking::Client,
}

/// base 与相对路径拼接，避免重复/缺失斜杠
pub fn join_url(base: &str, path: &str) -> String {
    let b = base.trim_end_matches('/');
    let p = path.trim_matches('/');
    if p.is_empty() {
        format!("{b}/")
    } else {
        format!("{b}/{p}")
    }
}

impl WebDav {
    pub fn new(cfg: WebDavConfig) -> WebDav {
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .danger_accept_invalid_certs(true) // 飞牛自签证书常见
            .build()
            .unwrap_or_default();
        WebDav { cfg, client }
    }

    fn req(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
        headers: &[(&str, String)],
    ) -> Result<reqwest::blocking::Response, String> {
        let url = join_url(&self.cfg.url, path);
        let mut rb = match method {
            "GET" => self.client.get(&url),
            "PUT" => self.client.put(&url),
            "MKCOL" => self.client.request(
                reqwest::Method::from_bytes(b"MKCOL").map_err(|e| e.to_string())?,
                &url,
            ),
            "PROPFIND" => self.client.request(
                reqwest::Method::from_bytes(b"PROPFIND").map_err(|e| e.to_string())?,
                &url,
            ),
            other => self.client.request(
                reqwest::Method::from_bytes(other.as_bytes()).map_err(|e| e.to_string())?,
                &url,
            ),
        };
        if !self.cfg.username.is_empty() {
            rb = rb.basic_auth(&self.cfg.username, Some(&self.cfg.password));
        }
        for (k, v) in headers {
            rb = rb.header(*k, v.as_str());
        }
        if let Some(b) = body {
            rb = rb.body(b);
        }
        rb.send().map_err(|e| format!("WebDAV {method} 失败: {e}"))
    }

    /// 列目录（PROPFIND Depth:1）
    pub fn list(&self, path: &str) -> Result<Vec<DavEntry>, String> {
        let resp = self.req(
            "PROPFIND",
            path,
            None,
            &[("Depth", "1".to_string())],
        )?;
        let status = resp.status();
        if !status.is_success() && status.as_u16() != 207 {
            return Err(format!("PROPFIND 返回 {status}"));
        }
        let xml = resp
            .text()
            .map_err(|e| format!("读取 PROPFIND 响应失败: {e}"))?;
        Ok(parse_multistatus(&xml))
    }

    /// 测试连接：列根目录；不存在则尝试 MKCOL 建目录
    pub fn test(&self) -> Result<usize, String> {
        match self.list("") {
            Ok(v) => Ok(v.len()),
            Err(e) => {
                // 目录不存在时建一次再试
                self.mkcol("")?;
                let _ = e;
                self.list("").map(|v| v.len())
            }
        }
    }

    pub fn mkcol(&self, path: &str) -> Result<(), String> {
        let resp = self.req("MKCOL", path, None, &[])?;
        let s = resp.status();
        if s.is_success() || s.as_u16() == 405 || s.as_u16() == 409 {
            Ok(())
        } else {
            Err(format!("MKCOL 返回 {s}"))
        }
    }

    pub fn read(&self, path: &str) -> Result<String, String> {
        let resp = self.req("GET", path, None, &[])?;
        let s = resp.status();
        if !s.is_success() {
            return Err(format!("GET 返回 {s}"));
        }
        resp.text().map_err(|e| format!("读取内容失败: {e}"))
    }

    pub fn write(&self, path: &str, data: &str) -> Result<(), String> {
        // 先保证父目录存在
        if let Some((parent, _)) = path.rsplit_once('/') {
            if !parent.is_empty() {
                let _ = self.mkcol(parent);
            }
        }
        let resp = self.req(
            "PUT",
            path,
            Some(data.as_bytes().to_vec()),
            &[("Content-Type", "application/json; charset=utf-8".to_string())],
        )?;
        let s = resp.status();
        if s.is_success() {
            Ok(())
        } else {
            Err(format!("PUT 返回 {s}"))
        }
    }
}

/// 解析 multistatus：取每个 response 的 href / resourcetype(collection) /
/// getcontentlength / getlastmodified
pub fn parse_multistatus(xml: &str) -> Vec<DavEntry> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut out = Vec::new();
    let mut cur: Option<DavEntry> = None;
    let mut in_tag = String::new();
    let mut depth = 0usize;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                in_tag = name.clone();
                match name.as_str() {
                    "response" => cur = Some(DavEntry {
                        path: String::new(),
                        name: String::new(),
                        is_dir: false,
                        size: 0,
                        modified: String::new(),
                    }),
                    "resourcetype" => {
                        if let Some(c) = cur.as_mut() {
                            // collection 子元素由 End 分支处理；这里先标记
                            depth += 1;
                            let _ = c;
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                if String::from_utf8_lossy(e.local_name().as_ref()) == "collection" {
                    if let Some(c) = cur.as_mut() {
                        c.is_dir = true;
                    }
                }
            }
            Ok(Event::Text(t)) => {
                if let Some(c) = cur.as_mut() {
                    let txt = t.unescape().unwrap_or_default().into_owned();
                    match in_tag.as_str() {
                        "href" => {
                            if c.path.is_empty() {
                                c.path = txt.clone();
                                let last = txt
                                    .trim_end_matches('/')
                                    .rsplit('/')
                                    .next()
                                    .unwrap_or("")
                                    .to_string();
                                c.name = percent_decode(&last);
                            }
                        }
                        "getcontentlength" => {
                            c.size = txt.parse().unwrap_or(0);
                        }
                        "getlastmodified" => {
                            if c.modified.is_empty() {
                                c.modified = txt;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if name == "response" {
                    if let Some(c) = cur.take() {
                        // 跳过自身（href 指向查询目录本身时 name 为空）
                        out.push(c);
                    }
                }
                if name == "resourcetype" && depth > 0 {
                    depth -= 1;
                }
                in_tag.clear();
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    out
}

/// href 里常见 %XX 转义
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------- 备份数据

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Backup {
    pub app: String,
    pub version: u32,
    pub exported_at: String,
    pub book_sources: Vec<serde_json::Value>,
    pub rss_sources: Vec<serde_json::Value>,
    pub replace_rules: Vec<serde_json::Value>,
    pub shelf: Vec<serde_json::Value>,
    pub progress: Vec<serde_json::Value>,
}

pub fn backup_filename(now: chrono::DateTime<chrono::Local>) -> String {
    format!(
        "legado-rs-backup-{}.json",
        now.format("%Y%m%d-%H%M%S")
    )
}

/// 从本地库导出
pub fn build_backup(store: &Store) -> Backup {
    let grab = |td: crate::storage::Td| -> Vec<serde_json::Value> {
        store
            .entries(td)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(_, v)| serde_json::from_str::<serde_json::Value>(&v).ok())
            .collect()
    };
    Backup {
        app: "legado-rs".into(),
        version: 1,
        exported_at: chrono::Local::now().to_rfc3339(),
        book_sources: grab(crate::storage::SOURCES),
        rss_sources: grab(crate::storage::RSS),
        replace_rules: grab(crate::storage::REPLACE),
        shelf: grab(crate::storage::SHELF),
        progress: store
            .entries(crate::storage::PROGRESS)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(k, v)| {
                let mut o = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&v)
                    .ok()?;
                o.insert("bookUrl".into(), serde_json::Value::String(k));
                Some(serde_json::Value::Object(o))
            })
            .collect(),
    }
}

#[derive(Debug, Default)]
pub struct RestoreStat {
    pub sources: usize,
    pub rss: usize,
    pub rules: usize,
    pub shelf: usize,
    pub progress: usize,
}

/// 恢复到本地库（同名覆盖，不删除本地已有）
pub fn apply_backup(store: &Store, b: &Backup) -> RestoreStat {
    let mut stat = RestoreStat::default();
    let put = |td: crate::storage::Td, arr: &[serde_json::Value], cnt: &mut usize| {
        let pairs: Vec<(String, String)> = arr
            .iter()
            .filter_map(|v| {
                let key = v
                    .get("bookSourceUrl")
                    .or_else(|| v.get("sourceUrl"))
                    .or_else(|| v.get("name"))
                    .or_else(|| v.get("bookUrl"))
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string())
                    .or_else(|| {
                        v.as_str().map(|s| s.to_string())
                    })?;
                Some((key, v.to_string()))
            })
            .collect();
        *cnt = pairs.len();
        let _ = store.put_many(td, &pairs);
    };
    put(crate::storage::SOURCES, &b.book_sources, &mut stat.sources);
    put(crate::storage::RSS, &b.rss_sources, &mut stat.rss);
    put(crate::storage::REPLACE, &b.replace_rules, &mut stat.rules);
    put(crate::storage::SHELF, &b.shelf, &mut stat.shelf);
    // progress 的 key 在 JSON 外层拿不到，逐条以 bookUrl 作键
    let mut pro = Vec::new();
    for v in &b.progress {
        if let Some(k) = v.get("bookUrl").and_then(|x| x.as_str()) {
            pro.push((k.to_string(), v.to_string()));
        }
    }
    stat.progress = pro.len();
    let _ = store.put_many(crate::storage::PROGRESS, &pro);
    stat
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url拼接() {
        assert_eq!(
            join_url("https://dav.jianguoyun.com/dav/legado-rs/", "/backup/a.json"),
            "https://dav.jianguoyun.com/dav/legado-rs/backup/a.json"
        );
        assert_eq!(join_url("http://a:5443/dav", ""), "http://a:5443/dav/");
    }

    #[test]
    fn multistatus解析() {
        let xml = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/dav/legado-rs/</d:href>
    <d:propstat><d:prop>
      <d:resourcetype><d:collection/></d:resourcetype>
      <d:getlastmodified>Mon, 01 Dec 2026 10:00:00 GMT</d:getlastmodified>
    </d:prop></d:propstat>
  </d:response>
  <d:response>
    <d:href>/dav/legado-rs/legado-rs-backup-20261201-100000.json</d:href>
    <d:propstat><d:prop>
      <d:resourcetype/>
      <d:getcontentlength>12345</d:getcontentlength>
      <d:getlastmodified>Mon, 01 Dec 2026 10:00:00 GMT</d:getlastmodified>
    </d:prop></d:propstat>
  </d:response>
</d:multistatus>"#;
        let entries = parse_multistatus(xml);
        assert_eq!(entries.len(), 2);
        assert!(entries[0].is_dir);
        assert!(!entries[1].is_dir);
        assert_eq!(entries[1].size, 12345);
        assert!(entries[1].name.starts_with("legado-rs-backup-"));
    }

    #[test]
    fn 百分号解码() {
        assert_eq!(percent_decode("%E4%B9%A6%E6%BA%90"), "书源");
    }

    #[test]
    fn 备份文件名格式() {
        let name = backup_filename(chrono::Local::now());
        assert!(name.starts_with("legado-rs-backup-") && name.ends_with(".json"));
    }
}
