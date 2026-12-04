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

/// 外观模式：整窗配色（阅读区主题独立于它）
pub const APPEARANCES: &[&str] = &["白天", "夜间", "跟随系统"];

/// 一套界面配色。alpha 用于叠在 acrylic 毛玻璃上。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub accent: [u8; 3],
    pub on_accent: [u8; 3],
    pub stat: [u8; 3],
    pub card: [u8; 4],
    pub nav: [u8; 4],
    pub panel: [u8; 4],
    pub window_fill: [u8; 4],
    pub extreme: [u8; 4],
    pub faint: [u8; 4],
    pub inactive: [u8; 4],
    pub hovered: [u8; 4],
    pub active: [u8; 4],
    pub acrylic: [u8; 4],
    pub clear: [u8; 4],
}

impl Palette {
    pub fn dark() -> Palette {
        // 夜间大幅重做：加深底色、提高不透明度（之前半透明过度导致发灰糊字），
        // 交互层用更亮的白阶拉开层级
        Palette {
            dark: true,
            accent: [88, 132, 255],
            on_accent: [255, 255, 255],
            stat: [138, 176, 255],
            card: [255, 255, 255, 26],
            nav: [8, 10, 15, 235],
            panel: [12, 14, 20, 225],
            window_fill: [17, 19, 26, 240],
            extreme: [6, 7, 10, 255],
            faint: [255, 255, 255, 22],
            inactive: [255, 255, 255, 30],
            hovered: [255, 255, 255, 52],
            active: [255, 255, 255, 72],
            acrylic: [10, 12, 18, 200],
            clear: [9, 10, 14, 210],
        }
    }

    pub fn light() -> Palette {
        Palette {
            dark: false,
            accent: [58, 104, 230],
            on_accent: [255, 255, 255],
            stat: [58, 104, 230],
            card: [255, 255, 255, 175],
            nav: [250, 250, 252, 185],
            panel: [244, 246, 250, 205],
            window_fill: [252, 252, 254, 235],
            extreme: [224, 228, 236, 255],
            faint: [0, 0, 0, 16],
            inactive: [0, 0, 0, 12],
            hovered: [0, 0, 0, 22],
            active: [0, 0, 0, 32],
            acrylic: [250, 250, 252, 150],
            clear: [243, 244, 247, 160],
        }
    }

    pub fn of(dark: bool) -> Palette {
        if dark {
            Palette::dark()
        } else {
            Palette::light()
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ReaderSettings {
    /// "白天" | "夜间" | "跟随系统"
    pub appearance: String,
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
    /// 阅读背景图（本地文件绝对路径）
    #[serde(default)]
    pub bg_image: Option<String>,
    /// 背景图不透明度 0–1
    #[serde(default = "default_bg_alpha")]
    pub bg_alpha: f32,
    /// 自定义字体文件路径
    #[serde(default)]
    pub font_path: Option<String>,
    /// 正文是否使用自定义字体
    #[serde(default)]
    pub use_custom_font: bool,
    /// 界面缩放倍率；<=0 表示跟随系统 DPI
    #[serde(default)]
    pub ui_scale: f32,
}

fn default_bg_alpha() -> f32 {
    0.55
}

impl Default for ReaderSettings {
    fn default() -> Self {
        ReaderSettings {
            appearance: "跟随系统".into(),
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
            bg_image: None,
            bg_alpha: 0.55,
            font_path: None,
            use_custom_font: false,
            ui_scale: 0.0,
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

/// 外观模式 → 是否深色（跟随系统时由调用方给出系统结果）
pub fn resolves_dark(appearance: &str, system_dark: bool) -> bool {
    match appearance {
        "白天" => false,
        "夜间" => true,
        _ => system_dark,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 外观三档() {
        assert!(!resolves_dark("白天", true));
        assert!(resolves_dark("夜间", false));
        assert!(resolves_dark("跟随系统", true));
        assert!(!resolves_dark("跟随系统", false));
        let d = ReaderSettings::default();
        assert_eq!(d.appearance, "跟随系统");
        assert_ne!(Palette::dark().card, Palette::light().card);
    }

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
