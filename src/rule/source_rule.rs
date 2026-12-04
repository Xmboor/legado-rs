//! `AnalyzeRule.SourceRule` / `splitSourceRule` 的移植：单条规则的定模式与预切分。
//!
//! 这一层决定「这段规则到底是 JS、正则、XPath、JSON 还是 default」，并把
//! `@put:`、`{{ }}`、`@get:{}`、`$1`、`##正则##替换` 预先切好，交给 `Analyze` 求值。
//!
//! 偏移量统一用 **字节下标**（Rust 字符串切片要求 UTF-8 边界），且只在正则
//! 命中位置或 ASCII 定界符处切分，与 Kotlin 的 UTF-16 下标在规则文本上等价。

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value as JsonValue;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    XPath,
    Json,
    Default,
    Js,
    Regex,
    WebJs,
}

pub const DEFAULT_RULE_TYPE: i32 = 0;
pub const JS_RULE_TYPE: i32 = -1;
pub const GET_RULE_TYPE: i32 = -2;

/// `AppPattern.JS_PATTERN`
static JS_PATTERN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)<js>([\s\S]*?)</js>|@js:([\s\S]*)").unwrap());
/// `AppPattern.WebJS_PATTERN`
static WEBJS_PATTERN: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)@webjs:([\s\S]{5,})").unwrap());
static PUT_PATTERN: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)@put:(\{[^}]+?\})").unwrap());
static EVAL_PATTERN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)@get:\{[^}]+?\}|\{\{[\s\S]*?\}\}").unwrap());
/// `regexPattern`：`$\d{1,2}`
static REGEX_GROUP: Lazy<Regex> = Lazy::new(|| Regex::new(r"\$\d{1,2}").unwrap());

fn starts_with_ic(hay: &str, needle: &str) -> bool {
    // 用 get 而非直接切片：needle 长度可能落在多字节字符中间
    hay.get(..needle.len())
        .map(|p| p.eq_ignore_ascii_case(needle))
        .unwrap_or(false)
}

fn trim_le(s: &str) -> &str {
    s.trim_matches(|c: char| c <= ' ')
}

#[derive(Clone, Debug)]
pub struct SourceRule {
    pub mode: Mode,
    pub rule: String,
    /// 解析期切出的原始 `##` 段（`make_up_rule` 之后才会定稿）
    pub put_map: Vec<(String, String)>,
    pub rule_param: Vec<String>,
    pub rule_type: Vec<i32>,
}

/// `make_up_rule` 的产物：真正可执行的规则 + 正则替换段
#[derive(Clone, Debug, Default)]
pub struct ResolvedRule {
    pub rule: String,
    pub replace_regex: String,
    pub replacement: String,
    pub replace_first: bool,
    pub param_size: usize,
}

impl SourceRule {
    /// `is_json`：内容本身是 JSON 文本（legado 用 `content.toString().isJson()` 判定）
    pub fn new(rule_str: &str, mode: Mode, is_json: bool) -> SourceRule {
        let mut mode = mode;
        let mut rule: String = if mode == Mode::Js || mode == Mode::Regex {
            rule_str.to_string()
        } else if starts_with_ic(rule_str, "@CSS:") {
            mode = Mode::Default;
            rule_str.to_string()
        } else if rule_str.starts_with("@@") {
            mode = Mode::Default;
            rule_str[2..].to_string()
        } else if starts_with_ic(rule_str, "@XPath:") {
            mode = Mode::XPath;
            rule_str[7..].to_string()
        } else if starts_with_ic(rule_str, "@Json:") {
            mode = Mode::Json;
            rule_str[6..].to_string()
        } else if is_json || rule_str.starts_with("$.") || rule_str.starts_with("$[") {
            mode = Mode::Json;
            rule_str.to_string()
        } else if rule_str.starts_with('/') {
            // XPath 特征明显
            mode = Mode::XPath;
            rule_str.to_string()
        } else {
            rule_str.to_string()
        };

        // 分离 @put:{...}
        let mut put_map: Vec<(String, String)> = Vec::new();
        {
            let snapshot = rule.clone();
            for cap in PUT_PATTERN.captures_iter(&snapshot) {
                if let Some(all) = cap.get(0) {
                    rule = rule.replace(all.as_str(), "");
                }
                if let Some(g1) = cap.get(1) {
                    if let Ok(JsonValue::Object(m)) = serde_json::from_str::<JsonValue>(g1.as_str()) {
                        for (k, v) in m {
                            put_map.push((k, v.as_str().unwrap_or_default().to_string()));
                        }
                    }
                }
            }
        }

        let mut rule_param: Vec<String> = Vec::new();
        let mut rule_type: Vec<i32> = Vec::new();
        let mut start = 0usize;

        let eval_hits: Vec<(usize, usize, String)> = EVAL_PATTERN
            .find_iter(&rule)
            .map(|m| (m.start(), m.end(), m.as_str().to_string()))
            .collect();

        if let Some((first_start, _, _)) = eval_hits.first() {
            let tmp = &rule[start..*first_start];
            if mode != Mode::Js && mode != Mode::Regex && (*first_start == 0 || !tmp.contains("##"))
            {
                mode = Mode::Regex;
            }
            for (ms, me, txt) in &eval_hits {
                if *ms > start {
                    let tmp = &rule[start..*ms];
                    split_regex(tmp, &mut mode, &mut rule_param, &mut rule_type);
                }
                if txt.get(..5).map(|p| p.eq_ignore_ascii_case("@get:")).unwrap_or(false) {
                    rule_type.push(GET_RULE_TYPE);
                    // 去掉 "@get:{" 与结尾 "}"
                    rule_param.push(txt[5..txt.len() - 1].to_string());
                } else if txt.starts_with("{{") {
                    rule_type.push(JS_RULE_TYPE);
                    rule_param.push(txt[2..txt.len() - 2].to_string());
                } else {
                    split_regex(txt, &mut mode, &mut rule_param, &mut rule_type);
                }
                start = *me;
            }
        }
        if rule.len() > start {
            let tmp = &rule[start..];
            split_regex(tmp, &mut mode, &mut rule_param, &mut rule_type);
        }

        SourceRule {
            mode,
            rule,
            put_map,
            rule_param,
            rule_type,
        }
    }

    /// `{{ }}` 里的内容是「规则」还是「JS 表达式」（对应 legado `isRule`）
    pub fn looks_like_rule(s: &str) -> bool {
        s.starts_with('@') || s.starts_with("$.") || s.starts_with("$[") || s.starts_with("//")
    }

    /// 对应 `makeUpRule` 里「替换完 @get/{{}} 之后再按 ## 切分」的后半段
    pub fn resolve(&self, resolved_rule: String) -> ResolvedRule {
        let parts: Vec<&str> = resolved_rule.split("##").collect();
        ResolvedRule {
            rule: parts.first().map(|s| trim_le(s).to_string()).unwrap_or_default(),
            replace_regex: parts.get(1).map(|s| s.to_string()).unwrap_or_default(),
            replacement: parts.get(2).map(|s| s.to_string()).unwrap_or_default(),
            replace_first: parts.len() > 3,
            param_size: self.rule_param.len(),
        }
    }
}

/// 拆分 `$\d{1,2}`（对应 legado `splitRegex`）
///
/// 注意 legado 的原始实现只在 `##` 之前的那段里查找 `$N`，
/// 但回填 `ruleParam` 时用的是完整 `ruleStr` 的下标 —— 这里保持同样行为。
fn split_regex(rule_str: &str, mode: &mut Mode, param: &mut Vec<String>, types: &mut Vec<i32>) {
    let mut start = 0usize;
    let head = rule_str.split("##").next().unwrap_or("");
    let hits: Vec<(usize, usize, String)> =
        REGEX_GROUP.find_iter(head).map(|m| (m.start(), m.end(), m.as_str().to_string())).collect();
    if !hits.is_empty() {
        if *mode != Mode::Js && *mode != Mode::Regex {
            *mode = Mode::Regex;
        }
        for (ms, me, txt) in hits {
            if ms > start {
                types.push(DEFAULT_RULE_TYPE);
                param.push(rule_str[start..ms].to_string());
            }
            let n: i32 = txt[1..].parse().unwrap_or(0);
            types.push(n);
            param.push(txt.clone());
            start = me;
        }
    }
    if rule_str.len() > start {
        types.push(DEFAULT_RULE_TYPE);
        param.push(rule_str[start..].to_string());
    }
}

/// 把一条完整规则切成 `SourceRule` 序列（对应 `splitSourceRule`）
///
/// `inherited_regex`：legado 里 `isRegex` 是 `AnalyzeRule` 的字段，
/// 由 `setContent` 判定或上一次 `:` 前缀规则置位，这里显式传入。
pub fn split_source_rule(
    rule_str: &str,
    is_json: bool,
    all_in_one: bool,
    inherited_regex: bool,
) -> (Vec<SourceRule>, bool) {
    let mut m_mode = Mode::Default;
    let mut is_regex = inherited_regex;
    let mut start = 0usize;

    if all_in_one && rule_str.starts_with(':') {
        m_mode = Mode::Regex;
        is_regex = true;
        start = 1;
    } else if is_regex {
        m_mode = Mode::Regex;
    }

    struct Part {
        start: usize,
        end: usize,
        rule: String,
        mode: Mode,
    }
    let mut parts: Vec<Part> = Vec::new();
    for cap in JS_PATTERN.captures_iter(rule_str) {
        let whole = cap.get(0).unwrap();
        let inner = cap
            .get(2)
            .or_else(|| cap.get(1))
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        parts.push(Part {
            start: whole.start(),
            end: whole.end(),
            rule: inner,
            mode: Mode::Js,
        });
    }
    for m in WEBJS_PATTERN.captures_iter(rule_str) {
        let whole = m.get(0).unwrap();
        parts.push(Part {
            start: whole.start(),
            end: whole.end(),
            rule: m.get(1).map(|x| x.as_str().to_string()).unwrap_or_default(),
            mode: Mode::WebJs,
        });
    }
    parts.sort_by_key(|p| p.start);

    let mut list: Vec<SourceRule> = Vec::new();
    for part in &parts {
        if part.start < start {
            continue;
        }
        if part.start > start {
            let tmp = trim_le(&rule_str[start..part.start]);
            if !tmp.is_empty() {
                list.push(SourceRule::new(tmp, m_mode, is_json));
            }
        }
        list.push(SourceRule::new(&part.rule, part.mode, is_json));
        start = part.end;
    }
    if rule_str.len() > start {
        let tmp = trim_le(&rule_str[start..]);
        if !tmp.is_empty() {
            list.push(SourceRule::new(tmp, m_mode, is_json));
        }
    }
    (list, is_regex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_block_is_its_own_step() {
        let (list, _) = split_source_rule("<js>result.replace(/\\s/g,'')</js>@text", false, false, false);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].mode, Mode::Js);
        assert_eq!(list[1].mode, Mode::Default);
        assert_eq!(list[1].rule, "@text");
    }

    #[test]
    fn at_js_greedy_to_end() {
        let (list, _) = split_source_rule("div.a@text@js:String(result)", false, false, false);
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].mode, Mode::Js);
        assert_eq!(list[1].rule, "String(result)");
    }

    #[test]
    fn template_switches_to_regex_mode_when_leading() {
        let (list, _) = split_source_rule("{{baseUrl}}all.html", false, false, false);
        assert_eq!(list[0].mode, Mode::Regex);
        // Kotlin 同样会把 {{}} 之后的剩余段作为 default 参数压入
        assert_eq!(list[0].rule_param.len(), 2);
        assert_eq!(list[0].rule_type[0], JS_RULE_TYPE);
        assert_eq!(list[0].rule_param[0], "baseUrl");
        assert_eq!(list[0].rule_param[1], "all.html");
    }

    #[test]
    fn regex_after_selector_stays_default_mode() {
        let (list, _) = split_source_rule("text.作者：##作者[：:]##@text", false, false, false);
        assert_eq!(list[0].mode, Mode::Default);
    }

    #[test]
    fn group_ref_switches_to_regex_mode() {
        let (list, _) = split_source_rule("<td>.*?</td>$1", false, false, false);
        assert_eq!(list[0].mode, Mode::Regex);
        assert_eq!(list[0].rule_type, vec![DEFAULT_RULE_TYPE, 1]);
    }

    #[test]
    fn put_is_split_out() {
        // legado 的 @put 值必须是合法 JSON（键与值都带引号）
        let (list, _) = split_source_rule("@put:{\"a\":\"tag.b\"}text.x@text", false, false, false);
        assert_eq!(list[0].put_map.len(), 1);
        assert_eq!(list[0].put_map[0].0, "a");
        assert_eq!(list[0].put_map[0].1, "tag.b");
        assert!(!list[0].rule.contains("@put:"));
    }

    #[test]
    fn resolve_splits_double_hash() {
        let (list, _) = split_source_rule("tag.a##x##y##", false, false, false);
        let r = list[0].resolve("tag.a##x##y##z".into());
        assert_eq!(r.rule, "tag.a");
        assert_eq!(r.replace_regex, "x");
        assert_eq!(r.replacement, "y");
        assert!(r.replace_first);
    }
}
