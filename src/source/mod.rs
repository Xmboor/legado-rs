//! 书源数据模型（与 legado 安卓导出的 JSON 字段完全兼容）。

pub mod rss;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

/// 宽松规则反序列化：yckceo 等导出工具会把「没有搜索规则」写成 `[]`，
/// Gson 在这种情况下给 null（等价于无规则），这里一并容忍。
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

/// 宽松整数反序列化：`lastUpdateTime` 在不同导出里可能是字符串
fn de_flex_i64<'de, D>(de: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    let v = serde_json::Value::deserialize(de)?;
    Ok(match v {
        serde_json::Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|x| x as i64)).unwrap_or(0),
        serde_json::Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    })
}

/// 宽松布尔反序列化（部分导出用 0/1 或 "true"）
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

/// `enabledExplore` 缺省视为 true（legado 的默认值）
fn de_flex_bool_opt<'de, D>(de: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    de_flex_bool(de)
}

fn default_true() -> bool {
    true
}

/// `ruleSearch` 与 `ruleExplore` 在 legado 里字段完全一致（bookList/name/bookUrl/…），
/// 这里共用一个类型，便于「发现页取不到就退回搜索规则」的写法。
pub type RuleSearch = RuleExplore;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RuleBookInfo {
    pub init: String,
    pub name: String,
    pub author: String,
    pub kind: String,
    pub word_count: String,
    pub intro: String,
    pub cover_url: String,
    pub toc_url: String,
    pub last_chapter: String,
    pub can_re_name: String,
    pub update_toc: String,
    pub check_key_word: String,
    pub pre_update_js: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RuleToc {
    pub pre_remove_regex: String,
    pub next_toc_url: String,
    pub update_time: String,
    pub chapter_list: String,
    pub chapter_name: String,
    pub chapter_url: String,
    pub is_volume: String,
    pub format_js: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RuleContent {
    pub content: String,
    pub title: String,
    pub next_content_url: String,
    pub replace_regex: String,
    pub source_regex: String,
    pub rule_image: String,
    pub html: String,
    pub split_content: String,
    pub word_count: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RuleExplore {
    pub book_list: String,
    pub name: String,
    pub book_url: String,
    pub author: String,
    pub kind: String,
    pub word_count: String,
    pub last_chapter: String,
    pub cover_url: String,
    pub intro: String,
    pub update_time: String,
    pub check_key_word: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BookSource {
    pub book_source_url: String,
    pub book_source_name: String,
    #[serde(default)]
    pub book_source_group: Option<String>,
    #[serde(default)]
    pub book_source_comment: Option<String>,
    #[serde(default)]
    pub book_source_type: i32,
    #[serde(default, deserialize_with = "de_flex_bool")]
    pub enabled: bool,
    #[serde(default = "default_true", deserialize_with = "de_flex_bool_opt")]
    pub enabled_explore: bool,
    pub book_url_pattern: String,
    pub header: String,
    pub explore_url: String,
    pub search_url: String,
    #[serde(default)]
    pub weight: i32,
    #[serde(default, deserialize_with = "de_flex_i64")]
    pub custom_order: i64,
    #[serde(default, deserialize_with = "de_flex_i64")]
    pub last_update_time: i64,
    #[serde(default)]
    pub concurrent_rate: Option<String>,
    #[serde(default)]
    pub check_key_word: Option<String>,
    #[serde(default, deserialize_with = "de_flex_rule")]
    pub rule_search: RuleSearch,
    #[serde(default, deserialize_with = "de_flex_rule")]
    pub rule_book_info: RuleBookInfo,
    #[serde(default, deserialize_with = "de_flex_rule")]
    pub rule_toc: RuleToc,
    #[serde(default, deserialize_with = "de_flex_rule")]
    pub rule_content: RuleContent,
    #[serde(default, deserialize_with = "de_flex_rule")]
    pub rule_explore: RuleExplore,
}

impl BookSource {
    pub fn key(&self) -> String {
        self.book_source_url.clone()
    }

    /// 解析 `header` JSON（legado 用 `getHeaderMap`）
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

    /// `exploreUrl` 既可能是 `标题::URL&&标题::URL`，也可能是 JSON 数组
    pub fn explore_entries(&self) -> Vec<(String, String)> {
        let s = self.explore_url.trim();
        if s.is_empty() {
            return Vec::new();
        }
        if s.starts_with('[') {
            if let Ok(serde_json::Value::Array(arr)) = serde_json::from_str::<serde_json::Value>(s) {
                return arr
                    .iter()
                    .filter_map(|it| {
                        let title = it.get("title")?.as_str()?.to_string();
                        let url = it.get("url")?.as_str()?.to_string();
                        Some((title, url))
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

/// 从 JSON 文本加载书源数组（兼容单对象与数组两种导出形态）
pub fn parse_book_sources(text: &str) -> Vec<BookSource> {
    if let Ok(arr) = serde_json::from_str::<Vec<BookSource>>(text) {
        return arr;
    }
    if let Ok(one) = serde_json::from_str::<BookSource>(text) {
        return vec![one];
    }
    Vec::new()
}
