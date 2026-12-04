//! 规则求值总控：`AnalyzeRule` 的移植。
//!
//! 一条完整规则的流水线：
//! 1. `split_source_rule` 按 `<js>` / `@js:` / `@webjs:` 切成多段并定模式；
//! 2. 每段先 `@put:`，再 `make_up_rule`（替换 `{{}}`、`@get:{}`、`$1`），
//!    最后切 `##正则##替换[##]`；
//! 3. 按模式求值（default / js / regex / json / xpath），把结果喂给下一段；
//! 4. 出口做 HTML 实体反转义，URL 类规则做绝对化。

use crate::rule::dom::{Dom, Handle};
use crate::rule::js::{JsOutcome, JsRuntime};
use crate::rule::jsoup::AnalyzeByJsoup;
use crate::rule::regex::{cached, replace_all};
use crate::rule::source_rule::{
    split_source_rule, Mode, ResolvedRule, SourceRule, GET_RULE_TYPE, JS_RULE_TYPE,
};
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone)]
pub enum AnalyzeValue {
    Null,
    Nodes(Rc<Dom>, Vec<Handle>),
    Text(String),
    List(Vec<String>),
}

pub enum Content {
    Html(Rc<Dom>),
    /// 列表条目：从整页里取出的单个元素（legado 的 `AnalyzeRule(element)`）
    Node(Rc<Dom>, Handle),
    Text(String),
}

pub struct Analyze {
    content: Content,
    base_url: Option<String>,
    redirect_url: Option<String>,
    variables: HashMap<String, String>,
    is_json: bool,
    is_regex: bool,
    json: Option<serde_json::Value>,
    /// 最近一次 XPath/JSON 求值的错误（UI 可展示）
    pub xpath_error: Option<String>,
    js: JsRuntime,
    rule_cache: HashMap<String, Rc<Vec<SourceRule>>>,
}

impl Analyze {
    pub fn from_html(html: &str, base_url: Option<&str>) -> Analyze {
        Analyze {
            content: Content::Html(Rc::new(Dom::parse(html))),
            base_url: base_url.map(|s| s.to_string()),
            redirect_url: base_url.map(|s| s.to_string()),
            variables: HashMap::new(),
            is_json: false,
            is_regex: false,
            json: None,
            xpath_error: None,
            js: JsRuntime::new(),
            rule_cache: HashMap::new(),
        }
    }

    /// 正则模式 / 纯文本内容（`ruleContent` 里的 `:正则` 走这里）
    pub fn from_text(text: &str, base_url: Option<&str>) -> Analyze {
        let parsed = serde_json::from_str::<serde_json::Value>(text.trim()).ok();
        let is_json = parsed.is_some();
        Analyze {
            content: Content::Text(text.to_string()),
            base_url: base_url.map(|s| s.to_string()),
            redirect_url: base_url.map(|s| s.to_string()),
            variables: HashMap::new(),
            is_json,
            is_regex: false,
            json: parsed,
            xpath_error: None,
            js: JsRuntime::new(),
            rule_cache: HashMap::new(),
        }
    }

    pub fn dom(&self) -> Option<Rc<Dom>> {
        match &self.content {
            Content::Html(d) => Some(d.clone()),
            Content::Node(d, _) => Some(d.clone()),
            Content::Text(_) => None,
        }
    }

    /// 由列表条目新建子解析器（对应 legado 对每个 element 新建 AnalyzeRule）
    pub fn from_value(v: &AnalyzeValue, base_url: Option<&str>) -> Analyze {
        let content = match v {
            AnalyzeValue::Nodes(dom, hs) if hs.len() == 1 => Content::Node(dom.clone(), hs[0]),
            AnalyzeValue::Nodes(dom, hs) => Content::Text(dom.outer_html_all(hs)),
            AnalyzeValue::Text(t) => Content::Text(t.clone()),
            AnalyzeValue::List(v) => Content::Text(v.join("\n")),
            AnalyzeValue::Null => Content::Text(String::new()),
        };
        Analyze {
            content,
            base_url: base_url.map(|s| s.to_string()),
            redirect_url: base_url.map(|s| s.to_string()),
            variables: HashMap::new(),
            is_json: false,
            is_regex: false,
            json: None,
            xpath_error: None,
            js: JsRuntime::new(),
            rule_cache: HashMap::new(),
        }
    }

    /// 带上父级变量表（`@put` / `{{}}` 依赖 book 级变量）
    pub fn with_variables(mut self, vars: &HashMap<String, String>) -> Self {
        for (k, v) in vars {
            self.variables.insert(k.clone(), v.clone());
        }
        self
    }

    /// 挂上 HTTP 宿主，让规则里的 `java.getString()` 能真取内容
    pub fn maybe_fetcher(
        mut self,
        f: Option<&std::sync::Arc<crate::net::Fetcher>>,
    ) -> Self {
        if let Some(f) = f {
            self.js = crate::rule::js::JsRuntime::with_fetcher(f.clone());
        }
        self
    }

    pub fn variables(&self) -> &HashMap<String, String> {
        &self.variables
    }

    /// 仅执行一段 JS 表达式（URL 语境的 `{{}}` 就是 JS，不是 default 规则）
    pub fn get_string_js(&mut self, expr: &str) -> Option<String> {
        let input = js_input_of(&self.initial_value());
        self.js.set_global_str("baseUrl", self.base_url.as_deref().unwrap_or(""));
        for (k, v) in self.variables.clone() {
            self.js.set_global_str(&k, &v);
        }
        self.js.eval_str(expr, input)
    }

    pub fn put(&mut self, key: &str, value: &str) {
        self.variables.insert(key.to_string(), value.to_string());
    }

    pub fn get(&self, key: &str) -> String {
        match key {
            "baseUrl" => self.base_url.clone().unwrap_or_default(),
            "bookUrl" => self.variables.get("bookUrl").cloned().unwrap_or_default(),
            "name" | "bookName" => self.variables.get("bookName").cloned().unwrap_or_default(),
            "title" => self.variables.get("title").cloned().unwrap_or_default(),
            "chapterUrl" => self.variables.get("chapterUrl").cloned().unwrap_or_default(),
            _ => self.variables.get(key).cloned().unwrap_or_default(),
        }
    }

    fn initial_value(&self) -> AnalyzeValue {
        match &self.content {
            Content::Html(d) => match d.root_element() {
                Some(h) => AnalyzeValue::Nodes(d.clone(), vec![h]),
                None => AnalyzeValue::Nodes(d.clone(), Vec::new()),
            },
            Content::Node(d, h) => AnalyzeValue::Nodes(d.clone(), vec![*h]),
            Content::Text(t) => AnalyzeValue::Text(t.clone()),
        }
    }

    fn cached_rules(&mut self, rule_str: &str, all_in_one: bool) -> Rc<Vec<SourceRule>> {
        if let Some(hit) = self.rule_cache.get(rule_str) {
            return hit.clone();
        }
        let (list, is_regex) = split_source_rule(rule_str, self.is_json, all_in_one, self.is_regex);
        if is_regex {
            self.is_regex = true;
        }
        let rc = Rc::new(list);
        self.rule_cache.insert(rule_str.to_string(), rc.clone());
        rc
    }

    /// 对应 `AnalyzeRule.getString`
    pub fn get_string(&mut self, rule_str: &str, is_url: bool) -> String {
        if rule_str.trim().is_empty() {
            return String::new();
        }
        let list = self.cached_rules(rule_str, false);
        let list = (*list).clone();
        let mut result = Some(self.initial_value());

        for sr in &list {
            self.put_rule(&sr.put_map);
            let mut cur = match result.take() {
                Some(v) => v,
                None => continue,
            };
            let resolved = self.make_up_rule(sr, &cur);
            let rule = resolved.rule.clone();
            if !rule.trim().is_empty() || resolved.replace_regex.is_empty() {
                cur = match sr.mode {
                    Mode::Default => {
                        if is_url {
                            self.eval_default(&cur, &rule, true)
                        } else {
                            self.eval_default(&cur, &rule, false)
                        }
                    }
                    Mode::Js => self.eval_js(&rule, &cur),
                    // legado 的 `when` 里 Mode::Regex 落到 `else -> rule`：
                    // 组引用 $1..$9 已在 make_up_rule 阶段回填，模板串本身就是结果
                    Mode::Regex => AnalyzeValue::Text(rule.clone()),
                    Mode::Json => self.eval_json(&cur, &rule),
                    Mode::XPath => AnalyzeValue::Text(self.eval_xpath(&cur, &rule)),
                    Mode::WebJs => AnalyzeValue::Null,
                };
            }
            if !resolved.replace_regex.is_empty() {
                let s = cur.to_string_lossy();
                cur = AnalyzeValue::Text(replace_regex(&s, &resolved));
            }
            result = Some(cur);
        }

        let raw = match result {
            Some(v) => v.to_string_lossy(),
            None => String::new(),
        };
        let str = unescape_html4(&raw);
        if is_url {
            if str.trim().is_empty() {
                self.base_url.clone().unwrap_or_default()
            } else {
                absolute_url(self.redirect_url.as_deref(), &str)
            }
        } else {
            str
        }
    }

    /// 对应 `AnalyzeRule.getStringList`
    pub fn get_string_list(&mut self, rule_str: &str, is_url: bool) -> Vec<String> {
        if rule_str.trim().is_empty() {
            return Vec::new();
        }
        let list = self.cached_rules(rule_str, false);
        let list = (*list).clone();
        let mut result = Some(self.initial_value());

        for sr in &list {
            self.put_rule(&sr.put_map);
            let mut cur = match result.take() {
                Some(v) => v,
                None => continue,
            };
            let resolved = self.make_up_rule(sr, &cur);
            let rule = resolved.rule.clone();
            if !rule.is_empty() {
                cur = match sr.mode {
                    Mode::Default => self.eval_default_list(&cur, &rule),
                    Mode::Js => self.eval_js(&rule, &cur),
                    Mode::Regex => AnalyzeValue::Text(rule.clone()),
                    Mode::Json => self.eval_json(&cur, &rule),
                    Mode::XPath => AnalyzeValue::Text(self.eval_xpath(&cur, &rule)),
                    Mode::WebJs => AnalyzeValue::Null,
                };
            }
            if !resolved.replace_regex.is_empty() {
                let items: Vec<String> = match &cur {
                    AnalyzeValue::List(v) => {
                        v.iter().map(|s| replace_regex(s, &resolved)).collect()
                    }
                    other => vec![replace_regex(&other.to_string_lossy(), &resolved)],
                };
                cur = AnalyzeValue::List(items);
            }
            result = Some(cur);
        }

        let mut out: Vec<String> = match result {
            Some(AnalyzeValue::List(v)) => v,
            Some(AnalyzeValue::Text(t)) => t.split('\n').map(|s| s.to_string()).collect(),
            Some(AnalyzeValue::Nodes(dom, hs)) => hs
                .iter()
                .map(|h| dom.text(*h))
                .filter(|s| !s.is_empty())
                .collect(),
            _ => Vec::new(),
        };
        for s in out.iter_mut() {
            *s = unescape_html4(s);
        }
        if is_url {
            let mut dedup = Vec::new();
            for s in out {
                let a = absolute_url(self.redirect_url.as_deref(), &s);
                if !a.is_empty() && !dedup.contains(&a) {
                    dedup.push(a);
                }
            }
            return dedup;
        }
        out
    }

    /// 列表型规则（bookList / chapterList）：返回每个条目可继续求值的独立内容。
    ///
    /// legado 里对应 `getElements()` 之后对每个元素新建 `AnalyzeRule(element)`；
    /// 当 JS 规则返回的是字符串数组，则每个字符串重新解析 —— 两者都归一到此处。
    pub fn get_items(&mut self, rule_str: &str) -> Vec<AnalyzeValue> {
        if rule_str.trim().is_empty() {
            return Vec::new();
        }
        let list = self.cached_rules(rule_str, true);
        let list = (*list).clone();
        let mut result = self.initial_value();
        for sr in &list {
            let resolved = {
                self.put_rule(&sr.put_map);
                self.make_up_rule(sr, &result)
            };
            let rule = resolved.rule.clone();
            result = match sr.mode {
                Mode::Default => self.eval_default_nodes(&result, &rule),
                Mode::Js => self.eval_js(&rule, &result),
                Mode::XPath => self.eval_xpath_nodes(&result, &rule),
                Mode::Json => self.eval_json(&result, &rule),
                Mode::Regex => {
                    let items = self.eval_regex_strings(&result, &rule);
                    AnalyzeValue::List(items)
                }
                Mode::WebJs => AnalyzeValue::Null,
            };
        }
        match result {
            AnalyzeValue::Nodes(dom, hs) => hs
                .into_iter()
                .map(|h| AnalyzeValue::Nodes(dom.clone(), vec![h]))
                .collect(),
            AnalyzeValue::List(v) => v.into_iter().map(AnalyzeValue::Text).collect(),
            AnalyzeValue::Text(t) if !t.is_empty() => {
                // JS 直接返回拼接好的 HTML：按元素切分交给上层
                vec![AnalyzeValue::Text(t)]
            }
            _ => Vec::new(),
        }
    }

    /// 对应 `AnalyzeRule.getElements`
    pub fn get_elements(&mut self, rule_str: &str) -> Vec<(Rc<Dom>, Handle)> {
        if rule_str.trim().is_empty() {
            return Vec::new();
        }
        let list = self.cached_rules(rule_str, true);
        let list = (*list).clone();
        let mut result = self.initial_value();
        for sr in &list {
            let resolved = {
                self.put_rule(&sr.put_map);
                self.make_up_rule(sr, &result)
            };
            let rule = resolved.rule.clone();
            result = match sr.mode {
                Mode::Default => self.eval_default_nodes(&result, &rule),
                Mode::XPath => self.eval_xpath_nodes(&result, &rule),
                Mode::Json => self.eval_json(&result, &rule),
                Mode::Js => self.eval_js(&rule, &result),
                Mode::Regex => {
                    let items = self.eval_regex_strings(&result, &rule);
                    AnalyzeValue::List(items)
                }
                Mode::WebJs => AnalyzeValue::Null,
            };
        }
        match result {
            AnalyzeValue::Nodes(dom, hs) => hs.into_iter().map(|h| (dom.clone(), h)).collect(),
            _ => Vec::new(),
        }
    }

    fn put_rule(&mut self, map: &[(String, String)]) {
        for (k, v) in map {
            let val = self.get_string(v, false);
            self.put(k, &val);
        }
    }

    // ---------------------------------------------------------------- 分模式求值


    fn eval_default(&mut self, cur: &AnalyzeValue, rule: &str, first_only: bool) -> AnalyzeValue {
        // legado：AnalyzeByJSoup(result)，非 Element 时按 toString 重新解析
        let (dom, handles) = materialize(cur);
        let ab = JSoupOwned::build(&dom, &handles);
        let ab = match ab {
            Some(a) => a,
            None => return AnalyzeValue::Null,
        };
        if first_only {
            AnalyzeValue::Text(ab.get_string0(rule))
        } else {
            match ab.get_string(rule) {
                Some(s) => AnalyzeValue::Text(s),
                None => AnalyzeValue::Null,
            }
        }
    }

    fn eval_default_list(&mut self, cur: &AnalyzeValue, rule: &str) -> AnalyzeValue {
        let (dom, handles) = materialize(cur);
        let ab = match JSoupOwned::build(&dom, &handles) {
            Some(a) => a,
            None => return AnalyzeValue::Null,
        };
        AnalyzeValue::List(ab.get_string_list(rule))
    }

    fn eval_default_nodes(&mut self, cur: &AnalyzeValue, rule: &str) -> AnalyzeValue {
        let (dom, handles) = materialize(cur);
        let ab = match JSoupOwned::build(&dom, &handles) {
            Some(a) => a,
            None => return AnalyzeValue::Null,
        };
        let hit = ab.get_elements(rule);
        AnalyzeValue::Nodes(dom, hit)
    }

    fn eval_js(&mut self, code: &str, cur: &AnalyzeValue) -> AnalyzeValue {
        let input = js_input_of(cur);
        // legado 注入的只读绑定
        self.js.set_global_str("baseUrl", self.base_url.as_deref().unwrap_or(""));
        self.js
            .set_global_str("redirectUrl", self.redirect_url.as_deref().unwrap_or(""));
        let title = self.get("title");
        self.js.set_global_str("title", &title);
        let next = self.get("nextChapterUrl");
        self.js.set_global_str("nextChapterUrl", &next);
        let src = self.content_text();
        self.js.set_global_str("src", &src);
        match self.js.eval(code, input) {
            Ok(JsOutcome::Str(s)) => AnalyzeValue::Text(s),
            Ok(JsOutcome::List(l)) => AnalyzeValue::List(l),
            Ok(JsOutcome::Null) | Err(_) => AnalyzeValue::Null,
        }
    }

    fn content_text(&self) -> String {
        match &self.content {
            Content::Text(t) => t.clone(),
            Content::Node(d, h) => d.outer_html(*h),
            Content::Html(d) => d
                .root_element()
                .map(|h| d.outer_html(h))
                .unwrap_or_default(),
        }
    }

    /// 对应 AnalyzeByRegex.getElements：每行取第 1 组
    fn eval_regex_strings(&mut self, cur: &AnalyzeValue, rule: &str) -> Vec<String> {
        let regs: Vec<&str> = rule.split("&&").map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        if regs.is_empty() {
            return Vec::new();
        }
        let res = cur.to_string_lossy();
        let rows = regex_get_elements(&res, &regs, 0);
        rows.into_iter()
            .map(|r| r.get(1).cloned().or(r.first().cloned()).unwrap_or_default())
            .collect()
    }

    fn eval_json(&mut self, cur: &AnalyzeValue, rule: &str) -> AnalyzeValue {
        let doc = self
            .json
            .clone()
            .or_else(|| match cur {
                AnalyzeValue::Text(t) => serde_json::from_str::<serde_json::Value>(t).ok(),
                AnalyzeValue::List(v) => {
                    serde_json::from_str::<serde_json::Value>(&v.join("")).ok()
                }
                _ => None,
            });
        let Some(doc) = doc else {
            return AnalyzeValue::Null;
        };
        // `&&` 串联多段路径（legado JSON 规则同样按 && 组合）
        let mut items: Vec<String> = Vec::new();
        for part in rule.split("&&") {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            items.extend(crate::rule::json::to_strings(crate::rule::json::query(&doc, part)));
        }
        if items.is_empty() {
            AnalyzeValue::Null
        } else {
            AnalyzeValue::List(items)
        }
    }

    fn eval_xpath(&mut self, cur: &AnalyzeValue, rule: &str) -> String {
        let (dom, handles) = materialize(cur);
        let xml = dom.serialize_xml_mode(&handles);
        match crate::rule::xpath::evaluate(&xml, rule) {
            Ok(r) => r.strings.join("\n"),
            Err(e) => {
                self.xpath_error = Some(e);
                String::new()
            }
        }
    }

    /// XPath 列表：每个匹配节点回传其 XML 串（与 legado JXNode.toString 行为一致）
    fn eval_xpath_nodes(&mut self, cur: &AnalyzeValue, rule: &str) -> AnalyzeValue {
        let (dom, handles) = materialize(cur);
        let xml = dom.serialize_xml_mode(&handles);
        match crate::rule::xpath::evaluate(&xml, rule) {
            Ok(r) if r.nodes.is_empty() => AnalyzeValue::Null,
            Ok(r) => AnalyzeValue::List(r.nodes),
            Err(e) => {
                self.xpath_error = Some(e);
                AnalyzeValue::Null
            }
        }
    }

    // ---------------------------------------------------------------- 模板/组回填

    /// 对应 `SourceRule.makeUpRule`
    fn make_up_rule(&mut self, sr: &SourceRule, result: &AnalyzeValue) -> ResolvedRule {
        let mut resolved_rule = sr.rule.clone();
        if !sr.rule_param.is_empty() {
            let mut info = String::new();
            let mut index = sr.rule_param.len();
            while index > 0 {
                index -= 1;
                let reg_type = sr.rule_type[index];
                let param = &sr.rule_param[index];
                if reg_type > 0 {
                    let list = result.as_string_list();
                    if let Some(items) = list {
                        if (reg_type as usize) < items.len() {
                            let v = items[reg_type as usize].clone();
                            info = format!("{v}{info}");
                        } else {
                            info = format!("{param}{info}");
                        }
                    } else {
                        info = format!("{param}{info}");
                    }
                } else if reg_type == JS_RULE_TYPE {
                    if SourceRule::looks_like_rule(param) {
                        let single = SourceRule::new(param, Mode::Default, self.is_json);
                        let v = self.get_string(&single.rule, false);
                        info = format!("{v}{info}");
                    } else {
                        match self.js.eval(param, js_input_of(result)) {
                            Ok(JsOutcome::Str(s)) => info = format!("{s}{info}"),
                            Ok(JsOutcome::List(l)) => info = format!("{}{info}", l.join("\n")),
                            Ok(JsOutcome::Null) => {}
                            Err(_) => {}
                        }
                    }
                } else if reg_type == GET_RULE_TYPE {
                    let v = self.get(param);
                    info = format!("{v}{info}");
                } else {
                    info = format!("{param}{info}");
                }
            }
            resolved_rule = info;
        }
        sr.resolve(resolved_rule)
    }
}

/// 把当前值展开成「可继续走 default 的 (dom, handles)」，
/// 与 legado `AnalyzeByJSoup(doc)` 里非 Element 时重新 `Jsoup.parse(toString)` 对齐。
fn materialize(cur: &AnalyzeValue) -> (Rc<Dom>, Vec<Handle>) {
    match cur {
        AnalyzeValue::Nodes(dom, hs) => {
            if hs.len() == 1 {
                (dom.clone(), hs.clone())
            } else {
                let html = dom.outer_html_all(hs);
                let nd = Rc::new(Dom::parse(&html));
                (nd.clone(), nd.root_element().map(|h| vec![h]).unwrap_or_default())
            }
        }
        AnalyzeValue::Text(t) => {
            let nd = Rc::new(Dom::parse(t));
            (nd.clone(), nd.root_element().map(|h| vec![h]).unwrap_or_default())
        }
        AnalyzeValue::List(v) => {
            let nd = Rc::new(Dom::parse(&v.join("\n")));
            (nd.clone(), nd.root_element().map(|h| vec![h]).unwrap_or_default())
        }
        AnalyzeValue::Null => {
            let nd = Rc::new(Dom::parse(""));
            (nd.clone(), Vec::new())
        }
    }
}

/// 由于 `AnalyzeByJsoup` 借用 `&Dom`，而 materialize 可能返回新建的 Rc，
/// 这里用一个只在函数内存活的所有者枚举收敛生命周期。
enum JSoupOwned<'a> {
    Borrowed(&'a Rc<Dom>, Handle),
    Owned(Rc<Dom>, Handle),
}

impl<'a> JSoupOwned<'a> {
    fn build(dom: &'a Rc<Dom>, hs: &[Handle]) -> Option<JSoupOwned<'a>> {
        if hs.len() == 1 {
            Some(JSoupOwned::Borrowed(dom, hs[0]))
        } else {
            None
        }
    }
    fn dom(&self) -> &Dom {
        match self {
            JSoupOwned::Borrowed(d, _) => d,
            JSoupOwned::Owned(d, _) => d,
        }
    }
    fn root(&self) -> Handle {
        match self {
            JSoupOwned::Borrowed(_, h) => *h,
            JSoupOwned::Owned(_, h) => *h,
        }
    }
    fn get_string(&self, rule: &str) -> Option<String> {
        AnalyzeByJsoup::new(self.dom(), self.root()).get_string(rule)
    }
    fn get_string0(&self, rule: &str) -> String {
        AnalyzeByJsoup::new(self.dom(), self.root()).get_string0(rule)
    }
    fn get_string_list(&self, rule: &str) -> Vec<String> {
        AnalyzeByJsoup::new(self.dom(), self.root()).get_string_list(rule)
    }
    fn get_elements(&self, rule: &str) -> Vec<Handle> {
        AnalyzeByJsoup::new(self.dom(), self.root()).get_elements(rule)
    }
}

impl AnalyzeValue {
    pub fn to_string_lossy(&self) -> String {
        match self {
            AnalyzeValue::Null => String::new(),
            AnalyzeValue::Text(t) => t.clone(),
            AnalyzeValue::List(v) => v.join("\n"),
            AnalyzeValue::Nodes(dom, hs) => {
                if hs.len() == 1 {
                    dom.outer_html(hs[0])
                } else {
                    dom.outer_html_all(hs)
                }
            }
        }
    }

    /// Kotlin 里 `(result as? List<String?>)` 只对 List 生效
    pub fn as_string_list(&self) -> Option<&Vec<String>> {
        match self {
            AnalyzeValue::List(v) => Some(v),
            _ => None,
        }
    }
}

fn js_input_of(cur: &AnalyzeValue) -> crate::rule::js::JsInput {
    use crate::rule::js::JsInput;
    match cur {
        AnalyzeValue::Null => JsInput::Null,
        AnalyzeValue::Text(t) => JsInput::Str(t.clone()),
        AnalyzeValue::List(v) => JsInput::List(v.clone()),
        AnalyzeValue::Nodes(dom, hs) => {
            if hs.len() == 1 {
                JsInput::Str(dom.outer_html(hs[0]))
            } else {
                JsInput::Str(dom.outer_html_all(hs))
            }
        }
    }
}

/// 对应 `AnalyzeRule.replaceRegex`
fn replace_regex(result: &str, rule: &ResolvedRule) -> String {
    if rule.replace_regex.is_empty() {
        return result.to_string();
    }
    let re = cached(&rule.replace_regex);
    if rule.replace_first {
        // ##match##replace### 取第一个匹配结果再替换
        match re {
            Some(re) => match re.find(result) {
                Ok(Some(m)) => {
                    let hit = m.as_str();
                    match re.captures(hit) {
                        Ok(Some(_)) => replace_all(hit, &re, &rule.replacement),
                        _ => hit.to_string(),
                    }
                }
                _ => String::new(),
            },
            None => rule.replacement.clone(),
        }
    } else {
        match re {
            Some(re) => replace_all(result, &re, &rule.replacement),
            None => result.replace(&rule.replace_regex, &rule.replacement),
        }
    }
}

/// `AnalyzeByRegex.getElement`
fn regex_get_element(res: &str, regs: &[&str], index: usize) -> Option<Vec<String>> {
    let re = cached(regs[index])?;
    let caps = re.captures(res).ok()??;
    if index + 1 == regs.len() {
        let count = re.captures_len().saturating_sub(1);
        Some(crate::rule::regex::groups(&caps, count))
    } else {
        let mut acc = String::new();
        let mut pos = 0usize;
        loop {
            match re.captures(&res[pos..]) {
                Ok(Some(c)) => {
                    let m = c.get(0).unwrap();
                    acc.push_str(m.as_str());
                    let adv = if m.end() == m.start() { 1 } else { m.end() };
                    pos += m.start() + adv;
                    if pos > res.len() {
                        break;
                    }
                }
                _ => break,
            }
        }
        regex_get_element(&acc, regs, index + 1)
    }
}

/// `AnalyzeByRegex.getElements`
fn regex_get_elements(res: &str, regs: &[&str], index: usize) -> Vec<Vec<String>> {
    let re = match cached(regs[index]) {
        Some(r) => r,
        None => return Vec::new(),
    };
    if re.captures(res).ok().flatten().is_none() {
        return Vec::new();
    }
    if index + 1 == regs.len() {
        let count = re.captures_len().saturating_sub(1);
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos <= res.len() {
            match re.captures(&res[pos..]) {
                Ok(Some(caps)) => {
                    out.push(crate::rule::regex::groups(&caps, count));
                    let m = caps.get(0).unwrap();
                    let adv = if m.end() == m.start() { 1 } else { m.end() };
                    pos += m.start() + adv;
                }
                _ => break,
            }
        }
        out
    } else {
        let mut acc = String::new();
        let mut pos = 0usize;
        while pos <= res.len() {
            match re.captures(&res[pos..]) {
                Ok(Some(caps)) => {
                    let m = caps.get(0).unwrap();
                    acc.push_str(m.as_str());
                    let adv = if m.end() == m.start() { 1 } else { m.end() };
                    pos += m.start() + adv;
                }
                _ => break,
            }
        }
        regex_get_elements(&acc, regs, index + 1)
    }
}

/// `NetworkUtils.getAbsoluteURL`
pub fn absolute_url(base: Option<&str>, url: &str) -> String {
    let u = url.trim();
    if u.is_empty() {
        return String::new();
    }
    if u.starts_with("javascript:") || u.starts_with("data:") {
        return u.to_string();
    }
    let base = match base {
        Some(b) if !b.trim().is_empty() => b.trim().to_string(),
        _ => return u.to_string(),
    };
    match url::Url::parse(&base) {
        Ok(b) => match b.join(u) {
            Ok(j) => j.to_string(),
            Err(_) => u.to_string(),
        },
        Err(_) => {
            // base 不是合法 URL（书源里偶见），退回手工拼接
            if u.starts_with("http://") || u.starts_with("https://") {
                u.to_string()
            } else if u.starts_with('/') {
                let origin = match base.find("://") {
                    Some(i) => {
                        let rest = &base[i + 3..];
                        let end = rest.find('/').unwrap_or(rest.len());
                        base[..i + 3 + end].to_string()
                    }
                    None => base.trim_end_matches('/').to_string(),
                };
                format!("{origin}{u}")
            } else {
                format!("{}/{}", base.trim_end_matches('/'), u)
            }
        }
    }
}

/// `StringEscapeUtils.unescapeHtml4`
fn unescape_html4(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    html_escape::decode_html_entities(s).into_owned()
}
