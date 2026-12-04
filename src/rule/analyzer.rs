//! `RuleAnalyzer` 的 Rust 移植 —— 通用的规则切分处理。
//!
//! 对应 Kotlin：`io.legado.app.model.analyzeRule.RuleAnalyzer`
//!
//! 为什么不用正则：legado 的规则里可能同时出现 `&&`（正则与）、`||`、`%%`、`@`
//! 以及选择器内部的 `[...]` / `(...)` 平衡组，纯正则会误切。这里保留原有的
//! 「平衡组感知切分」算法，逐字符复刻。

/// 被处理字符串统一转 `Vec<char>`，索引语义与 Kotlin/Java 的 `String` 下标对齐
/// （legado 规则中出现 astral 平面字符的概率极低，此处按码点计数更稳）。
#[derive(Clone, Debug)]
pub struct RuleAnalyzer {
    queue: Vec<char>,
    pos: usize,
    start: usize,
    start_x: usize,
    rule: Vec<String>,
    step: usize,
    /// 当前分割字符串：`&&` / `||` / `%%` / `@`
    pub elements_type: String,
    /// json / javascript 时使用代码平衡组（`[` `]` 天然平衡，`()` 需另行平衡）
    code: bool,
}

const ESC: char = '\\';

impl RuleAnalyzer {
    pub fn new(data: &str) -> Self {
        Self::with_code(data, false)
    }

    pub fn with_code(data: &str, code: bool) -> Self {
        Self {
            queue: data.chars().collect(),
            pos: 0,
            start: 0,
            start_x: 0,
            rule: Vec::new(),
            step: 0,
            elements_type: String::new(),
            code,
        }
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn slice(&self, from: usize, to: usize) -> String {
        let to = to.min(self.queue.len());
        let from = from.min(to);
        self.queue[from..to].iter().collect()
    }

    pub fn rest(&self, from: usize) -> String {
        self.slice(from, self.queue.len())
    }

    /// 修剪当前规则之前的 `@` 或者空白/控制符
    pub fn trim_head(&mut self) {
        if self.pos >= self.queue.len() {
            return;
        }
        let need = self.queue[self.pos] == '@' || self.queue[self.pos] < '!';
        if need {
            self.pos += 1;
            while self.pos < self.queue.len()
                && (self.queue[self.pos] == '@' || self.queue[self.pos] < '!')
            {
                self.pos += 1;
            }
            self.start = self.pos;
            self.start_x = self.pos;
        }
    }

    /// 将 pos 重置为 0，方便复用
    pub fn reset_pos(&mut self) {
        self.pos = 0;
        self.start_x = 0;
    }

    fn consume_to(&mut self, seq: &[char]) -> bool {
        self.start = self.pos;
        match index_of(&self.queue, seq, self.pos) {
            Some(offset) => {
                self.pos = offset;
                true
            }
            None => false,
        }
    }

    fn consume_to_any(&mut self, seqs: &[Vec<char>]) -> bool {
        let mut p = self.pos;
        while p != self.queue.len() {
            for s in seqs {
                if region_matches(&self.queue, p, s) {
                    self.step = s.len();
                    self.pos = p;
                    return true;
                }
            }
            p += 1;
        }
        false
    }

    fn find_to_any(&self, seq: &[char]) -> isize {
        let mut p = self.pos;
        while p != self.queue.len() {
            for s in seq {
                if self.queue[p] == *s {
                    return p as isize;
                }
            }
            p += 1;
        }
        -1
    }

    /// 拉出一个非内嵌代码平衡组，存在转义文本
    fn chomp_code_balanced(&mut self, open: char, close: char) -> bool {
        let mut p = self.pos;
        let mut depth: i32 = 0;
        let mut other_depth: i32 = 0;
        let mut in_single = false;
        let mut in_double = false;
        loop {
            if p == self.queue.len() {
                break;
            }
            let c = self.queue[p];
            p += 1;
            if c != ESC {
                if c == '\'' && !in_double {
                    in_single = !in_single;
                } else if c == '"' && !in_single {
                    in_double = !in_double;
                }
                if !(in_single || in_double) {
                    if c == '[' {
                        depth += 1;
                    } else if c == ']' {
                        depth -= 1;
                    } else if depth == 0 {
                        if c == open {
                            other_depth += 1;
                        } else if c == close {
                            other_depth -= 1;
                        }
                    }
                }
            } else {
                p += 1;
            }
            if !(depth > 0 || other_depth > 0) {
                break;
            }
        }
        if depth > 0 || other_depth > 0 {
            false
        } else {
            self.pos = p;
            true
        }
    }

    /// 拉出一个规则平衡组：引号内转义字符无效
    fn chomp_rule_balanced(&mut self, open: char, close: char) -> bool {
        let mut p = self.pos;
        let mut depth: i32 = 0;
        let mut in_single = false;
        let mut in_double = false;
        loop {
            if p == self.queue.len() {
                break;
            }
            let c = self.queue[p];
            p += 1;
            if c == '\'' && !in_double {
                in_single = !in_single;
            } else if c == '"' && !in_single {
                in_double = !in_double;
            }
            if in_single || in_double {
                // continue
            } else if c == ESC {
                p += 1;
                // continue
            } else {
                if c == open {
                    depth += 1;
                } else if c == close {
                    depth -= 1;
                }
            }
            if !(depth > 0) {
                break;
            }
        }
        if depth > 0 {
            false
        } else {
            self.pos = p;
            true
        }
    }

    fn chomp_balanced(&mut self, open: char, close: char) -> bool {
        if self.code {
            self.chomp_code_balanced(open, close)
        } else {
            self.chomp_rule_balanced(open, close)
        }
    }

    /// 首段匹配（`elements_type` 为空）
    pub fn split_rule(&mut self, split: &[&str]) -> Vec<String> {
        let seqs: Vec<Vec<char>> = split.iter().map(|s| s.chars().collect()).collect();
        if seqs.len() == 1 {
            self.elements_type = split[0].to_string();
            let et: Vec<char> = self.elements_type.chars().collect();
            if !self.consume_to(&et) {
                let tail = self.rest(self.start_x);
                self.rule.push(tail);
                return std::mem::take(&mut self.rule);
            } else {
                self.step = et.len();
                return self.split_rule_next();
            }
        } else if !self.consume_to_any(&seqs) {
            let tail = self.rest(self.start_x);
            self.rule.push(tail);
            return std::mem::take(&mut self.rule);
        }

        let end = self.pos;
        self.pos = self.start;
        loop {
            let st = self.find_to_any(&['[', '(']);
            if st == -1 {
                let seg = self.slice(self.start_x, end);
                self.rule = vec![seg];
                self.elements_type = self.slice(end, end + self.step);
                self.pos = end + self.step;
                let et: Vec<char> = self.elements_type.chars().collect();
                while self.consume_to(&et) {
                    let (s, p) = (self.start, self.pos);
                    let seg = self.slice(s, p);
                    self.rule.push(seg);
                    self.pos = p + self.step;
                }
                let tail = self.rest(self.pos);
                self.rule.push(tail);
                return std::mem::take(&mut self.rule);
            }
            if (st as usize) > end {
                let seg = self.slice(self.start_x, end);
                self.rule = vec![seg];
                self.elements_type = self.slice(end, end + self.step);
                self.pos = end + self.step;
                let et: Vec<char> = self.elements_type.chars().collect();
                loop {
                    if !self.consume_to(&et) {
                        break;
                    }
                    if self.pos >= st as usize {
                        break;
                    }
                    let (s, p) = (self.start, self.pos);
                    let seg = self.slice(s, p);
                    self.rule.push(seg);
                    self.pos = p + self.step;
                }
                if self.pos > st as usize {
                    self.start_x = self.start;
                    return self.split_rule_next();
                } else {
                    let tail = self.rest(self.pos);
                    self.rule.push(tail);
                    return std::mem::take(&mut self.rule);
                }
            }
            self.pos = st as usize;
            let open = self.queue[self.pos];
            let close = if open == '[' { ']' } else { ')' };
            if !self.chomp_balanced(open, close) {
                // Kotlin 在此抛 Error；移植版保持同样的“规则不完整”语义，
                // 但切分本身不应中断解析流程，这里返回已切分内容 + 剩余串。
                let tail = self.rest(self.start_x);
                self.rule.push(tail);
                return std::mem::take(&mut self.rule);
            }
            if !(end > self.pos) {
                break;
            }
        }
        self.start = self.pos;
        self.split_rule(split)
    }

    /// 二段匹配（`elements_type` 已确定）
    fn split_rule_next(&mut self) -> Vec<String> {
        let end = self.pos;
        self.pos = self.start;
        loop {
            let st = self.find_to_any(&['[', '(']);
            if st == -1 {
                let seg = self.slice(self.start_x, end);
                self.rule.push(seg);
                self.pos = end + self.step;
                let et: Vec<char> = self.elements_type.chars().collect();
                while self.consume_to(&et) {
                    let (s, p) = (self.start, self.pos);
                    let seg = self.slice(s, p);
                    self.rule.push(seg);
                    self.pos = p + self.step;
                }
                let tail = self.rest(self.pos);
                self.rule.push(tail);
                return std::mem::take(&mut self.rule);
            }
            if (st as usize) > end {
                let seg = self.slice(self.start_x, end);
                self.rule.push(seg);
                self.elements_type = self.slice(end, end + self.step);
                self.pos = end + self.step;
                let et: Vec<char> = self.elements_type.chars().collect();
                loop {
                    if !self.consume_to(&et) {
                        break;
                    }
                    if self.pos >= st as usize {
                        break;
                    }
                    let (s, p) = (self.start, self.pos);
                    let seg = self.slice(s, p);
                    self.rule.push(seg);
                    self.pos = p + self.step;
                }
                if self.pos > st as usize {
                    self.start_x = self.start;
                    return self.split_rule_next();
                } else {
                    let tail = self.rest(self.pos);
                    self.rule.push(tail);
                    return std::mem::take(&mut self.rule);
                }
            }
            self.pos = st as usize;
            let open = self.queue[self.pos];
            let close = if open == '[' { ']' } else { ')' };
            if !self.chomp_balanced(open, close) {
                let tail = self.rest(self.start_x);
                self.rule.push(tail);
                return std::mem::take(&mut self.rule);
            }
            if !(end > self.pos) {
                break;
            }
        }
        self.start = self.pos;
        let et: Vec<char> = self.elements_type.chars().collect();
        if !self.consume_to(&et) {
            let tail = self.rest(self.start_x);
            self.rule.push(tail);
            std::mem::take(&mut self.rule)
        } else {
            self.split_rule_next()
        }
    }

    /// 替换内嵌规则：`inner` 起始标志（如 `{$.`），花括号平衡
    pub fn inner_rule_code<F>(&mut self, inner: &str, start_step: usize, end_step: usize, mut f: F) -> Option<String>
    where
        F: FnMut(&str) -> Option<String>,
    {
        let inner: Vec<char> = inner.chars().collect();
        let mut st = String::new();
        while self.consume_to(&inner) {
            let pos_pre = self.pos;
            if self.chomp_code_balanced('{', '}') {
                let inner_str = self.slice(pos_pre + start_step, self.pos - end_step);
                if let Some(frv) = f(&inner_str) {
                    if !frv.is_empty() {
                        st.push_str(&self.slice(self.start_x, pos_pre));
                        st.push_str(&frv);
                        self.start_x = self.pos;
                        continue;
                    }
                }
            }
            self.pos += inner.len();
        }
        if self.start_x == 0 {
            None
        } else {
            st.push_str(&self.rest(self.start_x));
            Some(st)
        }
    }

    /// 替换内嵌规则：起止字符串定界（如 `{{` … `}}`）
    pub fn inner_rule_pairs<F>(&mut self, start_str: &str, end_str: &str, mut f: F) -> String
    where
        F: FnMut(&str) -> Option<String>,
    {
        let s: Vec<char> = start_str.chars().collect();
        let e: Vec<char> = end_str.chars().collect();
        let mut st = String::new();
        while self.consume_to(&s) {
            self.pos += s.len();
            let pos_pre = self.pos;
            if self.consume_to(&e) {
                let inner = self.slice(pos_pre, self.pos);
                let frv = f(&inner).unwrap_or_default();
                st.push_str(&self.slice(self.start_x, pos_pre - s.len()));
                st.push_str(&frv);
                self.pos += e.len();
                self.start_x = self.pos;
            }
        }
        if self.start_x == 0 {
            self.slice(0, self.queue.len())
        } else {
            st.push_str(&self.rest(self.start_x));
            st
        }
    }
}

fn index_of(hay: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(hay.len()));
    }
    if needle.len() > hay.len() {
        return None;
    }
    (from..=(hay.len() - needle.len())).find(|&i| &hay[i..i + needle.len()] == needle)
}

fn region_matches(hay: &[char], at: usize, needle: &[char]) -> bool {
    needle.len() <= hay.len() - at && &hay[at..at + needle.len()] == needle
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split_all(rule: &str, seps: &[&str]) -> (Vec<String>, String) {
        let mut ra = RuleAnalyzer::new(rule);
        let v = ra.split_rule(seps);
        (v, ra.elements_type.clone())
    }

    #[test]
    fn split_or() {
        let (v, t) = split_all("tag.a||tag.b", &["&&", "||", "%%"]);
        assert_eq!(t, "||");
        assert_eq!(v, vec!["tag.a", "tag.b"]);
    }

    #[test]
    fn split_keeps_delimiter_inside_brackets() {
        // 选择器内的 `||` 被 [] 平衡组保护，不应被当作组合分隔符
        let (v, t) = split_all("text.a[b||c]||tag.b", &["&&", "||", "%%"]);
        assert_eq!(t, "||");
        assert_eq!(v, vec!["text.a[b||c]", "tag.b"]);
    }

    #[test]
    fn split_without_brackets_splits_everywhere() {
        let (v, t) = split_all("text.a||x|y||tag.b", &["&&", "||", "%%"]);
        assert_eq!(t, "||");
        assert_eq!(v, vec!["text.a", "x|y", "tag.b"]);
    }

    #[test]
    fn split_at() {
        let mut ra = RuleAnalyzer::new("class.book_info@tag.a@text");
        let v = ra.split_rule(&["@"]);
        assert_eq!(v, vec!["class.book_info", "tag.a", "text"]);
    }

    #[test]
    fn trim_head() {
        let mut ra = RuleAnalyzer::new("  @tag.div@text");
        ra.trim_head();
        let v = ra.split_rule(&["@"]);
        assert_eq!(v, vec!["tag.div", "text"]);
    }
}
