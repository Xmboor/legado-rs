//! 订阅源（RssSource）数据模型与抓取管线。
//!
//! JSON 字段与阅读 App 的订阅源导出格式一致，宽松解析：
//! `ruleArticles` 缺失或为 `[]` 时按无规则处理。
//!
//! 文章列表规则与书源的 bookList 同构（list/title/desc/image/link/time），
//! 正文走 `ruleContent.content`，配合净化替换规则一起生效。

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

/// 宽松规则反序列化（与书源同款：`[]`/null → 默认值）
fn de_flex_rule<'de, D, T>(de: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    let v = serde_json::Value::deserialize(de)?;
    if v.is_object() {
        Ok(serde_json::from_value(v).unwrap_or_default())
    } else {
        Ok(T::default())
    }
}

fn de_flex_bool<'de, D>(de: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    let v = serde_json::Value::deserialize(de)?;
    Ok(match v {
        serde_json::Value::Bool(b) => b,
        serde_json::Value::Number(n) => n.as_i64().map(|x| x != 0).unwrap_or(false),
        serde_json::Value::String(s) => matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true"),
        _ => false,
    })
}

fn de_flex_i64<'de, D>(de: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    let v = serde_json::Value::deserialize(de)?;
    Ok(match v {
        serde_json::Value::Number(n) => n.as_i64().unwrap_or(0),
        serde_json::Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    })
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RuleArticles {
    pub list: String,
    pub title: String,
    pub desc: String,
    pub image: String,
    pub link: String,
    pub time: String,
    pub next_page: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RuleRssContent {
    pub content: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RssSource {
    pub source_url: String,
    pub source_name: String,
    pub source_group: Option<String>,
    pub source_icon: Option<String>,
    #[serde(default, deserialize_with = "de_flex_bool")]
    pub enabled: bool,
    pub sort_url: String,
    pub header: String,
    pub concurrent_rate: Option<String>,
    pub article_style: i32,
    #[serde(default, deserialize_with = "de_flex_rule")]
    pub rule_articles: RuleArticles,
    #[serde(default, deserialize_with = "de_flex_rule")]
    pub rule_content: RuleRssContent,
    #[serde(default, deserialize_with = "de_flex_bool")]
    pub single_url: bool,
    #[serde(default, deserialize_with = "de_flex_i64")]
    pub last_update_time: i64,
    pub comment: Option<String>,
}

/// 从 JSON 文本加载订阅源数组（兼容单对象/数组）
pub fn parse_rss_sources(text: &str) -> Vec<RssSource> {
    if let Ok(arr) = serde_json::from_str::<Vec<RssSource>>(text) {
        return arr;
    }
    if let Ok(one) = serde_json::from_str::<RssSource>(text) {
        return vec![one];
    }
    Vec::new()
}

impl RssSource {
    pub fn header_map(&self) -> Vec<(String, String)> {
        if self.header.trim().is_empty() {
            return Vec::new();
        }
        match serde_json::from_str::<serde_json::Value>(&self.header) {
            Ok(serde_json::Value::Object(m)) => m
                .into_iter()
                .map(|(k, v)| (k, v.as_str().unwrap_or_default().to_string()))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// `sortUrl` 与书源 exploreUrl 同款：`标题::URL&&标题::URL` 或 JSON 数组
    pub fn sort_entries(&self) -> Vec<(String, String)> {
        let s = self.sort_url.trim();
        if s.is_empty() {
            return Vec::new();
        }
        if s.starts_with('[') {
            if let Ok(serde_json::Value::Array(arr)) = serde_json::from_str::<serde_json::Value>(s) {
                return arr
                    .iter()
                    .filter_map(|it| {
                        Some((
                            it.get("title")?.as_str()?.to_string(),
                            it.get("url")?.as_str()?.to_string(),
                        ))
                    })
                    .collect();
            }
        }
        s.split("&&")
            .filter_map(|line| {
                let line = line.trim();
                if line.is_empty() {
                    return None;
                }
                match line.split_once("::") {
                    Some((t, u)) => Some((t.trim().to_string(), u.trim().to_string())),
                    None => Some((line.to_string(), line.to_string())),
                }
            })
            .collect()
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Article {
    pub title: String,
    pub link: String,
    pub image: String,
    pub desc: String,
    pub time: String,
    pub origin: String,
    pub order: i64,
}

impl Article {
    /// 订阅文章唯一键：origin + link（与安卓端 rssArticles 表的去重键一致）
    pub fn key(&self) -> String {
        format!("{}\n{}", self.origin, self.link)
    }
}
