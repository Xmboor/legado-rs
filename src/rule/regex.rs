//! 正则层：缓存 + Java `Matcher.replaceAll` 的替换语义。
//!
//! legado 的 `##正则##替换` 与 `$1` 取组跑在 JVM 上，而 Rust 生态里没有等价实现：
//! - JDK 支持后顾 `(?<=)` / `(?<!)` 与反向引用，`regex` crate 不支持 → 用 `fancy-regex`；
//! - JDK 的替换串里 `$1`、`${name}`、`\\`、`\Q...\E` 语义与 `fancy-regex` 的
//!   `replacements` 不完全一致 → 这里自己展开。

use fancy_regex::Regex;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

fn cache() -> &'static Mutex<HashMap<String, Option<Regex>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Regex>>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// 编译并缓存正则；语法非法时返回 None（与 legado `runCatching` 后回落字面量一致）
pub fn cached(pattern: &str) -> Option<Regex> {
    {
        let guard = cache().lock().unwrap();
        if let Some(hit) = guard.get(pattern) {
            return hit.clone();
        }
    }
    let compiled = Regex::new(pattern).ok();
    cache()
        .lock()
        .unwrap()
        .insert(pattern.to_string(), compiled.clone());
    compiled
}

/// Java `Matcher.appendReplacement` 的替换串展开。
///
/// 支持：`$0`..`$99`、`${name}`、`\` 转义下一个字符、`\Q...\E` 字面量段。
/// JDK 在引用不存在的组时抛 `IllegalArgumentException`，legado 外层 `runCatching`
/// 会退化成「按字面量替换」，这里保持同样的容错方向。
pub fn expand(replacement: &str, caps: &fancy_regex::Captures, whole: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = replacement.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' => {
                i += 1;
                if i >= chars.len() {
                    out.push('\\');
                    break;
                }
                if chars[i] == 'Q' {
                    // \Q ... \E 原样输出
                    i += 1;
                    while i < chars.len() {
                        if chars[i] == '\\' && i + 1 < chars.len() && chars[i + 1] == 'E' {
                            i += 2;
                            break;
                        }
                        out.push(chars[i]);
                        i += 1;
                    }
                } else {
                    out.push(chars[i]);
                    i += 1;
                }
            }
            '$' => {
                i += 1;
                if i >= chars.len() {
                    out.push('$');
                    break;
                }
                if chars[i] == '{' {
                    let mut name = String::new();
                    i += 1;
                    while i < chars.len() && chars[i] != '}' {
                        name.push(chars[i]);
                        i += 1;
                    }
                    i += 1;
                    if let Some(m) = caps.name(&name) {
                        out.push_str(m.as_str());
                    }
                } else {
                    // 组号：支持两位，前导 0 单独处理（JDK 规定 $0 为整体）
                    let (num, consumed) = parse_group_index(&chars[i..]);
                    i += consumed;
                    match caps.get(num) {
                        Some(m) => out.push_str(m.as_str()),
                        None => {}
                    }
                }
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    let _ = whole;
    out
}

fn parse_group_index(chars: &[char]) -> (usize, usize) {
    if chars.is_empty() {
        return (0, 0);
    }
    if chars[0] == '0' {
        return (0, 1);
    }
    let mut n = 0usize;
    let mut used = 0usize;
    for (k, c) in chars.iter().take(2).enumerate() {
        if c.is_ascii_digit() {
            n = n * 10 + (*c as usize - '0' as usize);
            used = k + 1;
        } else {
            break;
        }
    }
    (n, used.max(1))
}

/// Java `String.replace(Regex, replacement)`：替换全部匹配。
pub fn replace_all(input: &str, re: &Regex, replacement: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    let mut pos = 0usize;
    loop {
        match re.captures(&input[pos..]) {
            Ok(Some(caps)) => {
                let m = caps.get(0).expect("group 0 always present");
                let start = pos + m.start();
                let end = pos + m.end();
                out.push_str(&input[last..start]);
                out.push_str(&expand(replacement, &caps, m.as_str()));
                last = end;
                if end == start {
                    // 零宽匹配：按字符宽度前进，避免死循环也避免切断 UTF-8 序列
                    let step = input[end..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                    pos = end + step;
                    if pos > input.len() {
                        break;
                    }
                    // 重新对齐 last，保证下一段切片合法
                    last = last.max(pos);
                } else {
                    pos = end;
                }
                if pos > input.len() {
                    break;
                }
            }
            _ => break,
        }
    }
    if last <= input.len() {
        out.push_str(&input[last..]);
    }
    out
}

/// Java `matcher.find()` + 组列表（对应 `AnalyzeByRegex`）
pub fn groups(caps: &fancy_regex::Captures, count: usize) -> Vec<String> {
    (0..=count)
        .map(|i| match caps.get(i) {
            Some(m) => m.as_str().to_string(),
            None => String::new(),
        })
        .collect()
}
