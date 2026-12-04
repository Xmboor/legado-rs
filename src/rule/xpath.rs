//! `@XPath:` 模式：sxd-xpath（纯 Rust，XPath 1.0）。
//!
//! HTML 不是良构 XML，sxd-document 解析不了。做法：先用我们自己的
//! DOM（html5ever 容错解析）把它序列化成良构 XML（空元素自闭合、
//! `&nbsp;` 等具名实体转数字实体、script 文本转义），再交给 sxd 解析求值。
//! 与 legado 的语义对齐点：匹配到的元素节点以「该节点的 XML 串」作为
//! 列表条目回传，下游 default 规则再解析 —— 与安卓端
//! `Jsoup.parse(jxNode.toString())` 的行为一致。

use sxd_document::dom;
use sxd_document::parser;
use sxd_xpath::{Context, Factory, Value};

pub struct XPathOutcome {
    /// 每个匹配节点的 XML 串（供 getElements/列表型规则使用）
    pub nodes: Vec<String>,
    /// 字符串值（供 getString 使用；属性节点=属性值，元素=文本值）
    pub strings: Vec<String>,
}

pub fn evaluate(xml: &str, expr: &str) -> Result<XPathOutcome, String> {
    let package = parser::parse(xml).map_err(|e| format!("XML 解析失败: {e}"))?;
    let doc = package.as_document();
    let factory = Factory::new();
    let xpath = factory
        .build(expr)
        .map_err(|e| format!("XPath 语法错误: {e:?}"))?
        .ok_or_else(|| "XPath 表达式为空".to_string())?;
    let mut context = Context::new();
    let value = xpath
        .evaluate(&mut context, doc.root())
        .map_err(|e| format!("XPath 求值失败: {e:?}"))?;
    let mut out = XPathOutcome {
        nodes: Vec::new(),
        strings: Vec::new(),
    };
    match value {
        Value::Nodeset(ns) => {
            for node in ns.document_order() {
                out.strings.push(node.string_value());
                out.nodes.push(serialize_node(node));
            }
        }
        Value::String(s) => out.strings.push(s),
        Value::Number(n) => out.strings.push(fmt_number(n)),
        Value::Boolean(b) => out.strings.push(b.to_string()),
    }
    Ok(out)
}

fn fmt_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        n.to_string()
    }
}

fn serialize_node(node: sxd_xpath::nodeset::Node<'_>) -> String {
    match node {
        sxd_xpath::nodeset::Node::Element(e) => serialize_element_xml(e),
        sxd_xpath::nodeset::Node::Root(r) => {
            let mut out = String::new();
            for c in r.children() {
                match c {
                    dom::ChildOfRoot::Element(e) => out.push_str(&serialize_element_xml(e)),
                    _ => {}
                }
            }
            out
        }
        sxd_xpath::nodeset::Node::Attribute(a) => a.value().to_string(),
        sxd_xpath::nodeset::Node::Text(t) => t.text().to_string(),
        _ => node.string_value(),
    }
}

fn escape_xml_text(s: &str) -> String {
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

fn escape_xml_attr(s: &str) -> String {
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

fn serialize_element_xml(e: dom::Element<'_>) -> String {
    let mut out = String::new();
    out.push('<');
    out.push_str(e.name().local_part());
    for a in e.attributes() {
        out.push(' ');
        out.push_str(a.name().local_part());
        out.push_str("=\"");
        out.push_str(&escape_xml_attr(a.value()));
        out.push('"');
    }
    let has_children = e.children().len() > 0;
    if !has_children {
        out.push_str("/>");
        return out;
    }
    out.push('>');
    for c in e.children() {
        match c {
            dom::ChildOfElement::Element(child) => out.push_str(&serialize_element_xml(child)),
            dom::ChildOfElement::Text(t) => out.push_str(&escape_xml_text(t.text())),
            dom::ChildOfElement::Comment(c) => {
                out.push_str("<!--");
                out.push_str(c.text());
                out.push_str("-->");
            }
            dom::ChildOfElement::ProcessingInstruction(_) => {}
        }
    }
    out.push_str("</");
    out.push_str(e.name().local_part());
    out.push('>');
    out
}

/// 把我们的 DOM 序列化成 sxd 能解析的良构 XML
pub fn dom_to_xml(html: &str) -> String {
    let dom = crate::rule::dom::Dom::parse(html);
    let root = match dom.root_element() {
        Some(r) => vec![r],
        None => return String::new(),
    };
    dom.serialize_xml_mode(&root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html转xml可解析() {
        let xml = dom_to_xml("<html><body><div class=a><br><p>文本</p></div></body></html>");
        assert!(xml.contains("<br/>"), "空元素应自闭合: {xml}");
        assert!(xml.contains("<p>文本</p>"));
    }

    #[test]
    fn nbsp转数字实体() {
        let xml = dom_to_xml("<p>a\u{a0}b</p>");
        assert!(xml.contains("&#160;"), "实体应数字化: {xml}");
        let r = evaluate(&xml, "//p").unwrap();
        assert_eq!(r.strings[0], "a\u{a0}b");
    }

    #[test]
    fn xpath取列表与属性() {
        let xml = dom_to_xml(
            "<html><body><ul><li><a href=\"/1.html\">第一章</a></li><li><a href=\"/2.html\">第二章</a></li></ul></body></html>",
        );
        let r = evaluate(&xml, "//ul/li/a").unwrap();
        assert_eq!(r.nodes.len(), 2);
        assert!(r.nodes[0].contains("/1.html"));
        let r2 = evaluate(&xml, "//ul/li/a/@href").unwrap();
        assert_eq!(r2.strings, vec!["/1.html", "/2.html"]);
    }

    #[test]
    fn xpath文本与计数() {
        let xml = dom_to_xml("<html><body><p>第1章</p><p>第2章</p></body></html>");
        assert_eq!(evaluate(&xml, "count(//p)").unwrap().strings, vec!["2"]);
        assert_eq!(
            evaluate(&xml, "//p[1]").unwrap().strings,
            vec!["第1章"]
        );
    }
}
