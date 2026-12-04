//! 字节流 → 文本：GBK/GB2312/UTF-8 等编码探测与解码。
//!
//! legado 依赖 OkHttp + `Content-Type` / `<meta charset>` 判定，
//! 书源还常在 URL 上直接写 `,{"charset":"gbk"}`，优先级最高。

/// 按优先级解码：显式声明 > BOM > `<meta charset>` > UTF-8 严格 > GBK 兜底
pub fn decode(bytes: &[u8], declared: Option<&str>) -> String {
    if let Some(label) = declared {
        if let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes()) {
            let (cow, _, _) = enc.decode(bytes);
            return normalize_bom(&cow);
        }
    }
    // BOM
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return decode_utf16(bytes, true);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_utf16(bytes, false);
    }
    if let Some(label) = meta_charset(bytes) {
        if let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes()) {
            let (cow, _, _) = enc.decode(bytes);
            return normalize_bom(&cow);
        }
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => {
            // 中文小说站的历史包袱：GBK 系（含 GB2312/BIG5 时 by-label 已覆盖）
            let (cow, _, _) = encoding_rs::GBK.decode(bytes);
            normalize_bom(&cow)
        }
    }
}

fn decode_utf16(bytes: &[u8], little: bool) -> String {
    let body = &bytes[2..];
    let units: Vec<u16> = body
        .chunks(2)
        .filter_map(|c| {
            if c.len() == 2 {
                Some(if little {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                })
            } else {
                None
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

fn normalize_bom(s: &str) -> String {
    s.trim_start_matches('\u{feff}').to_string()
}

/// 从头部字节里找 `<meta ... charset=xxx>`
pub fn meta_charset(bytes: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).to_lowercase();
    let idx = head.find("charset")?;
    let rest = &head[idx + "charset".len()..];
    let rest = rest.trim_start_matches([' ', '=', '"', '\'']);
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .unwrap_or(rest.len());
    let label = &rest[..end];
    if label.is_empty() {
        None
    } else {
        Some(label.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gbk_declared() {
        let (cow, _, _) = encoding_rs::GBK.encode("春光灿烂杨家将");
        let got = decode(&cow, Some("gbk"));
        assert_eq!(got, "春光灿烂杨家将");
    }

    #[test]
    fn gbk_from_meta() {
        let (cow, _, _) = encoding_rs::GBK
            .encode("<meta http-equiv=\"Content-Type\" content=\"text/html; charset=gb2312\">天意");
        let got = decode(&cow, None);
        assert!(got.contains("天意"), "got {got}");
    }

    #[test]
    fn utf8_passthrough() {
        let s = "普通 UTF-8 文本";
        assert_eq!(decode(s.as_bytes(), None), s);
    }
}
