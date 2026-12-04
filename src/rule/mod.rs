//! legado 规则引擎。
//!
//! 语义来源（逐行对照移植，非“猜测式兼容”）：
//! - `io.legado.app.model.analyzeRule.RuleAnalyzer`
//! - `io.legado.app.model.analyzeRule.AnalyzeByJSoup`（含 `ElementsSingle`）
//! - `io.legado.app.model.analyzeRule.AnalyzeRule.SourceRule` / `splitSourceRule`
//! - `io.legado.app.model.analyzeRule.AnalyzeByRegex`
//! - `io.legado.app.constant.AppPattern.{JS_PATTERN, WebJS_PATTERN, EXP_PATTERN}`

pub mod analyze;
pub mod analyzer;
pub mod dom;
pub mod elements_single;
pub mod js;
pub mod json;
pub mod jsoup;
pub mod regex;
pub mod xpath;
pub mod source_rule;

pub use analyze::{Analyze, AnalyzeValue};
pub use analyzer::RuleAnalyzer;
pub use dom::{CompiledSelector, Dom, Handle};
pub use source_rule::{Mode, SourceRule};
