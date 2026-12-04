//! `AnalyzeByJSoup.ElementsSingle` 的移植：索引列表处理器。
//!
//! 支持 legado 的两套写法：
//! - 原生：`tag.div.-1:10:2`、`tag.div!0:3`（`:` 分隔索引，`!`/`.` 决定排除还是选择）
//! - jsonPath 风格：`tag.div[-1, 3:-2:-10, 2]`，区间 `start:end[:step]`，
//!   省略左端为 0、省略右端为 `len-1`，全部支持负数；
//!   `tag.div[-1:0]` 可让列表整体反向。

use crate::rule::dom::{compile_selector, Dom, Handle};
use std::collections::HashSet;

#[derive(Clone, Debug)]
enum IndexItem {
    One(i32),
    Range { start: Option<i32>, end: Option<i32>, step: i32 },
}

/// 解析结果：命中索引边界时才有意义，否则整串都当作选择器。
enum Parsed {
    /// 存在索引结构
    Indexed {
        split: char,
        before_rule: String,
        index_default: Vec<i32>,
        indexes: Vec<IndexItem>,
    },
    /// 纯选择器，无索引
    Plain(String),
}

pub struct ElementsSingle {
    split: char,
    before_rule: String,
    index_default: Vec<i32>,
    indexes: Vec<IndexItem>,
}

impl Default for ElementsSingle {
    fn default() -> Self {
        Self::new()
    }
}

impl ElementsSingle {
    pub fn new() -> Self {
        Self {
            split: ' ',
            before_rule: String::new(),
            index_default: Vec::new(),
            indexes: Vec::new(),
        }
    }

    pub fn get_elements_single(&mut self, dom: &Dom, temp: Handle, rule: &str) -> Vec<Handle> {
        self.find_index_set(rule);

        let mut elements: Vec<Handle> = if self.before_rule.is_empty() {
            // 允许索引直接作为根元素，此时前置规则为空，效果与 children 相同
            dom.children(temp)
        } else {
            let rules: Vec<&str> = self.before_rule.split('.').collect();
            let arg = rules.get(1).copied();
            match rules[0] {
                "children" => dom.children(temp),
                "class" => match arg {
                    Some(a) => dom.get_elements_by_class(temp, a),
                    None => Vec::new(),
                },
                "tag" => match arg {
                    Some(a) => dom.get_elements_by_tag(temp, a),
                    None => Vec::new(),
                },
                "id" => match arg {
                    Some(a) => dom.get_element_by_id(temp, a),
                    None => Vec::new(),
                },
                "text" => match arg {
                    Some(a) => dom.get_elements_containing_own_text(temp, a),
                    None => Vec::new(),
                },
                _ => match compile_selector(&self.before_rule) {
                    Some(s) => dom.select(temp, &s),
                    None => Vec::new(),
                },
            }
        };

        let len = elements.len() as i32;
        let last_indexes = if !self.index_default.is_empty() {
            self.index_default.len() as i32 - 1
        } else {
            self.indexes.len() as i32 - 1
        };
        // Kotlin 用 HashSet 收集索引；这里保持插入顺序去重，语义等价且不抖动。
        let mut index_set: Vec<usize> = Vec::new();

        let mut ix = last_indexes;
        while ix >= 0 {
            if self.indexes.is_empty() {
                let it = self.index_default[ix as usize];
                if it >= 0 && it < len {
                    push_unique(&mut index_set, it as usize);
                } else if it < 0 && len >= -it {
                    push_unique(&mut index_set, (it + len) as usize);
                }
            } else {
                match &self.indexes[ix as usize] {
                    IndexItem::Range {
                        start: sx,
                        end: ex,
                        step: stx,
                    } => {
                        let mut start = sx.unwrap_or(0);
                        if start < 0 {
                            start += len;
                        }
                        let mut end = ex.unwrap_or(len - 1);
                        if end < 0 {
                            end += len;
                        }
                        if !((start < 0 && end < 0) || (start >= len && end >= len)) {
                            if start >= len {
                                start = len - 1;
                            } else if start < 0 {
                                start = 0;
                            }
                            if end >= len {
                                end = len - 1;
                            } else if end < 0 {
                                end = 0;
                            }
                            if start == end || *stx >= len {
                                push_unique(&mut index_set, start as usize);
                            } else {
                                let step = if *stx > 0 {
                                    *stx
                                } else if -*stx < len {
                                    stx + len
                                } else {
                                    1
                                };
                                let mut v = start;
                                if end > start {
                                    while v <= end {
                                        push_unique(&mut index_set, v as usize);
                                        v += step;
                                    }
                                } else {
                                    while v >= end {
                                        push_unique(&mut index_set, v as usize);
                                        v += step;
                                    }
                                }
                            }
                        }
                    }
                    IndexItem::One(it) => {
                        if *it >= 0 && *it < len {
                            push_unique(&mut index_set, *it as usize);
                        } else if *it < 0 && len >= -*it {
                            push_unique(&mut index_set, (*it + len) as usize);
                        }
                    }
                }
            }
            ix -= 1;
        }

        match self.split {
            '!' => {
                let drop: HashSet<usize> = index_set.iter().copied().collect();
                elements = elements
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| !drop.contains(i))
                    .map(|(_, h)| h)
                    .collect();
            }
            '.' => {
                elements = index_set
                    .iter()
                    .filter_map(|i| elements.get(*i).copied())
                    .collect();
            }
            _ => {}
        }
        elements
    }

    fn find_index_set(&mut self, rule: &str) {
        let rus: Vec<char> = rule
            .trim_matches(|c: char| c <= ' ')
            .chars()
            .collect();
        let parsed = scan_indexes(&rus);
        match parsed {
            Parsed::Indexed {
                split,
                before_rule,
                index_default,
                indexes,
            } => {
                self.split = split;
                self.before_rule = before_rule;
                self.index_default = index_default;
                self.indexes = indexes;
            }
            Parsed::Plain(s) => {
                self.split = ' ';
                self.before_rule = s;
                self.index_default.clear();
                self.indexes.clear();
            }
        }
    }
}

/// 逆向扫描规则尾部，取出索引列表。
///
/// Kotlin 原文写作 `while (len-- >= 0)`，命中边界时 `return`，其余出口
/// （包括“根本不是索引结构”）都会落到函数末尾的
/// `split = ' '; beforeRule = rus`，这里用 `Parsed::Plain` 表达同一件事。
fn scan_indexes(rus: &[char]) -> Parsed {
    let plain = || Parsed::Plain(rus.iter().collect());
    if rus.is_empty() {
        return plain();
    }

    let head = rus[rus.len() - 1] == ']';
    let mut l = String::new();
    let mut cur_minus = false;
    let mut cur_list: Vec<Option<i32>> = Vec::new();
    let mut indexes: Vec<IndexItem> = Vec::new();
    let mut index_default: Vec<i32> = Vec::new();
    let mut split = '.';

    // 循环体里的 len 即 Kotlin 自减后用于取字符的下标
    let mut len: isize = rus.len() as isize - if head { 2 } else { 1 };

    loop {
        if len < 0 {
            break;
        }
        let mut rl = rus[len as usize];
        if rl == ' ' {
            len -= 1;
            continue;
        }
        if rl.is_ascii_digit() {
            let mut s = String::new();
            s.push(rl);
            s.push_str(&l);
            l = s;
            len -= 1;
            continue;
        }
        if rl == '-' {
            cur_minus = true;
            len -= 1;
            continue;
        }

        let cur_int: Option<i32> = if l.is_empty() {
            None
        } else {
            let v = l.parse::<i32>().unwrap_or(0);
            Some(if cur_minus { -v } else { v })
        };

        if head {
            if rl == ':' {
                cur_list.push(cur_int);
                l.clear();
                cur_minus = false;
                len -= 1;
                continue;
            }
            if cur_list.is_empty() {
                match cur_int {
                    None => break, // 是 jsoup 选择器而非索引列表
                    Some(v) => indexes.push(IndexItem::One(v)),
                }
            } else {
                indexes.push(IndexItem::Range {
                    start: cur_int,
                    end: cur_list.last().copied().flatten(),
                    step: if cur_list.len() == 2 {
                        cur_list.first().and_then(|x| *x).unwrap_or(1)
                    } else {
                        1
                    },
                });
                cur_list.clear();
            }
            if rl == '!' {
                split = '!';
                len -= 1;
                if len < 0 {
                    break;
                }
                rl = rus[len as usize];
                while len > 0 && rl == ' ' {
                    len -= 1;
                    rl = rus[len as usize];
                }
            }
            if rl == '[' {
                return Parsed::Indexed {
                    split,
                    before_rule: rus[..len as usize].iter().collect(),
                    index_default,
                    indexes,
                };
            }
            if rl != ',' {
                break;
            }
        } else if rl == '!' || rl == '.' || rl == ':' {
            let v = l.parse::<i32>().unwrap_or(0);
            index_default.push(if cur_minus { -v } else { v });
            if rl != ':' {
                return Parsed::Indexed {
                    split: rl,
                    before_rule: rus[..len as usize].iter().collect(),
                    index_default,
                    indexes,
                };
            }
        } else {
            break;
        }

        l.clear();
        cur_minus = false;
        len -= 1;
    }

    plain()
}

fn push_unique(v: &mut Vec<usize>, x: usize) {
    if !v.contains(&x) {
        v.push(x);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(rule: &str) -> Parsed {
        let mut es = ElementsSingle::new();
        es.find_index_set(rule);
        if es.split == ' ' {
            Parsed::Plain(es.before_rule.clone())
        } else {
            Parsed::Indexed {
                split: es.split,
                before_rule: es.before_rule.clone(),
                index_default: es.index_default.clone(),
                indexes: es.indexes.clone(),
            }
        }
    }

    #[test]
    fn plain_selector_has_no_index() {
        assert!(matches!(parse("div.book_box"), Parsed::Plain(_)));
    }

    #[test]
    fn legacy_negative_index() {
        match parse("tag.div.-1:10:2") {
            Parsed::Indexed {
                split,
                before_rule,
                index_default,
                ..
            } => {
                assert_eq!(split, '.');
                assert_eq!(before_rule, "tag.div");
                // 逆序收集，最后再还原：-1, 10, 2 → 存为 [2,10,-1] 的反向
                assert_eq!(index_default.len(), 3);
            }
            other => panic!("unexpected {:?}", matches!(other, Parsed::Plain(_))),
        }
    }

    #[test]
    fn bracket_range() {
        match parse("tag.div[-1:0]") {
            Parsed::Indexed {
                before_rule,
                indexes,
                ..
            } => {
                assert_eq!(before_rule, "tag.div");
                assert_eq!(indexes.len(), 1);
            }
            Parsed::Plain(_) => panic!("expected indexed parse"),
        }
    }
}
