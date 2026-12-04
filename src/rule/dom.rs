//! jsoup 语义的 DOM 层。
//!
//! legado 的 default 规则完全建立在 jsoup 之上，而 `scraper`/`selectors` 走的是
//! W3C CSS 选择器规范，三者必须抹平的差异：
//!
//! 1. jsoup 专有伪类 `:containsOwn()` / `:contains()` / `:eq()` / `:lt()` / `:gt()`
//!    —— CSS 里没有，这里摘出来做后过滤（书源里大量使用，例如
//!    `div.book_box span:containsOwn(作者：)`）。
//! 2. `text()` 的空白归一化：jsoup 在「元素边界」补空格，再把连续空白压成一个空格；
//!    `scraper` 的 `text()` 只是文本节点串联，结果会粘连。
//! 3. `outerHtml()` 的转义与空元素写法（jsoup 默认 UTF-8 + Base 转义）。
//!
//! 另需注意 jsoup 的 `Collector.collect(evaluator, root)` **包含 root 自身**，
//! 而 CSS 的 `element.querySelectorAll()` 不包含 —— `getElementsByTag/Class/Id`
//! 必须按 jsoup 语义实现。

use ego_tree::{NodeRef, Tree};
use scraper::{ElementRef, Html, Node, Selector};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// 节点句柄：解析后的树只读，用 ego-tree 的 NodeId 作稳定标识。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Handle(pub ego_tree::NodeId);

/// jsoup 不渲染文本的标签
const HIDDEN_TAGS: &[&str] = &["script", "style", "head", "title", "template"];

/// HTML 空元素（jsoup 输出时不写自闭合斜杠）
const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

pub struct Dom {
    html: Html,
}

impl Dom {
    /// 解析整页（对应 legado 的 `Jsoup.parse(html)`）
    pub fn parse(src: &str) -> Dom {
        Dom {
            html: Html::parse_document(src),
        }
    }

    /// 解析片段
    pub fn parse_fragment(src: &str) -> Dom {
        Dom {
            html: Html::parse_fragment(src),
        }
    }

    pub fn root(&self) -> Handle {
        Handle(self.tree().root().id())
    }

    /// 文档根下面的 `<html>` 元素
    pub fn root_element(&self) -> Option<Handle> {
        self.tree()
            .root()
            .children()
            .find(|n| n.value().is_element())
            .map(|n| Handle(n.id()))
    }

    fn tree(&self) -> &Tree<Node> {
        &self.html.tree
    }

    fn node(&self, h: Handle) -> &Node {
        self.tree()
            .get(h.0)
            .expect("handle does not belong to this tree")
            .value()
    }

    fn r#ref(&self, h: Handle) -> NodeRef<'_, Node> {
        self.tree().get(h.0).expect("handle does not belong to this tree")
    }

    fn is_element(&self, h: Handle) -> bool {
        self.node(h).is_element()
    }

    pub fn tag(&self, h: Handle) -> Option<&str> {
        self.node(h).as_element().map(|e| e.name())
    }

    pub fn attr(&self, h: Handle, name: &str) -> String {
        self.node(h)
            .as_element()
            .and_then(|e| e.attr(name))
            .unwrap_or("")
            .to_string()
    }

    pub fn attrs(&self, h: Handle) -> Vec<(String, String)> {
        match self.node(h).as_element() {
            Some(e) => e
                .attrs()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            None => Vec::new(),
        }
    }

    pub fn class_names(&self, h: Handle) -> Vec<String> {
        self.node(h)
            .as_element()
            .map(|e| e.classes().map(|c| c.to_string()).collect())
            .unwrap_or_default()
    }

    pub fn has_class(&self, h: Handle, class: &str) -> bool {
        self.node(h)
            .as_element()
            .map(|e| e.classes().any(|c| c == class))
            .unwrap_or(false)
    }

    /// jsoup `children()`：直接子**元素**
    pub fn children(&self, h: Handle) -> Vec<Handle> {
        self.r#ref(h)
            .children()
            .filter(|n| n.value().is_element())
            .map(|n| Handle(n.id()))
            .collect()
    }

    /// 严格后代元素（文档序，不含自身）
    pub fn descendant_elements(&self, h: Handle) -> Vec<Handle> {
        self.r#ref(h)
            .descendants()
            .skip(1)
            .filter(|n| n.value().is_element())
            .map(|n| Handle(n.id()))
            .collect()
    }

    pub fn parent(&self, h: Handle) -> Option<Handle> {
        self.r#ref(h).parent().map(|n| Handle(n.id()))
    }

    pub fn prev_element_sibling(&self, h: Handle) -> Option<Handle> {
        let mut p = self.r#ref(h).prev_sibling();
        while let Some(n) = &p {
            if n.value().is_element() {
                return Some(Handle(n.id()));
            }
            p = n.prev_sibling();
        }
        None
    }

    pub fn next_element_sibling(&self, h: Handle) -> Option<Handle> {
        let mut n = self.r#ref(h).next_sibling();
        while let Some(s) = &n {
            if s.value().is_element() {
                return Some(Handle(s.id()));
            }
            n = s.next_sibling();
        }
        None
    }

    /// jsoup `nextElementSiblings()`
    pub fn next_all(&self, h: Handle) -> Vec<Handle> {
        let mut out = Vec::new();
        let mut cur = self.r#ref(h).next_sibling();
        while let Some(n) = &cur {
            if n.value().is_element() {
                out.push(Handle(n.id()));
            }
            cur = n.next_sibling();
        }
        out
    }

    pub fn prev_all(&self, h: Handle) -> Vec<Handle> {
        let mut out = Vec::new();
        let mut cur = self.r#ref(h).prev_sibling();
        while let Some(n) = &cur {
            if n.value().is_element() {
                out.push(Handle(n.id()));
            }
            cur = n.prev_sibling();
        }
        out.reverse();
        out
    }

    /// jsoup `textNodes()`：直接子文本节点的原始内容
    pub fn text_nodes(&self, h: Handle) -> Vec<String> {
        self.r#ref(h)
            .children()
            .filter_map(|n| match n.value() {
                Node::Text(t) => Some(t.to_string()),
                _ => None,
            })
            .collect()
    }

    /// jsoup `Element.text()`
    pub fn text(&self, h: Handle) -> String {
        let mut out = String::new();
        let mut pending_space = false;
        self.append_text(h, &mut out, &mut pending_space);
        normalize_ws(&out)
    }

    fn append_text(&self, h: Handle, out: &mut String, pending_space: &mut bool) {
        match self.node(h) {
            Node::Text(t) => {
                if *pending_space && !out.is_empty() && !ends_with_ws(out) {
                    out.push(' ');
                }
                out.push_str(t);
                *pending_space = false;
            }
            Node::Element(_) => {
                if let Some(tag) = self.tag(h) {
                    if HIDDEN_TAGS.contains(&tag) {
                        return;
                    }
                }
                if *pending_space && !out.is_empty() && !ends_with_ws(out) {
                    out.push(' ');
                }
                *pending_space = true;
                for c in self.r#ref(h).children() {
                    self.append_text(Handle(c.id()), out, pending_space);
                }
                *pending_space = true;
            }
            _ => {}
        }
    }

    /// jsoup `Element.ownText()`：仅直接子文本节点
    pub fn own_text(&self, h: Handle) -> String {
        let mut out = String::new();
        let mut need = false;
        for c in self.r#ref(h).children() {
            if let Node::Text(t) = c.value() {
                if need && !out.is_empty() && !ends_with_ws(&out) {
                    out.push(' ');
                }
                out.push_str(t);
                need = true;
            }
        }
        normalize_ws(&out)
    }

    /// jsoup `Element.html()`
    pub fn inner_html(&self, h: Handle) -> String {
        let mut out = String::new();
        for c in self.r#ref(h).children() {
            self.serialize(Handle(c.id()), &mut out, &[]);
        }
        out
    }

    /// jsoup `Element.outerHtml()`
    pub fn outer_html(&self, h: Handle) -> String {
        let mut out = String::new();
        self.serialize(h, &mut out, &[]);
        out
    }

    /// legado `Elements.outerHtml()`：多个元素串联
    pub fn outer_html_all(&self, hs: &[Handle]) -> String {
        let mut out = String::new();
        for h in hs {
            self.serialize(*h, &mut out, &[]);
        }
        out
    }

    /// 对应 legado `@html`：先 `select("script"/"style").remove()` 再 outerHtml
    pub fn outer_html_skipping(&self, hs: &[Handle], skip: &[&str]) -> String {
        let mut out = String::new();
        for h in hs {
            self.serialize(*h, &mut out, skip);
        }
        out
    }

    /// 良构 XML 序列化（供 @XPath: 模式）：空元素自闭合、具名实体数字化
    pub fn serialize_xml_mode(&self, hs: &[Handle]) -> String {
        let mut out = String::new();
        for h in hs {
            self.serialize_xml(*h, &mut out);
        }
        out
    }

    fn serialize_xml(&self, h: Handle, out: &mut String) {
        match self.node(h) {
            Node::Text(t) => out.push_str(&xml_escape_text(t)),
            Node::Comment(c) => {
                out.push_str("<!--");
                out.push_str(&xml_escape_text(c));
                out.push_str("-->");
            }
            Node::Element(_) => {
                let tag = self.tag(h).unwrap_or("").to_string();
                out.push('<');
                out.push_str(&tag);
                for (k, v) in self.attrs(h) {
                    out.push(' ');
                    out.push_str(&k);
                    out.push_str("=\"");
                    out.push_str(&xml_escape_attr(&v));
                    out.push('"');
                }
                if VOID_TAGS.contains(&tag.as_str()) {
                    out.push_str("/>");
                    return;
                }
                out.push('>');
                for c in self.r#ref(h).children() {
                    self.serialize_xml(Handle(c.id()), out);
                }
                out.push_str("</");
                out.push_str(&tag);
                out.push('>');
            }
            Node::Document | Node::Fragment | Node::ProcessingInstruction(_) => {
                for c in self.r#ref(h).children() {
                    self.serialize_xml(Handle(c.id()), out);
                }
            }
            Node::Doctype(_) => {}
        }
    }

    fn serialize(&self, h: Handle, out: &mut String, skip: &[&str]) {
        match self.node(h) {
            Node::Text(t) => out.push_str(&escape_text(t)),
            Node::Comment(c) => {
                out.push_str("<!--");
                out.push_str(c);
                out.push_str("-->");
            }
            Node::Doctype(d) => {
                out.push_str("<!doctype ");
                out.push_str(d.name());
                out.push('>');
            }
            Node::Element(_) => {
                let tag = self.tag(h).unwrap_or("").to_string();
                if skip.contains(&tag.as_str()) {
                    return;
                }
                out.push('<');
                out.push_str(&tag);
                for (k, v) in self.attrs(h) {
                    out.push(' ');
                    out.push_str(&k);
                    out.push_str("=\"");
                    out.push_str(&escape_attr(&v));
                    out.push('"');
                }
                out.push('>');
                if VOID_TAGS.contains(&tag.as_str()) {
                    return;
                }
                for c in self.r#ref(h).children() {
                    self.serialize(Handle(c.id()), out, skip);
                }
                out.push_str("</");
                out.push_str(&tag);
                out.push('>');
            }
            Node::Document | Node::Fragment | Node::ProcessingInstruction(_) => {
                for c in self.r#ref(h).children() {
                    self.serialize(Handle(c.id()), out, skip);
                }
            }
        }
    }

    /// CSS 选择（严格后代，文档序）
    pub fn select(&self, h: Handle, sel: &CompiledSelector) -> Vec<Handle> {
        let mut hits = match &sel.base {
            Some(s) => {
                let node = self.r#ref(h);
                match ElementRef::wrap(node) {
                    Some(er) => er.select(s).map(|e| Handle(e.id())).collect(),
                    // 文档/片段根节点：等价于整篇匹配
                    None => self.html.select(s).map(|e| Handle(e.id())).collect(),
                }
            }
            None => self.descendant_elements(h),
        };
        for f in &sel.filters {
            hits = apply_filter(self, hits, f);
        }
        hits
    }

    /// jsoup `getElementsByTag`：Collector 语义，**含自身**
    pub fn get_elements_by_tag(&self, h: Handle, name: &str) -> Vec<Handle> {
        let mut v = Vec::new();
        if self.is_element(h) && self.tag(h).is_some_and(|t| t == name) {
            v.push(h);
        }
        v.extend(
            self.descendant_elements(h)
                .into_iter()
                .filter(|d| self.tag(*d).is_some_and(|t| t == name)),
        );
        v
    }

    /// jsoup `getElementsByClass`：含自身
    pub fn get_elements_by_class(&self, h: Handle, class: &str) -> Vec<Handle> {
        let mut v = Vec::new();
        if self.is_element(h) && self.has_class(h, class) {
            v.push(h);
        }
        v.extend(
            self.descendant_elements(h)
                .into_iter()
                .filter(|d| self.has_class(*d, class)),
        );
        v
    }

    /// jsoup `Collector.collect(Evaluator.Id(id), root)`：含自身
    pub fn get_element_by_id(&self, h: Handle, id: &str) -> Vec<Handle> {
        let mut v = Vec::new();
        if self.is_element(h) && self.attr(h, "id") == id {
            v.push(h);
        }
        v.extend(
            self.descendant_elements(h)
                .into_iter()
                .filter(|d| self.attr(*d, "id") == id),
        );
        v
    }

    /// jsoup `getElementsContainingOwnText`：含自身
    pub fn get_elements_containing_own_text(&self, h: Handle, needle: &str) -> Vec<Handle> {
        let mut v = Vec::new();
        if self.is_element(h) && self.own_text(h).contains(needle) {
            v.push(h);
        }
        v.extend(
            self.descendant_elements(h)
                .into_iter()
                .filter(|d| self.own_text(*d).contains(needle)),
        );
        v
    }
}

fn ends_with_ws(s: &str) -> bool {
    s.chars().next_back().map(is_ws).unwrap_or(false)
}

fn is_ws(c: char) -> bool {
    // jsoup StringUtil.isWhitespace: '\t'..'\r' 与 ' '
    c == ' ' || (c >= '\t' && c <= '\r')
}

/// jsoup 的空白归一化：连续空白压成一个空格并 trim
fn normalize_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending = false;
    for c in s.chars() {
        if is_ws(c) {
            pending = !out.is_empty();
            continue;
        }
        if pending {
            out.push(' ');
            pending = false;
        }
        out.push(c);
    }
    out
}

fn escape_text(s: &str) -> String {
    if !s.contains(['&', '<', '>']) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

fn xml_escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{a0}' => out.push_str("&#160;"),
            _ => out.push(c),
        }
    }
    out
}

fn xml_escape_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\u{a0}' => out.push_str("&#160;"),
            _ => out.push(c),
        }
    }
    out
}

fn escape_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// jsoup 专有伪类的后过滤器
#[derive(Debug, Clone, PartialEq)]
pub enum JsoupFilter {
    ContainsOwn(String),
    Contains(String),
    Matches(String),
    Eq(isize),
    Lt(isize),
    Gt(isize),
}

fn apply_filter(dom: &Dom, mut hs: Vec<Handle>, f: &JsoupFilter) -> Vec<Handle> {
    match f {
        JsoupFilter::ContainsOwn(t) => hs.retain(|h| dom.own_text(*h).contains(t.as_str())),
        JsoupFilter::Contains(t) => hs.retain(|h| dom.text(*h).contains(t.as_str())),
        JsoupFilter::Matches(re) => {
            let rx = crate::rule::regex::cached(re);
            hs.retain(|h| match &rx {
                Some(r) => r.is_match(&dom.own_text(*h)).unwrap_or(false),
                None => false,
            });
        }
        JsoupFilter::Eq(n) => match resolve_index(*n, hs.len()) {
            Some(i) => hs = vec![hs[i]],
            None => hs.clear(),
        },
        JsoupFilter::Lt(n) => {
            let i = clamp_index(*n, hs.len());
            hs.truncate(i);
        }
        JsoupFilter::Gt(n) => {
            let i = clamp_index(*n, hs.len());
            hs = if i + 1 < hs.len() { hs.split_off(i + 1) } else { Vec::new() };
        }
    }
    hs
}

fn resolve_index(n: isize, len: usize) -> Option<usize> {
    if n < 0 {
        let l = len as isize;
        if n + l >= 0 {
            Some((n + l) as usize)
        } else {
            None
        }
    } else if (n as usize) < len {
        Some(n as usize)
    } else {
        None
    }
}

fn clamp_index(n: isize, len: usize) -> usize {
    resolve_index(n, len).unwrap_or(if n < 0 { 0 } else { len.saturating_sub(1) })
}

/// 预处理后的选择器：标准 CSS 部分 + jsoup 专有伪类部分
#[derive(Clone)]
pub struct CompiledSelector {
    pub base: Option<Selector>,
    pub filters: Vec<JsoupFilter>,
}

impl CompiledSelector {
    pub fn is_empty(&self) -> bool {
        self.base.is_none() && self.filters.is_empty()
    }
}

fn selector_cache() -> &'static Mutex<HashMap<String, Option<CompiledSelector>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<CompiledSelector>>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// 选择器缓存：同一选择器会在成百上千个节点上反复求值，
/// `Selector::parse` 的开销不能摊到每次调用上。
pub fn compile_selector(rule: &str) -> Option<CompiledSelector> {
    {
        let guard = selector_cache().lock().unwrap();
        if let Some(hit) = guard.get(rule) {
            return hit.clone();
        }
    }
    let parsed = compile_selector_uncached(rule);
    selector_cache()
        .lock()
        .unwrap()
        .insert(rule.to_string(), parsed.clone());
    parsed
}

/// 把 jsoup 专有伪类从 CSS 串里摘出来。
/// 仅在不在引号 / 方括号 / 圆括号内部时识别 `:name(` 形式。
fn compile_selector_uncached(rule: &str) -> Option<CompiledSelector> {
    let chars: Vec<char> = rule.chars().collect();
    let mut css = String::new();
    let mut filters: Vec<JsoupFilter> = Vec::new();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut depth_paren = 0i32;
    let mut depth_bracket = 0i32;

    while i < chars.len() {
        let c = chars[i];
        if !in_double && c == '\'' {
            in_single = !in_single;
        } else if !in_single && c == '"' {
            in_double = !in_double;
        }
        if !in_single && !in_double {
            match c {
                '(' => depth_paren += 1,
                ')' => depth_paren -= 1,
                '[' => depth_bracket += 1,
                ']' => depth_bracket -= 1,
                _ => {}
            }
            if c == ':' && depth_paren <= 0 && depth_bracket <= 0 {
                if let Some((f, next)) = try_jsoup_pseudo(&chars, i) {
                    filters.push(f);
                    i = next;
                    continue;
                }
            }
        }
        css.push(c);
        i += 1;
    }

    while css.ends_with(':') || css.ends_with('>') {
        css.pop();
    }
    let css = css.trim().to_string();

    if css.is_empty() || css == "*" {
        return Some(CompiledSelector {
            base: None,
            filters,
        });
    }
    // 注意：`Selector::parse` 的错误类型 `SelectorErrorKind<'a>` 借用输入串，
    // 必须先在这里收敛成 owned 的 Option<Selector>，否则会把 `css` 的生命周期带出去。
    let parsed: Option<Selector> = match Selector::parse(css.as_str()) {
        Ok(s) => Some(s),
        Err(_) => None,
    };
    match parsed {
        Some(s) => Some(CompiledSelector {
            base: Some(s),
            filters,
        }),
        // CSS 解析不了：退回「全部后代元素 + 伪类过滤」，
        // 让 `text.`、`children` 之外的怪写法仍有可用结果而不是整条规则报废。
        None => {
            if filters.is_empty() {
                None
            } else {
                Some(CompiledSelector {
                    base: None,
                    filters,
                })
            }
        }
    }
}

enum PseudoKind {
    ContainsOwn,
    Contains,
    Matches,
    Eq,
    Lt,
    Gt,
}

fn try_jsoup_pseudo(chars: &[char], at: usize) -> Option<(JsoupFilter, usize)> {
    for (name, kind) in [
        (":containsOwn(", PseudoKind::ContainsOwn),
        (":containsText(", PseudoKind::Contains),
        (":contains(", PseudoKind::Contains),
        (":matches(", PseudoKind::Matches),
        (":eq(", PseudoKind::Eq),
        (":lt(", PseudoKind::Lt),
        (":gt(", PseudoKind::Gt),
    ] {
        let nchars: Vec<char> = name.chars().collect();
        if chars.len() < at + nchars.len() || chars[at..at + nchars.len()] != nchars[..] {
            continue;
        }
        let start = at + nchars.len();
        let mut end = start;
        while end < chars.len() && chars[end] != ')' {
            end += 1;
        }
        if end >= chars.len() {
            return None;
        }
        let arg: String = chars[start..end].iter().collect();
        let next = end + 1;
        let filter = match kind {
            PseudoKind::ContainsOwn => JsoupFilter::ContainsOwn(arg),
            PseudoKind::Contains => JsoupFilter::Contains(arg),
            PseudoKind::Matches => JsoupFilter::Matches(arg),
            PseudoKind::Eq => JsoupFilter::Eq(arg.trim().parse().unwrap_or(0)),
            PseudoKind::Lt => JsoupFilter::Lt(arg.trim().parse().unwrap_or(0)),
            PseudoKind::Gt => JsoupFilter::Gt(arg.trim().parse().unwrap_or(0)),
        };
        return Some((filter, next));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsoup_text_inserts_space_at_element_boundary() {
        let dom = Dom::parse("<div id=a><span>书</span><span>名</span></div>");
        let h = dom.root_element().unwrap();
        let sel = compile_selector("div#a").unwrap();
        let div = dom.select(h, &sel)[0];
        assert_eq!(dom.text(div), "书 名");
    }

    #[test]
    fn own_text_ignores_children() {
        let dom = Dom::parse("<p>作者：张<span>三</span></p>");
        let p = dom.select(dom.root_element().unwrap(), &compile_selector("p").unwrap())[0];
        assert_eq!(dom.own_text(p), "作者：张");
        assert_eq!(dom.text(p), "作者：张 三");
    }

    #[test]
    fn contains_own_pseudo_class() {
        let dom = Dom::parse(
            "<div class=book_box><span>作者：狐狸</span><span>分类：玄幻</span></div>",
        );
        let sel = compile_selector("div.book_box span:containsOwn(作者：)").unwrap();
        let hits = dom.select(dom.root_element().unwrap(), &sel);
        assert_eq!(hits.len(), 1);
        assert_eq!(dom.text(hits[0]), "作者：狐狸");
    }

    #[test]
    fn serializer_keeps_void_and_escapes() {
        let dom = Dom::parse("<div><br><img src=\"a.png\"><p>x &lt; y</p></div>");
        let d = dom.select(dom.root_element().unwrap(), &compile_selector("div").unwrap())[0];
        assert_eq!(dom.outer_html(d), "<div><br><img src=\"a.png\"><p>x &lt; y</p></div>");
    }
}
