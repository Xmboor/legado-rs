//! `AnalyzeByJSoup` 的移植：default 规则的取值层。
//!
//! 覆盖 legado 的三种组合符与 attr 尾规则：
//! - `&&` 串联（全部结果首尾相接）
//! - `||` 兜底（前一个规则非空即停）
//! - `%%` 交错（按位次交叉，常用于「标题+链接」配对抓取）
//! - `@text` / `@ownText` / `@textNodes` / `@html` / `@all` / `@属性名`
//! - `@CSS:` 前缀走纯 CSS 分支（尾段按 `lastIndexOf('@')` 切）

use crate::rule::analyzer::RuleAnalyzer;
use crate::rule::dom::{compile_selector, Dom, Handle};
use crate::rule::elements_single::ElementsSingle;

pub struct AnalyzeByJsoup<'a> {
    dom: &'a Dom,
    element: Handle,
}

struct JsoupSourceRule {
    is_css: bool,
    elements_rule: String,
}

impl JsoupSourceRule {
    fn new(rule: &str) -> Self {
        if rule.len() >= 5 && rule[..5].eq_ignore_ascii_case("@CSS:") {
            JsoupSourceRule {
                is_css: true,
                elements_rule: rule[5..].trim().to_string(),
            }
        } else {
            JsoupSourceRule {
                is_css: false,
                elements_rule: rule.to_string(),
            }
        }
    }
}

impl<'a> AnalyzeByJsoup<'a> {
    pub fn new(dom: &'a Dom, element: Handle) -> Self {
        Self { dom, element }
    }

    pub fn get_elements(&self, rule: &str) -> Vec<Handle> {
        if rule.is_empty() {
            return Vec::new();
        }
        self.get_elements_from(self.element, rule)
    }

    fn get_elements_from(&self, temp: Handle, rule: &str) -> Vec<Handle> {
        if rule.is_empty() {
            return Vec::new();
        }
        let sr = JsoupSourceRule::new(rule);
        let mut ra = RuleAnalyzer::new(&sr.elements_rule);
        let rule_strs = ra.split_rule(&["&&", "||", "%%"]);
        let combo = ra.elements_type.clone();

        let mut elements_list: Vec<Vec<Handle>> = Vec::new();
        if sr.is_css {
            for rule_str in &rule_strs {
                let temp_s = match compile_selector(rule_str) {
                    Some(sel) => self.dom.select(temp, &sel),
                    None => Vec::new(),
                };
                let hit = !temp_s.is_empty();
                elements_list.push(temp_s);
                if hit && combo == "||" {
                    break;
                }
            }
        } else {
            for rule_str in &rule_strs {
                let mut rs_rule = RuleAnalyzer::new(rule_str);
                rs_rule.trim_head(); // 修剪前置赘余符号
                let rs = rs_rule.split_rule(&["@"]);
                let el = if rs.len() > 1 {
                    let mut el = vec![temp];
                    for rl in &rs {
                        let mut es = Vec::new();
                        for et in &el {
                            es.extend(self.get_elements_from(*et, rl));
                        }
                        el = es;
                    }
                    el
                } else {
                    ElementsSingle::new().get_elements_single(self.dom, temp, rule_str)
                };
                let hit = !el.is_empty();
                elements_list.push(el);
                if hit && combo == "||" {
                    break;
                }
            }
        }

        let mut elements = Vec::new();
        if !elements_list.is_empty() {
            if combo == "%%" {
                for i in 0..elements_list[0].len() {
                    for es in &elements_list {
                        if i < es.len() {
                            elements.push(es[i]);
                        }
                    }
                }
            } else {
                for es in elements_list {
                    elements.extend(es);
                }
            }
        }
        elements
    }

    /// 对应 `getStringList`
    pub fn get_string_list(&self, rule_str: &str) -> Vec<String> {
        let mut text_s: Vec<String> = Vec::new();
        if rule_str.is_empty() {
            return text_s;
        }
        let sr = JsoupSourceRule::new(rule_str);
        if sr.elements_rule.is_empty() {
            // jsoup 里空规则命中 Element.data()，元素节点恒为空串
            text_s.push(String::new());
            return text_s;
        }

        let mut ra = RuleAnalyzer::new(&sr.elements_rule);
        let rule_strs = ra.split_rule(&["&&", "||", "%%"]);
        let combo = ra.elements_type.clone();

        let mut results: Vec<Vec<String>> = Vec::new();
        for rule_str_x in &rule_strs {
            let temp = if sr.is_css {
                let last_index = rule_str_x.rfind('@');
                let elements = match last_index {
                    None => match compile_selector(rule_str_x) {
                        Some(sel) => self.dom.select(self.element, &sel),
                        None => Vec::new(),
                    },
                    Some(li) => {
                        let selector: String = rule_str_x.chars().take(li).collect();
                        if selector.trim().is_empty() {
                            vec![self.element]
                        } else {
                            match compile_selector(&selector) {
                                Some(sel) => self.dom.select(self.element, &sel),
                                None => Vec::new(),
                            }
                        }
                    }
                };
                let last_rule = match last_index {
                    None => "text".to_string(),
                    Some(li) => rule_str_x.chars().skip(li + 1).collect(),
                };
                self.get_result_last(&elements, &last_rule)
            } else {
                self.get_result_list(rule_str_x)
            };

            if !temp.is_empty() {
                results.push(temp);
                if combo == "||" {
                    break;
                }
            }
        }

        if !results.is_empty() {
            if combo == "%%" {
                for i in 0..results[0].len() {
                    for temp in &results {
                        if i < temp.len() {
                            text_s.push(temp[i].clone());
                        }
                    }
                }
            } else {
                for temp in results {
                    text_s.extend(temp);
                }
            }
        }
        text_s
    }

    fn get_result_list(&self, rule_str: &str) -> Vec<String> {
        if rule_str.is_empty() {
            return Vec::new();
        }
        let mut elements = vec![self.element];
        let mut rule = RuleAnalyzer::new(rule_str);
        rule.trim_head();
        let rules = rule.split_rule(&["@"]);
        let last = rules.len().saturating_sub(1);
        for i in 0..last {
            let mut es = Vec::new();
            for elt in &elements {
                es.extend(ElementsSingle::new().get_elements_single(self.dom, *elt, &rules[i]));
            }
            elements = es;
            if elements.is_empty() {
                break;
            }
        }
        if elements.is_empty() {
            return Vec::new();
        }
        self.get_result_last(&elements, &rules[last])
    }

    /// 对应 `getResultLast`
    fn get_result_last(&self, elements: &[Handle], last_rule: &str) -> Vec<String> {
        let mut text_s: Vec<String> = Vec::new();
        match last_rule {
            "text" => {
                for e in elements {
                    let t = self.dom.text(*e);
                    if !t.is_empty() {
                        text_s.push(t);
                    }
                }
            }
            "textNodes" => {
                for e in elements {
                    let tn: Vec<String> = self
                        .dom
                        .text_nodes(*e)
                        .into_iter()
                        .map(|s| trim_le(&s))
                        .filter(|s| !s.is_empty())
                        .collect();
                    if !tn.is_empty() {
                        text_s.push(tn.join("\n"));
                    }
                }
            }
            "ownText" => {
                for e in elements {
                    let t = self.dom.own_text(*e);
                    if !t.is_empty() {
                        text_s.push(t);
                    }
                }
            }
            "html" => {
                let html = self.dom.outer_html_skipping(elements, &["script", "style"]);
                if !html.is_empty() {
                    text_s.push(html);
                }
            }
            "all" => {
                text_s.push(self.dom.outer_html_all(elements));
            }
            attr => {
                for e in elements {
                    let url = self.dom.attr(*e, attr);
                    if url.trim().is_empty() || text_s.contains(&url) {
                        continue;
                    }
                    text_s.push(url);
                }
            }
        }
        text_s
    }

    /// 对应 `getString`：多值用换行串联
    pub fn get_string(&self, rule_str: &str) -> Option<String> {
        if rule_str.is_empty() {
            return None;
        }
        let list = self.get_string_list(rule_str);
        if list.is_empty() {
            return None;
        }
        if list.len() == 1 {
            return list.into_iter().next();
        }
        Some(list.join("\n"))
    }

    /// 对应 `getString0`：取第一个，空则空串
    pub fn get_string0(&self, rule_str: &str) -> String {
        let list = self.get_string_list(rule_str);
        list.into_iter().next().unwrap_or_default()
    }
}

/// Kotlin 的 `trim { it <= ' ' }`
pub fn trim_le(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut start = 0usize;
    let mut end = chars.len();
    while start < end && chars[start] <= ' ' {
        start += 1;
    }
    while end > start && chars[end - 1] <= ' ' {
        end -= 1;
    }
    chars[start..end].iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"<html><body>
      <div class="book_info">
        <dt class="name">凡人修仙</dt>
        <dd>忘语</dd>
      </div>
      <div class="book_last">
        <dd>第1章 上山</dd>
        <dd><a href="/1.html">第2章 下山</a></dd>
        <dd><a href="/3.html">第3章 渡劫</a></dd>
      </div>
      <p class="row"><span>作者：</span><span>忘语</span></p>
    </body></html>"#;

    fn probe(rule: &str) -> Option<String> {
        let dom = Dom::parse(DOC);
        let a = AnalyzeByJsoup::new(&dom, dom.root_element().unwrap());
        a.get_string(rule)
    }

    #[test]
    fn class_and_attr() {
        assert_eq!(
            probe("div.book_last dd@text").as_deref(),
            Some("第1章 上山\n第2章 下山\n第3章 渡劫")
        );
        assert_eq!(
            probe("div.book_last dd a@href").as_deref(),
            Some("/1.html\n/3.html")
        );
        assert_eq!(probe("dt.name@text").as_deref(), Some("凡人修仙"));
    }

    #[test]
    fn bare_selector_without_attr_rule_is_empty() {
        // legado 语义：末段既不是 text/html 等也不是属性名时按 attr 取值 → 空。
        // 所以书源必须写全 `@text` / `@href`。
        assert_eq!(probe("div.book_last"), None);
    }

    #[test]
    fn or_fallback_stops_at_first_hit() {
        assert_eq!(
            probe("tag.nope@text||dt.name@text").as_deref(),
            Some("凡人修仙")
        );
    }

    #[test]
    fn double_percent_interleaves() {
        // 标题与链接按位次交叉，用于成对抓取
        assert_eq!(
            probe("div.book_last dd@text%%div.book_last dd a@href").as_deref(),
            Some("第1章 上山\n/1.html\n第2章 下山\n/3.html\n第3章 渡劫")
        );
    }

    #[test]
    fn index_slice_negative() {
        assert_eq!(probe("div.book_last dd a.-1@href").as_deref(), Some("/3.html"));
        assert_eq!(
            probe("div.book_last dd[0:1]@text").as_deref(),
            Some("第1章 上山\n第2章 下山")
        );
    }
}
