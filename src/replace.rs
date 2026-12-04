//! 净化替换规则：模型 + 应用点。
//!
//! 与阅读 App 的替换规则导出格式一致（`pattern`/`replacement`/`regex`/`enabled`/
//! `scope`/`ruleOrder`）。应用语义：
//! - 只应用 `enabled` 的规则，按 `ruleOrder` 升序依次执行；
//! - `scope` 为空 → 应用于正文；`scope` 含 "content" → 同样应用于正文；
//!   含 "jsContent" 的 JS 产物规则暂按正文处理（桌面端无 JS 渲染层）；
//! - `regex=true` 用 Java 正则语义（与 legado 一致，`$1` 组引用可用），
//!   否则按字面量替换。

use crate::rule::regex::{cached, replace_all};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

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
pub struct ReplaceRule {
    #[serde(default, deserialize_with = "de_flex_i64")]
    pub id: i64,
    pub name: String,
    pub group: Option<String>,
    #[serde(default, deserialize_with = "de_flex_i64")]
    pub group_order: i64,
    #[serde(default, deserialize_with = "de_flex_i64")]
    pub rule_order: i64,
    pub pattern: String,
    pub replacement: String,
    pub scope: Option<String>,
    #[serde(default, deserialize_with = "de_flex_bool")]
    pub regex: bool,
    #[serde(default, deserialize_with = "de_flex_bool")]
    pub enabled: bool,
}

pub fn parse_replace_rules(text: &str) -> Vec<ReplaceRule> {
    if let Ok(arr) = serde_json::from_str::<Vec<ReplaceRule>>(text) {
        return arr;
    }
    if let Ok(one) = serde_json::from_str::<ReplaceRule>(text) {
        return vec![one];
    }
    Vec::new()
}

impl ReplaceRule {
    fn targets_content(&self) -> bool {
        match self.scope.as_deref() {
            None | Some("") => true,
            Some(s) => s.to_ascii_lowercase().contains("content"),
        }
    }

    fn sort_key(&self) -> (i64, i64) {
        (self.rule_order, self.id)
    }

    /// 返回（应用后的正文, 应用条数）
    fn apply(&self, content: &str) -> (String, usize) {
        if self.pattern.trim().is_empty() {
            return (content.to_string(), 0);
        }
        if self.regex {
            match cached(&self.pattern) {
                Some(re) => {
                    let out = replace_all(content, &re, &self.replacement);
                    let changed = (out.len() != content.len()) as usize;
                    (out, changed)
                }
                // 正则编译失败：与 legado 一致跳过该规则而不是炸掉正文
                None => (content.to_string(), 0),
            }
        } else {
            let n = content.matches(&self.pattern).count();
            (content.replace(&self.pattern, &self.replacement), n)
        }
    }
}

/// 把启用中的规则按顺序应用到正文，返回净化结果与命中的规则数
pub fn apply_rules(rules: &[ReplaceRule], content: &str) -> (String, usize) {
    let mut ordered: Vec<&ReplaceRule> = rules
        .iter()
        .filter(|r| r.enabled && r.targets_content())
        .collect();
    ordered.sort_by_key(|r| r.sort_key());
    let mut text = content.to_string();
    let mut hits = 0usize;
    for r in ordered {
        let (out, n) = r.apply(&text);
        text = out;
        hits += n;
    }
    (text, hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(pattern: &str, replacement: &str, regex: bool, enabled: bool) -> ReplaceRule {
        ReplaceRule {
            pattern: pattern.into(),
            replacement: replacement.into(),
            regex,
            enabled,
            ..Default::default()
        }
    }

    #[test]
    fn 顺序应用与开关() {
        let rules = vec![
            rule("广告.*?合作", "", true, true),
            rule("本书由", "（略）", false, true),
            rule("不该应用", "X", false, false),
        ];
        let (out, n) = apply_rules(&rules, "正文开始广告一合作广告二合作本书由XX出版。");
        assert_eq!(n, 2, "启用且命中的规则数");
        assert_eq!(out, "正文开始（略）XX出版。");
    }

    #[test]
    fn 组引用与坏正则跳过() {
        let rules = vec![
            ReplaceRule {
                pattern: "(第)(\\d+)章".into(),
                replacement: "第$2节".into(),
                regex: true,
                enabled: true,
                ..Default::default()
            },
            rule("(?<=bad)[", "x", true, true), // 非法正则
        ];
        let (out, _) = apply_rules(&rules, "第12章 开篇");
        assert_eq!(out, "第12节 开篇");
    }

    #[test]
    fn 导入格式兼容() {
        let text = r#"[{"name":"去广告","pattern":"ad","replacement":"","regex":true,"enabled":true,"ruleOrder":1}]"#;
        let rules = parse_replace_rules(text);
        assert_eq!(rules.len(), 1);
        assert!(rules[0].enabled && rules[0].regex);
    }
}
