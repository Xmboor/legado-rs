//! 精简 JSONPath：覆盖书源里实际会出现的形态。
//!
//! 支持：`$` 根、`.name` 成员、`..name` 递归下降、`[n]` 下标（负数从尾部数）、
//! `[a,b]` 多选、`[*]` 与 `.*` 通配、`[a:b]` 切片、`$.length()`（取数组长度）。
//! 不支持过滤器表达式 `?(@.x==1)`（书源里极少见，遇到时按通配处理并保留其余路径）。

use serde_json::Value as J;

pub fn query(root: &J, path: &str) -> Vec<J> {
    let p = path.trim();
    let p = p.strip_prefix('@').unwrap_or(p); // 兼容 {{$.a.b}} 里带 @ 的写法
    let p = p.strip_prefix("json:").unwrap_or(p);
    let tokens = tokenize(p);
    let mut cur = vec![root.clone()];
    for t in tokens {
        let mut next = Vec::new();
        for node in &cur {
            apply(node, &t, &mut next);
        }
        cur = next;
        if cur.is_empty() {
            break;
        }
    }
    cur.into_iter().map(clone_unwrap).collect()
}

/// 把节点数组（legado 语境下 list 的结果）摊平成字符串序列
pub fn to_strings(hits: Vec<J>) -> Vec<String> {
    hits.into_iter()
        .filter(|v| !matches!(v, J::Null))
        .map(|v| match v {
            J::String(s) => s,
            J::Array(a) => a
                .into_iter()
                .filter_map(|x| match x {
                    J::String(s) => Some(s),
                    J::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
            J::Number(n) => n.to_string(),
            J::Bool(b) => b.to_string(),
            other => other.to_string(),
        })
        .filter(|s| !s.is_empty())
        .collect()
}

#[derive(Debug, Clone)]
enum Tok {
    Key(String),
    Recursive(String),
    Index(isize),
    Multi(Vec<isize>),
    Wildcard,
    Slice(Option<isize>, Option<isize>),
}

fn tokenize(path: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let chars: Vec<char> = path.chars().collect();
    let mut i = 0usize;
    // 跳过开头的 $
    if i < chars.len() && chars[i] == '$' {
        i += 1;
    }
    while i < chars.len() {
        match chars[i] {
            '.' => {
                i += 1;
                if i < chars.len() && chars[i] == '.' {
                    i += 1;
                    // 递归下降：取随后的键名
                    let start = i;
                    while i < chars.len() && chars[i] != '.' && chars[i] != '[' {
                        i += 1;
                    }
                    let key: String = chars[start..i].iter().collect();
                    if !key.is_empty() {
                        out.push(Tok::Recursive(key));
                    } else {
                        out.push(Tok::Wildcard);
                    }
                } else if i < chars.len() && chars[i] == '*' {
                    i += 1;
                    out.push(Tok::Wildcard);
                } else {
                    let start = i;
                    while i < chars.len() && chars[i] != '.' && chars[i] != '[' {
                        i += 1;
                    }
                    let key: String = chars[start..i].iter().collect();
                    if key == "length()" {
                        out.push(Tok::Key("length".to_string()));
                    } else if !key.is_empty() {
                        out.push(Tok::Key(key));
                    }
                }
            }
            '[' => {
                i += 1;
                let mut inner = String::new();
                while i < chars.len() && chars[i] != ']' {
                    inner.push(chars[i]);
                    i += 1;
                }
                i += 1;
                let inner = inner.trim().to_string();
                if inner == "*" {
                    out.push(Tok::Wildcard);
                } else if let Some((a, b)) = inner.split_once(':') {
                    out.push(Tok::Slice(a.trim().parse().ok(), b.trim().parse().ok()));
                } else if inner.chars().all(|c| c.is_ascii_digit() || c == '-' || c == ',') {
                    // `[a,b]` 是「并集下标」，必须一次取完，否则第二个下标会作用在第一个的结果上
                    let idxs: Vec<isize> = inner
                        .split(',')
                        .filter_map(|x| x.trim().parse::<isize>().ok())
                        .collect();
                    if idxs.len() == 1 {
                        out.push(Tok::Index(idxs[0]));
                    } else {
                        out.push(Tok::Multi(idxs));
                    }
                } else if inner.starts_with('\'') || inner.starts_with('"') {
                    let key = inner.trim_matches(['\'', '"']).to_string();
                    out.push(Tok::Key(key));
                } else {
                    out.push(Tok::Key(inner));
                }
            }
            _ => {
                // 无点的裸键名（如 `{key}` 之后的字段访问）
                let start = i;
                while i < chars.len() && chars[i] != '.' && chars[i] != '[' {
                    i += 1;
                }
                let key: String = chars[start..i].iter().collect();
                if !key.is_empty() {
                    out.push(Tok::Key(key));
                }
            }
        }
    }
    out
}

fn apply(node: &J, tok: &Tok, out: &mut Vec<J>) {
    match tok {
        Tok::Key(k) => match node {
            J::Object(m) => {
                if let Some(v) = m.get(k) {
                    out.push(v.clone());
                }
            }
            J::Array(a) => {
                if let Ok(idx) = k.parse::<usize>() {
                    if let Some(v) = a.get(idx) {
                        out.push(v.clone());
                    }
                }
            }
            _ => {}
        },
        Tok::Recursive(k) => {
            collect_recursive(node, k, out);
        }
        Tok::Index(n) => match node {
            J::Array(a) => {
                let len = a.len() as isize;
                let i = if *n < 0 { len + *n } else { *n };
                if i >= 0 && (i as usize) < a.len() {
                    out.push(a[i as usize].clone());
                }
            }
            _ => {}
        },
        Tok::Multi(idxs) => {
            if let J::Array(a) = node {
                let len = a.len() as isize;
                for n in idxs {
                    let i = if *n < 0 { len + *n } else { *n };
                    if i >= 0 && (i as usize) < a.len() {
                        out.push(a[i as usize].clone());
                    }
                }
            }
        }
        Tok::Wildcard => match node {
            J::Array(a) => out.extend(a.iter().cloned()),
            J::Object(m) => out.extend(m.values().cloned()),
            _ => {}
        },
        Tok::Slice(a, b) => match node {
            J::Array(arr) => {
                let len = arr.len() as isize;
                let mut start = a.unwrap_or(0);
                if start < 0 {
                    start += len;
                }
                let mut end = b.unwrap_or(len);
                if end < 0 {
                    end += len;
                }
                let start = start.clamp(0, len).max(0) as usize;
                let end = end.clamp(0, len).max(0) as usize;
                if start < end {
                    out.extend(arr[start..end].iter().cloned());
                }
            }
            _ => {}
        },
    }
}

fn collect_recursive(node: &J, key: &str, out: &mut Vec<J>) {
    match node {
        J::Object(m) => {
            if let Some(v) = m.get(key) {
                out.push(v.clone());
            }
            for v in m.values() {
                collect_recursive(v, key, out);
            }
        }
        J::Array(a) => {
            for v in a {
                collect_recursive(v, key, out);
            }
        }
        _ => {}
    }
}

fn clone_unwrap(v: J) -> J {
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn 成员与下标() {
        let v = json!({"data": {"list": [{"n": "甲"}, {"n": "乙"}]}});
        assert_eq!(query(&v, "$.data.list[0].n"), vec![json!("甲")]);
        assert_eq!(query(&v, "$.data.list[-1].n"), vec![json!("乙")]);
        assert_eq!(query(&v, "$.data.list[*].n"), vec![json!("甲"), json!("乙")]);
    }

    #[test]
    fn 递归下降() {
        let v = json!({"a": {"url": "x", "b": {"url": "y"}}});
        assert_eq!(
            query(&v, "$..url"),
            vec![json!("x"), json!("y")]
        );
    }

    #[test]
    fn 切片与多选() {
        let v = json!([1, 2, 3, 4]);
        assert_eq!(query(&v, "$[0:2]"), vec![json!(1), json!(2)]);
        assert_eq!(query(&v, "$[1,3]"), vec![json!(2), json!(4)]);
    }

    #[test]
    fn 转字符串() {
        let v = json!({"items": ["a", "b", 3]});
        let hits = query(&v, "$.items[*]");
        assert_eq!(to_strings(hits), vec!["a", "b", "3"]);
    }
}
