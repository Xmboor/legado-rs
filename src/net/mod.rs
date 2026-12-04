//! 网络层：URL 规则解析、编码探测、限速与重试的 HTTP 客户端。

pub mod charset;
pub mod http;
pub mod url_rule;

pub use charset::decode;
pub use http::{Fetcher, HttpResult};
pub use url_rule::{analyze as analyze_url, ResolvedUrl, UrlOption};
