//! legado-rs —— 阅读(legado) 书源/订阅源引擎的 Rust 实现。
//!
//! 设计目标：与安卓端 legado 的规则语义保持一致（default/jsoup 规则、`@js:`、
//! `{{}}`、`##正则##`、`@XPath:`、`@Json:`、`@put:`、URL 内联参数与 charset），
//! 在此基础上重写检索调度以获得并发速度收益。

pub mod fetch_book;
#[cfg(feature = "gui")]
pub mod gui;
#[cfg(feature = "gui")]
pub mod gui_extra;

pub mod net;
pub mod replace;
pub mod rss_book;
pub mod rule;
pub mod search;
pub mod storage;
pub mod theme;
pub mod source;
pub mod web_book;
pub mod webdav;

/// boa 的 GC 是线程局部的：进程退出前统一回收一次，避免 TLS 析构 panic
pub fn finish() {
    boa_engine::gc::force_collect();
}
