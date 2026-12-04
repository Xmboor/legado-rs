//! JS 层：用 boa（纯 Rust 引擎）复刻 legado 的 `@js:` / `<js>` / `{{ }}` 执行环境。
//!
//! legado 在安卓上跑 Rhino，注入绑定
//! `java, cookie, cache, source, book, result, baseUrl, chapter, title, src, nextChapterUrl, rssArticle, fromBookInfo`。
//! 书源规则里高频用到的是 `result` / `baseUrl` / `src` / `java.*`，这里按同名协议注入，
//! 并把 `java.exit()` 的「抛异常中断解析」语义映射成 `JsError::Exit`。
//!
//! 宿主函数在网络层接入前先给保守实现（返回空串），这样纯字符串加工类规则
//! （天意文学网这类 `@js:` 净化代码）可以完整跑通，联网类规则等 HTTP 层就绪再补齐。

use boa_engine::property::Attribute;
use boa_engine::{Context, JsNativeError, JsString, JsValue, NativeFunction, Source};

#[derive(Debug)]
pub enum JsError {
    /// java.exit(msg)
    Exit(String),
    Compile(String),
    Runtime(String),
}

impl std::fmt::Display for JsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JsError::Exit(m) => write!(f, "JS 主动退出: {m}"),
            JsError::Compile(m) => write!(f, "JS 语法错误: {m}"),
            JsError::Runtime(m) => write!(f, "JS 运行错误: {m}"),
        }
    }
}

impl std::error::Error for JsError {}

/// JS 求值结果，已归一到引擎内部值域
#[derive(Debug, Clone)]
pub enum JsOutcome {
    Null,
    Str(String),
    List(Vec<String>),
}

/// Rust → JS 的输入值（避免与 `analyze.rs` 的值域互相依赖）
#[derive(Debug, Clone)]
pub enum JsInput {
    Null,
    Str(String),
    List(Vec<String>),
}

pub(crate) const EXIT_MARK: &str = "__legado_exit__::";

const BOOTSTRAP: &str = r#"
var __fetch = (typeof __legadoFetch === 'function') ? __legadoFetch : function(){ return ''; };
var java = { exit: __legadoExit };
var cookie = { getCookie: function(){return '';}, clearCookie: function(){} };
var cache = { get: function(){return '';}, put: function(){}, clear: function(){} };
var source = {};
var book = {};
java.getString = function(u){ return __fetch(String(u)); };
java.ajax = function(u){ return __fetch(Array.isArray(u) ? String(u[0]) : String(u)); };
var __noop = function(){ return ''; };
['get','put','post','md5','base64Encode','base64Decode','encode','decode',
 'escape','unescape','encodeURIComponent','decodeURIComponent','getObj','putObj',
 'time','parseJson','stringify','sql','qs']
  .forEach(function(n){ java[n] = __noop; });
java.exit = __legadoExit;
// 常见 Rhino 侧便利函数，书源里会直接调用
String.prototype.trimAll = function(){ return this.replace(/\s+/g,''); };
"#;

pub struct JsRuntime {
    context: Context,
}

impl Default for JsRuntime {
    fn default() -> Self {
        Self::new()
    }
}

/// boa 的 GC 是线程局部的，线程/进程退出时若堆上还有存活对象，
/// `BoaGc` 的 TLS 析构会直接 panic（"thread local panicked on drop"）。
/// 这里在释放时先把 realm 拆掉再强制回收，保证 GC 归零。
impl Drop for JsRuntime {
    fn drop(&mut self) {
        let mut empty = Context::default();
        std::mem::swap(&mut self.context, &mut empty);
        drop(empty);
        boa_engine::gc::force_collect();
    }
}

impl JsRuntime {
    pub fn new() -> Self {
        Self::build(None)
    }

    /// 带网络宿主的运行时：`java.getString()` / `java.ajax()` 真能取回内容
    pub fn with_fetcher(fetcher: std::sync::Arc<crate::net::Fetcher>) -> Self {
        Self::build(Some(fetcher))
    }

    fn build(fetcher: Option<std::sync::Arc<crate::net::Fetcher>>) -> Self {
        let mut context = Context::default();
        let exit = NativeFunction::from_copy_closure(|_this, args, ctx| {
            let msg = args
                .first()
                .map(|v| js_to_string(v, ctx))
                .unwrap_or_default();
            Err(JsNativeError::error()
                .with_message(format!("{EXIT_MARK}{msg}"))
                .into())
        });
        if context
            .register_global_callable(JsString::from("::__legadoExit".to_string()), 1, exit)
            .is_ok()
        {
            if let Some(fetcher) = fetcher {
                let f = unsafe { NativeFunction::from_closure(move |_this, args, ctx| {
                    let url = args
                        .first()
                        .map(|v| js_to_string(v, ctx))
                        .unwrap_or_default();
                    Ok(JsValue::from(JsString::from(fetcher.get_text(&url))))
                }) };
                let _ = context.register_global_callable(
                    JsString::from("::__legadoFetch".to_string()),
                    1,
                    f,
                );
            }
            let _ = context.eval(Source::from_bytes(BOOTSTRAP.as_bytes()));
        }
        Self { context }
    }

    pub fn set_global_str(&mut self, key: &str, value: &str) {
        let _ = self.context.register_global_property(
            JsString::from(key.to_string()),
            JsValue::from(JsString::from(value.to_string())),
            Attribute::all(),
        );
    }

    pub fn set_global_input(&mut self, key: &str, value: JsInput) {
        let val = self.to_value(value);
        let _ = self.context.register_global_property(
            JsString::from(key.to_string()),
            val,
            Attribute::all(),
        );
    }

    pub fn to_value(&mut self, input: JsInput) -> JsValue {
        match input {
            JsInput::Null => JsValue::null(),
            JsInput::Str(s) => JsValue::from(JsString::from(s)),
            JsInput::List(items) => {
                // 用 JS 字面量构造数组，避免依赖引擎的数组构造 API
                let arr: Vec<String> = items
                    .iter()
                    .map(|s| format!("{}", json_str(s)))
                    .collect();
                let code = format!("[{}]", arr.join(","));
                self.context
                    .eval(Source::from_bytes(code.as_bytes()))
                    .unwrap_or(JsValue::null())
            }
        }
    }

    /// 执行一段 JS
    pub fn eval(&mut self, code: &str, result: JsInput) -> Result<JsOutcome, JsError> {
        self.set_global_input("result", result);
        let out = self.context.eval(Source::from_bytes(code.as_bytes()));
        match out {
            Ok(v) => self.normalize(&v),
            Err(e) => {
                let text = e.to_string();
                if let Some(idx) = text.find(EXIT_MARK) {
                    return Err(JsError::Exit(
                        text[idx + EXIT_MARK.len()..].trim().to_string(),
                    ));
                }
                Err(if text.contains("Syntax") {
                    JsError::Compile(text)
                } else {
                    JsError::Runtime(text)
                })
            }
        }
    }

    /// 归一化：字符串直接用；数组经 `JSON.stringify` 还原为 List；其余转字符串
    fn normalize(&mut self, v: &JsValue) -> Result<JsOutcome, JsError> {
        if v.is_null() || v.is_undefined() {
            return Ok(JsOutcome::Null);
        }
        if let Some(s) = v.as_string() {
            return Ok(JsOutcome::Str(s.to_std_string_lossy()));
        }
        let is_list = {
            let _ = self.context.register_global_property(
                JsString::from("::__v".to_string()),
                v.clone(),
                Attribute::all(),
            );
            matches!(
                self.context
                    .eval(Source::from_bytes(b"Array.isArray(__v) ? '1' : '0'")),
                Ok(x) if js_to_string(&x, &mut self.context) == "1"
            )
        };
        if is_list {
            match self.context.eval(Source::from_bytes(b"JSON.stringify(__v)")) {
                Ok(json) => {
                    let text = js_to_string(&json, &mut self.context);
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text) {
                        if let Some(arr) = parsed.as_array() {
                            let items = arr
                                .iter()
                                .map(|x| match x {
                                    serde_json::Value::String(s) => s.clone(),
                                    other => other.to_string(),
                                })
                                .collect();
                            return Ok(JsOutcome::List(items));
                        }
                    }
                }
                Err(_) => {}
            }
        }
        match v.to_string(&mut self.context) {
            Ok(s) => Ok(JsOutcome::Str(s.to_std_string_lossy())),
            Err(_) => Ok(JsOutcome::Null),
        }
    }

    /// 便捷入口：只要字符串结果
    pub fn eval_str(&mut self, code: &str, result: JsInput) -> Option<String> {
        match self.eval(code, result) {
            Ok(JsOutcome::Str(s)) => Some(s),
            Ok(JsOutcome::List(l)) => Some(l.join("\n")),
            _ => None,
        }
    }
}

fn js_to_string(v: &JsValue, ctx: &mut Context) -> String {
    if let Some(s) = v.as_string() {
        return s.to_std_string_lossy();
    }
    match v.to_string(ctx) {
        Ok(s) => s.to_std_string_lossy(),
        Err(_) => format!("{v:?}"),
    }
}

/// 把 Rust 字符串安全地写成 JS 字面量
fn json_str(s: &str) -> String {
    serde_json::Value::String(s.to_string()).to_string()
}
