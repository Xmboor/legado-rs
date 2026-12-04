//! 阅读主题与排版设置（参照 Fushi 的阅读体验设计）。
//!
//! - 主题：夜色 / 护眼绿 / 米黄 / 羊皮纸 / 白昼，可「跟随时间」自动切夜色；
//! - 排版微调面板：字号、行距、段距、页边距、栏宽；
//! - 阅读模式：滚动 / 翻页；
//! - 全部持久化到 KV 表的 `reader_settings`。

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug)]
pub struct ReaderTheme {
    pub name: &'static str,
    pub bg: [u8; 3],
    pub text: [u8; 3],
    /// 标题/辅助文字用的弱化色
    pub dim: [u8; 3],
}

pub const THEMES: &[ReaderTheme] = &[
    ReaderTheme { name: "夜色", bg: [24, 26, 32], text: [214, 218, 228], dim: [140, 146, 160] },
    ReaderTheme { name: "护眼", bg: [199, 230, 202], text: [52, 66, 54], dim: [96, 116, 98] },
    ReaderTheme { name: "米黄", bg: [245, 240, 222], text: [72, 64, 50], dim: [128, 116, 96] },
    ReaderTheme { name: "羊皮纸", bg: [236, 226, 199], text: [82, 68, 46], dim: [136, 118, 88] },
    ReaderTheme { name: "白昼", bg: [250, 250, 252], text: [44, 44, 50], dim: [120, 122, 130] },
];

impl ReaderTheme {
    pub fn by_name(name: &str) -> &'static ReaderTheme {
        THEMES.iter().find(|t| t.name == name).unwrap_or(&THEMES[0])
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ReaderSettings {
    pub theme: String,
    pub font: f32,
    /// 行距倍数
    pub line_spacing: f32,
    /// 段距（px）
    pub para_spacing: f32,
    /// 页边距（px）
    pub margin: f32,
    /// 正文栏宽（px）
    pub column_width: f32,
    /// "滚动" 或 "翻页"
    pub mode: String,
    /// 夜间自动（19:00–06:00 使用夜色主题）
    pub follow_time: bool,
    /// 一次性向后缓存的章节数
    pub cache_ahead: usize,
    /// 书架显示：true 封面墙，false 列表
    pub shelf_grid: bool,
}

impl Default for ReaderSettings {
    fn default() -> Self {
        ReaderSettings {
            theme: "夜色".into(),
            font: 19.0,
            line_spacing: 1.7,
            para_spacing: 8.0,
            margin: 36.0,
            column_width: 780.0,
            mode: "滚动".into(),
            follow_time: false,
            cache_ahead: 10,
            shelf_grid: true,
        }
    }
}

impl ReaderSettings {
    /// 结合「跟随时间」计算当前生效主题
    pub fn active_theme(&self) -> &'static ReaderTheme {
        if self.follow_time {
            let hour = chrono::Local::now().format("%H").to_string().parse::<u32>().unwrap_or(12);
            if hour >= 19 || hour < 6 {
                return ReaderTheme::by_name("夜色");
            }
        }
        ReaderTheme::by_name(&self.theme)
    }

    /// 翻页模式一页大约多少正文（按字宽估算，中文近似 1em/字）
    pub fn page_capacity(&self, area_w: f32, area_h: f32) -> usize {
        let col = (self.column_width - self.margin * 2.0).max(240.0).min(area_w - 16.0);
        let per_line = (col / self.font).floor().max(12.0);
        let line_h = self.font * self.line_spacing;
        let lines = (area_h / line_h).floor().max(6.0);
        ((per_line * lines) as usize).max(120)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 主题查找与默认() {
        assert_eq!(ReaderTheme::by_name("护眼").name, "护眼");
        assert_eq!(ReaderTheme::by_name("不存在的").name, "夜色");
        let s = ReaderSettings::default();
        assert_eq!(s.active_theme().name, "夜色");
    }

    #[test]
    fn 序列化往返() {
        let s = ReaderSettings { theme: "米黄".into(), font: 22.0, ..Default::default() };
        let json = serde_json::to_string(&s).unwrap();
        let back: ReaderSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.theme, "米黄");
        assert_eq!(back.font, 22.0);
        // 旧数据缺字段也能回默认值
        let partial: ReaderSettings = serde_json::from_str(r#"{"theme":"白昼"}"#).unwrap();
        assert_eq!(partial.mode, "滚动");
    }

    #[test]
    fn 翻页容量估算合理() {
        let s = ReaderSettings::default();
        let n = s.page_capacity(1000.0, 700.0);
        // 780-72=708 栏宽 ÷19 ≈ 37 字/行；19*1.7≈32 行高 → 700/32≈21 行 → ≈790 字
        assert!((600..=1100).contains(&n), "page_capacity={n}");
    }
}
