//! 原生窗口 GUI（eframe/egui，glow 后端）。
//!
//! 中文字体：egui 自带字体不含 CJK，运行时按顺序探测 Windows 系统字体
//! （微软雅黑 → 黑体 → 宋体），全部 miss 时给出明确提示而不是显示方框。
//!
//! 并发模型：所有网络操作都丢到独立线程（复用 SourceClient / search 模块），
//! 结果经 mpsc 通道回 UI 线程，egui 每帧 try_recv —— 界面永不卡顿，
//! 且「停止检索」只是置标志位，后台线程自己收尾。

use crate::fetch_book::SourceClient;
use crate::search::{self, SourceStats};
use crate::source::{parse_book_sources, BookSource};
use crate::storage::{Store, TOC_CACHE, CONTENT_CACHE, SHELF, PROGRESS, SOURCES, KV};
use crate::theme::ReaderSettings;
use crate::web_book::{BookInfo, Chapter, Content};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

type UiMsg = UiEvent;

pub enum UiEvent {
    ExploreReady {
        key: String,
        books: Vec<BookInfo>,
        ms: u128,
    },
    SearchHit(crate::search::BookHit),
    SearchDone {
        dispatched: usize,
        finished: usize,
        ms: u128,
        early: bool,
    },
    BookInfoReady(BookInfo),
    TocReady {
        book_url: String,
        chapters: Vec<Chapter>,
        ms: u128,
    },
    ContentReady {
        url: String,
        content: Content,
        ms: u128,
    },
    RssArticlesReady {
        articles: Vec<crate::source::rss::Article>,
        ms: u128,
    },
    RssContentReady {
        title: String,
        body: String,
        ms: u128,
        cleaned: usize,
    },
    RssImportText(String),
    BookSourceText(String),
    RulesText(String),
    DavTested(Result<usize, String>),
    DavUploaded(Result<String, String>),
    DavFetched(Result<String, String>),
    DavListed(Result<Vec<crate::webdav::DavEntry>, String>),
    CacheProgress {
        done: usize,
        total: usize,
        title: String,
    },
    CachePut {
        url: String,
        body: String,
    },
    CacheDone {
        count: usize,
        total: usize,
    },
    Failed(String),
}

#[derive(Clone, Copy, PartialEq)]
pub enum View {
    Home,
    Shelf,
    Explore,
    Search,
    Sources,
    Rss,
    Rules,
    Reader,
    Settings,
}

pub struct App {
    pub store: Store,
    pub sources: Vec<Arc<BookSource>>,
    pub clients: HashMap<String, Arc<SourceClient>>,
    pub stats: SourceStats,
    pub rx: mpsc::Receiver<UiMsg>,
    pub tx: mpsc::Sender<UiMsg>,
    pub busy: Arc<AtomicBool>,
    pub stop_flag: Arc<AtomicBool>,
    pub view: View,
    // 发现页
    pub explore_source: usize,
    pub explore_cat: usize,
    pub explore_page: usize,
    pub explore_key: String,
    pub explore_books: Vec<BookInfo>,
    pub explore_ms: u128,
    // 搜索
    pub query: String,
    pub hits: Vec<crate::search::BookHit>,
    pub search_log: Vec<String>,
    pub search_ms: u128,
    // 书架
    pub shelf: Vec<(String, BookInfo)>,
    // 阅读器
    pub reader_book: Option<BookInfo>,
    pub reader_chapters: Vec<Chapter>,
    pub reader_index: usize,
    pub reader_content: String,
    pub reader_ms: u128,
    pub reader_font: f32,
    pub reader_error: String,
    // 状态提示
    pub toast: String,
    // 书源导入
    pub import_path: String,
    // 订阅源
    pub rss_sources: Vec<std::sync::Arc<crate::source::rss::RssSource>>,
    pub rss_clients: HashMap<String, std::sync::Arc<crate::rss_book::RssClient>>,
    pub rss_sel: usize,
    pub rss_cat: usize,
    pub rss_articles: Vec<crate::source::rss::Article>,
    pub rss_content: String,
    pub rss_content_title: String,
    pub rss_ms: u128,
    pub rss_import_path: String,
    pub rss_paste: String,
    // 净化替换规则
    pub rules: Vec<crate::replace::ReplaceRule>,
    // 阅读设置与主题（参照 Fushi）
    pub settings: ReaderSettings,
    pub settings_open: bool,
    pub reader_page: usize,
    pub reader_pages: usize,
    pub cache_task: Option<(usize, usize, String)>,
    pub shelf_group: String,
    pub progress_map: std::collections::HashMap<String, (usize, usize)>,
    pub last_read: Option<String>,
    // 外观模式
    pub applied_dark: Option<bool>,
    pub hwnd: Option<std::num::NonZeroIsize>,
    // WebDAV
    pub dav_cfg: crate::webdav::WebDavConfig,
    pub dav_backups: Vec<crate::webdav::DavEntry>,
    pub dav_status: String,
    // 字体基线（叠加用户字体用）
    pub base_fonts: egui::FontDefinitions,
    pub rules_path: String,
    // 封面图
    pub covers: HashMap<String, egui::TextureHandle>,
    pub cover_pending: std::collections::HashSet<String>,
    pub img_tx: mpsc::Sender<(String, egui::ColorImage)>,
    pub img_rx: mpsc::Receiver<(String, egui::ColorImage)>,
}

fn find_cjk_font() -> Option<PathBuf> {
    const CANDIDATES: &[&str] = &[
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyhbd.ttc",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
        r"C:\Windows\Fonts\msjh.ttc",
        r"C:\Windows\Fonts\Deng.ttf",
    ];
    CANDIDATES.iter().map(PathBuf::from).find(|p| p.exists())
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        use raw_window_handle::HasWindowHandle;
        let mut hwnd: Option<std::num::NonZeroIsize> = None;
        if let Ok(h) = cc.window_handle() {
            if let raw_window_handle::RawWindowHandle::Win32(w) = h.as_raw() {
                hwnd = std::num::NonZeroIsize::new(w.hwnd.get());
            }
        }
        apply_backdrop(cc, hwnd);
        let mut fonts = egui::FontDefinitions::default();
        let mut font_note = String::new();
        if let Some(path) = find_cjk_font() {
            if let Ok(bytes) = std::fs::read(&path) {
                let name = format!("cjk_{}", path.file_stem().unwrap_or_default().to_string_lossy());
                fonts.font_data.insert(
                    name.clone(),
                    egui::FontData::from_owned(bytes).into(),
                );
                // 塞进 Proportional 与 Monospace 两个族，保证所有文本都能命中
                for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                    fonts.families.entry(fam).or_default().insert(0, name.clone());
                }
            } else {
                font_note = format!("字体读取失败: {}", path.display());
            }
        } else {
            font_note = "未找到系统中文字体（msyh/simhei/simsun）".to_string();
        }
        cc.egui_ctx.set_fonts(fonts.clone());
        let base_fonts = fonts;

        let store = Store::open(data_dir().join("legado.redb")).expect("打开数据库失败");
        let sources: Vec<Arc<BookSource>> = store
            .entries(SOURCES)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(_, json)| parse_book_sources(&json).into_iter().next())
            .map(Arc::new)
            .collect();
        let (tx, rx) = mpsc::channel();
        let (img_tx, img_rx) = mpsc::channel();
        let settings = Self::load_settings(&store);
        let last_read = store.get_raw(KV, "last_read").ok().flatten();
        let dav_cfg_loaded: crate::webdav::WebDavConfig = store
            .get_raw(KV, "webdav_cfg")
            .ok()
            .flatten()
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default();
        let mut app = App {
            store,
            sources,
            clients: HashMap::new(),
            stats: SourceStats::default(),
            rx,
            tx,
            busy: Arc::new(AtomicBool::new(false)),
            stop_flag: Arc::new(AtomicBool::new(false)),
            view: View::Home,
            explore_source: 0,
            explore_cat: 0,
            explore_page: 1,
            explore_key: String::new(),
            explore_books: Vec::new(),
            explore_ms: 0,
            query: String::new(),
            hits: Vec::new(),
            search_log: Vec::new(),
            search_ms: 0,
            shelf: Vec::new(),
            reader_book: None,
            reader_chapters: Vec::new(),
            reader_index: 0,
            reader_content: String::new(),
            reader_ms: 0,
            reader_font: 19.0,
            reader_error: String::new(),
            toast: font_note,
            import_path: String::new(),
            rss_sources: Vec::new(),
            rss_clients: HashMap::new(),
            rss_sel: 0,
            rss_cat: 0,
            rss_articles: Vec::new(),
            rss_content: String::new(),
            rss_content_title: String::new(),
            rss_ms: 0,
            rss_import_path: String::new(),
            rss_paste: String::new(),
            rules: Vec::new(),
            rules_path: String::new(),
            covers: HashMap::new(),
            cover_pending: std::collections::HashSet::new(),
            img_tx,
            img_rx,
            settings,
            settings_open: false,
            reader_page: 0,
            reader_pages: 0,
            cache_task: None,
            shelf_group: "全部".to_string(),
            progress_map: std::collections::HashMap::new(),
            last_read,
            applied_dark: None,
            hwnd,
            dav_cfg: dav_cfg_loaded,
            dav_backups: Vec::new(),
            dav_status: String::new(),
            base_fonts,
        };
        app.reload_rules();
        app.reload_rss();
        let mut app = app.reload_shelf();
        if let Ok(a) = std::env::var("LEGADO_APPEARANCE") {
            app.settings.appearance = a;
        }
        // 启动时恢复界面缩放、用户字体与背景图
        if app.settings.ui_scale > 0.0 {
            cc.egui_ctx.set_zoom_factor(app.settings.ui_scale);
        }
        app.apply_user_font(&cc.egui_ctx);
        if let Some(bg) = app.settings.bg_image.clone() {
            app.load_bg_texture(&bg);
        }
        let sys_dark = cc
            .egui_ctx
            .system_theme()
            .map(|t| t == egui::Theme::Dark)
            .unwrap_or(true);
        let want = crate::theme::resolves_dark(&app.settings.appearance, sys_dark);
        apply_appearance(&cc.egui_ctx, want, app.hwnd);
        app.applied_dark = Some(want);
        app
    }

    fn reload_shelf_inplace(&mut self) {
        self.shelf = self
            .store
            .entries(SHELF)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(k, v)| {
                serde_json::from_str::<BookInfo>(&v)
                    .ok()
                    .map(|b| (k, b))
            })
            .collect();
        self.shelf.sort_by(|a, b| a.0.cmp(&b.0));
    }

    fn reload_shelf(mut self) -> Self {
        self.reload_shelf_inplace();
        self
    }

    fn client(&mut self, idx: usize) -> Option<Arc<SourceClient>> {
        let src = self.sources.get(idx)?.clone();
        let key = src.book_source_url.clone();
        if let Some(c) = self.clients.get(&key) {
            return Some(c.clone());
        }
        let c = Arc::new(SourceClient::new((*src).clone()));
        self.clients.insert(key, c.clone());
        Some(c)
    }

    pub fn spawn(&mut self, f: impl FnOnce(mpsc::Sender<UiMsg>) + Send + 'static) {
        if self.busy.swap(true, Ordering::Relaxed) {
            self.toast = "已有任务在进行中".to_string();
            return;
        }
        let tx = self.tx.clone();
        let busy = self.busy.clone();
        std::thread::spawn(move || {
            f(tx);
            busy.store(false, Ordering::Relaxed);
        });
    }
}

fn data_dir() -> PathBuf {
    let mut p = std::env::current_exe()
        .ok()
        .and_then(|x| x.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    p.push("legado-rs-data");
    p
}

// ------------------------------------------------ 主题

use std::sync::atomic::AtomicU8;

/// 当前界面是否为深色（0=浅色, 1=深色）。配色助手都读它，外观切换时刷新。
pub(crate) static DARK_MODE: AtomicU8 = AtomicU8::new(1);

/// 动态强调色：跟随当前模块（音游感：选中哪个模块，全局主色就变成它的颜色）
static ACC_R: AtomicU8 = AtomicU8::new(96);
static ACC_G: AtomicU8 = AtomicU8::new(165);
static ACC_B: AtomicU8 = AtomicU8::new(250);

/// 每个模块的专属霓虹色（参照节奏游戏的高饱和强调色）
pub(crate) fn module_rgb(v: View) -> (u8, u8, u8) {
    match v {
        View::Home => (96, 165, 250),    // 天蓝
        View::Shelf => (86, 205, 140),   // 翠绿
        View::Explore => (64, 172, 255),  // 亮蓝
        View::Search => (170, 122, 255),  // 紫罗兰
        View::Sources => (255, 164, 66),  // 琥珀橙
        View::Rss => (52, 212, 210),     // 青色
        View::Rules => (255, 112, 154),   // 玫粉
        View::Reader => (255, 208, 92),   // 金黄
        View::Settings => (152, 160, 178),// 灰蓝
    }
}

pub(crate) fn module_color(v: View) -> egui::Color32 {
    let (r, g, b) = module_rgb(v);
    egui::Color32::from_rgb(r, g, b)
}

/// 切换模块/外观时刷新全局强调色
pub(crate) fn set_module_accent(v: View) {
    let (mut r, mut g, mut b) = module_rgb(v);
    if DARK_MODE.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        // 浅色背景下压暗，保证白字按钮可读
        r = (r as f32 * 0.80) as u8;
        g = (g as f32 * 0.80) as u8;
        b = (b as f32 * 0.86) as u8;
    }
    ACC_R.store(r, std::sync::atomic::Ordering::Relaxed);
    ACC_G.store(g, std::sync::atomic::Ordering::Relaxed);
    ACC_B.store(b, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn pal() -> crate::theme::Palette {
    crate::theme::Palette::of(DARK_MODE.load(std::sync::atomic::Ordering::Relaxed) == 1)
}

/// 主强调色（跟随当前模块的霓虹色）
pub(crate) fn accent() -> egui::Color32 {
    egui::Color32::from_rgb(
        ACC_R.load(std::sync::atomic::Ordering::Relaxed),
        ACC_G.load(std::sync::atomic::Ordering::Relaxed),
        ACC_B.load(std::sync::atomic::Ordering::Relaxed),
    )
}
/// 列表卡片底色（半透明，让 acrylic 透出来）
pub(crate) fn card_color() -> egui::Color32 {
    let c = pal().card;
    egui::Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}
/// 侧栏底色
pub(crate) fn nav_color() -> egui::Color32 {
    let c = pal().nav;
    egui::Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}
/// 统计数字 / 模块大字母 / 标题下划线
pub(crate) fn stat_color() -> egui::Color32 {
    accent()
}

/// 原生文件选择框（PowerShell WinForms + CREATE_NO_WINDOW，不闪黑框）
pub(crate) fn pick_file(title: &str, filter: &str) -> Option<std::path::PathBuf> {
    // rfd 走 Windows 原生 IFileOpenDialog（COM），秒开、无子进程、无黑框
    let mut dlg = rfd::FileDialog::new().set_title(title);
    // 把 "名称|*.ext;*.ext2|名称2|*.*" 解析成 rfd 过滤器
    let parts: Vec<&str> = filter.split('|').collect();
    let mut i = 0usize;
    while i + 1 < parts.len() {
        let exts: Vec<&str> = parts[i + 1]
            .split(';')
            .map(|e| e.trim_start_matches('*').trim_start_matches('.'))
            .filter(|e| !e.is_empty())
            .collect();
        if exts.is_empty() {
            dlg = dlg.add_filter(parts[i], &["*"]);
        } else {
            dlg = dlg.add_filter(parts[i], &exts);
        }
        i += 2;
    }
    dlg.pick_file()
}

pub(crate) fn pick_file_json() -> Option<std::path::PathBuf> {
    pick_file(
        "选择书源/规则 JSON 文件",
        "JSON 文件|*.json|文本文件|*.txt|所有文件|*.*",
    )
}

pub(crate) fn pick_file_image() -> Option<std::path::PathBuf> {
    pick_file(
        "选择背景图片",
        "图片|*.png;*.jpg;*.jpeg;*.webp;*.gif|所有文件|*.*",
    )
}

pub(crate) fn pick_file_font() -> Option<std::path::PathBuf> {
    pick_file(
        "选择字体文件",
        "字体|*.ttf;*.otf;*.ttc|所有文件|*.*",
    )
}

/// 霓虹胶囊：选中=实色+光晕，未选=悬停淡亮。右侧所有可选项统一用它。
pub(crate) fn chip(ui: &mut egui::Ui, label: &str, selected: bool) -> bool {
    let mc = accent();
    let w = label.chars().count() as f32 * 15.5 + 30.0;
    let (rect, resp) = ui.allocate_at_least(
        egui::vec2(w.max(56.0), 32.0),
        egui::Sense::click(),
    );
    let p = ui.painter_at(rect.expand(6.0));
    let dark = pal().dark;
    if selected {
        p.rect_filled(
            rect.expand(if dark { 3.0 } else { 2.0 }),
            egui::Rounding::same(13),
            mc.gamma_multiply(if dark { 0.34 } else { 0.20 }),
        );
        p.rect_filled(rect, egui::Rounding::same(11), mc);
        let (r, g, b) = (mc.r(), mc.g(), mc.b());
        let lum = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
        let fg = if lum > 165.0 {
            egui::Color32::from_rgb(18, 20, 26)
        } else {
            egui::Color32::WHITE
        };
        p.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::new(15.0, egui::FontFamily::Proportional),
            fg,
        );
    } else {
        if resp.hovered() {
            p.rect_filled(
                rect,
                egui::Rounding::same(11),
                mc.gamma_multiply(if dark { 0.20 } else { 0.13 }),
            );
        }
        p.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::new(15.0, egui::FontFamily::Proportional),
            ui.visuals().text_color().gamma_multiply(if resp.hovered() { 1.0 } else { 0.85 }),
        );
    }
    resp.clicked()
}

/// 列表标题按钮的文字色：跟随 visuals 正文色
pub(crate) fn accent_text_hint() -> egui::Color32 {
    // Button 构造期拿不到 ui，用 DARK_MODE 直接推
    if DARK_MODE.load(std::sync::atomic::Ordering::Relaxed) == 1 {
        egui::Color32::from_gray(215)
    } else {
        egui::Color32::from_gray(45)
    }
}

/// 带霓虹下划线的小节标题
pub(crate) fn titled(ui: &mut egui::Ui, text: &str) {
    let ink = ui.visuals().text_color();
    let resp = ui.label(egui::RichText::new(text).size(23.0).strong().color(ink));
    let r = resp.rect;
    ui.painter().rect_filled(
        egui::Rect::from_min_size(
            egui::pos2(r.min.x + 1.0, r.max.y + 3.0),
            egui::vec2(46.0, 3.5),
        ),
        egui::Rounding::same(2),
        accent().gamma_multiply(0.9),
    );
    ui.add_space(8.0);
}
/// 次级文字
pub(crate) fn dim() -> egui::Color32 {
    if pal().dark {
        egui::Color32::from_rgb(158, 164, 178)
    } else {
        egui::Color32::from_rgb(110, 116, 130)
    }
}

/// 只存 HWND 的句柄壳，用于二次调用 window-vibrancy
#[derive(Clone, Copy)]
pub(crate) struct HwndHandle(pub std::num::NonZeroIsize);

impl raw_window_handle::HasWindowHandle for HwndHandle {
    fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        let h = raw_window_handle::Win32WindowHandle::new(self.0);
        Ok(unsafe {
            raw_window_handle::WindowHandle::borrow_raw(raw_window_handle::RawWindowHandle::Win32(h))
        })
    }
}

pub(crate) fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::group(ui.style())
        .fill(card_color())
        .stroke(egui::Stroke::NONE)
        .rounding(egui::Rounding::same(10))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, add)
        .inner
}

/// 主操作按钮
pub(crate) fn action_btn(text: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).size(15.0))
        .fill(accent())
        .rounding(egui::Rounding::same(8))
        .min_size(egui::vec2(76.0, 32.0))
}

/// 次操作按钮（半透明底）
pub(crate) fn ghost_btn(text: &str) -> egui::Button<'_> {
    let a = pal().inactive;
    egui::Button::new(egui::RichText::new(text).size(14.0))
        .fill(egui::Color32::from_rgba_unmultiplied(a[0], a[1], a[2], a[3].max(24)))
        .rounding(egui::Rounding::same(8))
        .min_size(egui::vec2(64.0, 30.0))
}

/// 无边框标题按钮（整行点按的手感）
pub(crate) fn title_btn(text: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).size(16.0).strong().color(accent_text_hint()))
        .fill(egui::Color32::TRANSPARENT)
        .stroke(egui::Stroke::NONE)
        .min_size(egui::vec2(0.0, 26.0))
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 外观模式：白天 / 夜间 / 跟随系统（系统主题变化会被 winit 通知）
        let sys_dark = ctx.system_theme().map(|t| t == egui::Theme::Dark).unwrap_or(true);
        let want = crate::theme::resolves_dark(&self.settings.appearance, sys_dark);
        if self.applied_dark != Some(want) {
            apply_appearance(ctx, want, self.hwnd);
            self.applied_dark = Some(want);
        }
        let prev = (
            ACC_R.load(std::sync::atomic::Ordering::Relaxed),
            ACC_G.load(std::sync::atomic::Ordering::Relaxed),
            ACC_B.load(std::sync::atomic::Ordering::Relaxed),
        );
        set_module_accent(self.view);
        let now = (
            ACC_R.load(std::sync::atomic::Ordering::Relaxed),
            ACC_G.load(std::sync::atomic::Ordering::Relaxed),
            ACC_B.load(std::sync::atomic::Ordering::Relaxed),
        );
        if prev != now {
            // 强调色变了，让选中描边/进度条等 visuals 同步
            ctx.request_repaint();
        }
        self.poll(ctx);
        self.draw(ctx);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        let c = pal().clear;
        egui::Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]).to_normalized_gamma_f32()
    }
}

impl App {
    fn poll(&mut self, ctx: &egui::Context) {
        self.poll_covers(ctx);
        let mut repaint = false;
        while let Ok(ev) = self.rx.try_recv() {
            repaint = true;
            match ev {
                UiEvent::ExploreReady { key, books, ms } => {
                    if key == self.explore_key {
                        self.explore_books = books;
                        self.explore_ms = ms;
                        self.toast = format!("发现页 {} 本 / {}ms", self.explore_books.len(), ms);
                    }
                }
                UiEvent::SearchHit(hit) => {
                    let line = match &hit.error {
                        Some(e) => format!("× {} ({}ms) {}", hit.source_name, hit.elapsed_ms, e),
                        None => format!(
                            "· {} {} — {} [{} {}ms]",
                            hit.book.name,
                            hit.book.author,
                            hit.book.kind,
                            hit.source_name,
                            hit.elapsed_ms
                        ),
                    };
                    self.search_log.push(line);
                    if hit.error.is_none() {
                        self.hits.push(hit);
                    }
                }
                UiEvent::SearchDone {
                    dispatched,
                    finished,
                    ms,
                    early,
                } => {
                    self.search_ms = ms;
                    self.toast = format!(
                        "搜索完成：派发 {dispatched} 源，完成 {finished}，命中 {} 本，{ms}ms{}",
                        self.hits.len(),
                        if early { "（提前收敛）" } else { "" }
                    );
                }
                UiEvent::BookInfoReady(info) => {
                    self.toast = format!("{} — {}", info.name, info.author);
                    // 拉目录
                    let url = info.toc_url.clone();
                    let book_url = info.book_url.clone();
                    let idx = self.source_index_for(&book_url);
                    if let Some(client) = idx.and_then(|i| self.client(i)) {
                        let tx = self.tx.clone();
                        self.spawn(move |tx| {
                            let t0 = std::time::Instant::now();
                            match client.toc(&book_url, &url) {
                                Ok(chs) => {
                                    let _ = tx.send(UiEvent::TocReady {
                                        book_url,
                                        chapters: chs,
                                        ms: t0.elapsed().as_millis(),
                                    });
                                }
                                Err(e) => {
                                    let _ = tx.send(UiEvent::Failed(format!("目录抓取失败: {e}")));
                                }
                            }
                        });
                    }
                    self.reader_book = Some(info);
                }
                UiEvent::TocReady {
                    book_url,
                    chapters,
                    ms,
                } => {
                    self.reader_chapters = chapters;
                    self.reader_ms = ms;
                    self.toast = format!("目录 {} 章 / {}ms", self.reader_chapters.len(), ms);
                    let _ = self
                        .store
                        .put_json(TOC_CACHE, &self.reader_toc_key(), &self.reader_chapters);
                    ctx.request_repaint();
                }
                UiEvent::ContentReady { url, content, ms } => {
                    let (cleaned, hits) = crate::replace::apply_rules(&self.rules, &content.body);
                    let _ = self.store.put_raw(CONTENT_CACHE, &url, &content.body);
                    self.reader_content = cleaned;
                    self.reader_ms = ms;
                    self.toast = format!("正文 {} 字（净化 {} 处）/ {}ms",
                        self.reader_content.chars().count(), hits, ms);
                    let _ = ms;
                    self.save_progress();
                }
                UiEvent::RssArticlesReady { articles, ms } => {
                    self.rss_articles = articles;
                    self.rss_ms = ms;
                    self.toast = format!("订阅文章 {} 条 / {}ms", self.rss_articles.len(), ms);
                }
                UiEvent::RssContentReady { title, body, ms, cleaned } => {
                    let _ = title;
                    self.rss_content = body;
                    self.rss_ms = ms;
                    self.toast = if cleaned > 0 {
                        format!("文章 {} 字（净化 {} 处）/ {}ms",
                            self.rss_content.chars().count(), cleaned, ms)
                    } else {
                        format!("文章 {} 字 / {}ms", self.rss_content.chars().count(), ms)
                    };
                }
                UiEvent::RssImportText(text) => {
                    self.rss_import_text(&text);
                }
                UiEvent::BookSourceText(text) => {
                    self.import_book_source_text(&text);
                }
                UiEvent::RulesText(text) => {
                    self.rules_import_text(&text);
                }
                UiEvent::CacheProgress { done, total, title } => {
                    self.cache_task = Some((done, total, title));
                }
                UiEvent::CachePut { url, body } => {
                    let _ = self.store.put_raw(CONTENT_CACHE, &url, &body);
                }
                UiEvent::CacheDone { count, total } => {
                    self.cache_task = None;
                    self.toast = format!("缓存完成 {}/{} 章", count, total);
                }
                UiEvent::DavTested(Ok(n)) => {
                    self.dav_status = format!("连接正常，根目录 {n} 项");
                    self.toast = self.dav_status.clone();
                }
                UiEvent::DavTested(Err(e)) => {
                    self.dav_status = format!("连接失败：{e}");
                    self.toast = self.dav_status.clone();
                }
                UiEvent::DavUploaded(Ok(name)) => {
                    self.dav_status = format!("已上传 {name}");
                    self.toast = self.dav_status.clone();
                }
                UiEvent::DavUploaded(Err(e)) => {
                    self.dav_status = format!("上传失败：{e}");
                    self.toast = self.dav_status.clone();
                }
                UiEvent::DavListed(Ok(list)) => {
                    let mut files: Vec<_> = list.into_iter().filter(|e| !e.is_dir).collect();
                    files.sort_by(|a, b| b.name.cmp(&a.name));
                    self.dav_status = format!("云端 {} 份备份", files.len());
                    self.dav_backups = files;
                }
                UiEvent::DavListed(Err(e)) => {
                    self.dav_status = format!("列目录失败：{e}");
                }
                UiEvent::DavFetched(Ok(text)) => {
                    match serde_json::from_str::<crate::webdav::Backup>(&text) {
                        Ok(b) => {
                            let st = crate::webdav::apply_backup(&self.store, &b);
                            self.reload_rules();
                            self.reload_rss();
                            self.reload_shelf_inplace();
                            self.reload_progress();
                            self.dav_status = format!(
                                "恢复完成：书源 {} · 订阅 {} · 规则 {} · 书架 {} · 进度 {}",
                                st.sources, st.rss, st.rules, st.shelf, st.progress
                            );
                            self.toast = self.dav_status.clone();
                        }
                        Err(e) => {
                            self.dav_status = format!("备份解析失败：{e}");
                            self.toast = self.dav_status.clone();
                        }
                    }
                }
                UiEvent::DavFetched(Err(e)) => {
                    self.dav_status = format!("下载失败：{e}");
                    self.toast = self.dav_status.clone();
                }
                UiEvent::Failed(e) => {
                    self.toast = e.clone();
                    self.reader_error = e;
                }
            }
        }
        if repaint {
            ctx.request_repaint();
        }
    }

    fn draw(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("nav")
            .default_width(206.0)
            .frame(
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 20))
                    .fill(nav_color()),
            )
            .show(ctx, |ui| {
                ui.set_min_width(174.0);
                ui.add_space(10.0);
                let ink0 = ui.visuals().text_color();
                ui.label(egui::RichText::new("阅读 legado").size(24.0).strong().color(ink0));
                ui.label(egui::RichText::new("Rust 引擎 · 桌面阅读").size(12.5).weak());
                ui.add_space(18.0);
                let items: [(View, &str); 9] = [
                    (View::Home, "首页"),
                    (View::Shelf, "书架"),
                    (View::Explore, "发现"),
                    (View::Search, "搜索"),
                    (View::Sources, "书源"),
                    (View::Rss, "订阅"),
                    (View::Rules, "规则"),
                    (View::Reader, "阅读"),
                    (View::Settings, "设置"),
                ];
                let ink = ui.visuals().text_color();
                egui::ScrollArea::vertical()
                    .id_salt("navitems")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                for (v, label) in items {
                    let sel = self.view == v;
                    let mc = module_color(v);
                    let (rect, resp) =
                        ui.allocate_exact_size(egui::vec2(170.0, 40.0), egui::Sense::click());
                    let p = ui.painter();
                    if sel {
                        // 选中：外圈光晕 + 实色胶囊 + 左侧亮条（音游选档的感觉）
                        let halo = if pal().dark {
                            (0.18, 0.42)
                        } else {
                            (0.10, 0.26)
                        };
                        p.rect_filled(
                            rect.expand(if pal().dark { 6.5 } else { 5.0 }),
                            egui::Rounding::same(18),
                            mc.gamma_multiply(halo.0),
                        );
                        p.rect_filled(
                            rect.expand(3.0),
                            egui::Rounding::same(15),
                            mc.gamma_multiply(halo.1),
                        );
                        p.rect_filled(rect, egui::Rounding::same(12), mc);
                        p.rect_filled(
                            egui::Rect::from_min_size(
                                rect.min + egui::vec2(6.0, 12.0),
                                egui::vec2(4.0, rect.height() - 24.0),
                            ),
                            egui::Rounding::same(2),
                            egui::Color32::from_white_alpha(225),
                        );
                        let (r, g, b) = module_rgb(v);
                        let lum = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
                        let fg = if lum > 165.0 {
                            egui::Color32::from_rgb(18, 20, 26)
                        } else {
                            egui::Color32::WHITE
                        };
                        p.text(
                            rect.center() + egui::vec2(6.0, 1.0),
                            egui::Align2::CENTER_CENTER,
                            label,
                            egui::FontId::new(17.5, egui::FontFamily::Proportional),
                            fg,
                        );
                    } else {
                        if resp.hovered() {
                            p.rect_filled(
                                rect,
                                egui::Rounding::same(12),
                                mc.gamma_multiply(0.15),
                            );
                        }
                        p.circle_filled(
                            rect.min + egui::vec2(18.0, rect.height() / 2.0),
                            if resp.hovered() { 4.4 } else { 3.6 },
                            mc.gamma_multiply(if resp.hovered() { 1.0 } else { 0.8 }),
                        );
                        p.text(
                            egui::pos2(rect.min.x + 34.0, rect.center().y + 1.0),
                            egui::Align2::LEFT_CENTER,
                            label,
                            egui::FontId::new(17.0, egui::FontFamily::Proportional),
                            if resp.hovered() { ink } else { ink.gamma_multiply(0.82) },
                        );
                    }
                    if resp.clicked() {
                        if v == View::Shelf {
                            self.shelf = self
                                .store
                                .entries(SHELF)
                                .unwrap_or_default()
                                .into_iter()
                                .filter_map(|(k, v)| {
                                    serde_json::from_str::<BookInfo>(&v).ok().map(|b| (k, b))
                                })
                                .collect();
                            self.shelf.sort_by(|a, b| a.0.cmp(&b.0));
                        }
                        self.view = v;
                        set_module_accent(v);
                    }
                    ui.add_space(5.0);
                }
                    });
                ui.add_space(10.0);
                egui::Frame::group(ui.style())
                    .fill(card_color())
                    .stroke(egui::Stroke::NONE)
                    .rounding(egui::Rounding::same(10))
                    .inner_margin(egui::Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "书源 {} · 书架 {} · 规则 {}",
                                self.sources.len(),
                                self.shelf.len(),
                                self.rules.len()
                            ))
                            .size(13.0)
                            .weak(),
                        );
                    });
                ui.add_space(8.0);
                if !self.toast.is_empty() {
                    egui::Frame::group(ui.style())
                        .fill(card_color())
                        .stroke(egui::Stroke::NONE)
                        .rounding(egui::Rounding::same(10))
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.set_max_width(162.0);
                            ui.label(egui::RichText::new(&self.toast).size(13.0).weak());
                        });
                }
            });

        egui::CentralPanel::default().show(ctx, |ui| match self.view {
            View::Home => self.draw_home(ui),
            View::Shelf => self.draw_shelf(ui),
            View::Explore => self.draw_explore(ui),
            View::Search => self.draw_search(ui),
            View::Sources => self.draw_sources(ui),
            View::Rss => self.draw_rss(ui),
            View::Rules => self.draw_rules(ui),
            View::Reader => self.draw_reader(ui),
            View::Settings => self.draw_settings(ui),
        });
    }

    fn draw_shelf(&mut self, ui: &mut egui::Ui) {
        titled(ui, "书架");
        self.reload_progress();
        let mut groups: Vec<String> = vec!["全部".to_string()];
        for (_, b) in &self.shelf {
            if !b.group.is_empty() && !groups.contains(&b.group) {
                groups.push(b.group.clone());
            }
        }
        for gd in ["追更中", "养肥区", "已读完"] {
            if !groups.iter().any(|x| x == gd) {
                groups.push(gd.to_string());
            }
        }
        ui.horizontal(|ui| {
            for g in &groups {
                if chip(ui, g, &self.shelf_group == g) {
                    self.shelf_group = g.clone();
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(ghost_btn(if self.settings.shelf_grid { "列表" } else { "封面墙" }))
                    .clicked()
                {
                    self.settings.shelf_grid = !self.settings.shelf_grid;
                    self.save_settings();
                }
                ui.label(egui::RichText::new(format!("{} 本", self.shelf.len())).size(12.5).weak());
            });
        });
        ui.add_space(8.0);
        let list: Vec<(String, BookInfo)> = self
            .shelf
            .iter()
            .filter(|(_, b)| self.shelf_group == "全部" || b.group == self.shelf_group)
            .cloned()
            .collect();
        if list.is_empty() {
            ui.label(
                egui::RichText::new("书架为空（或该分组没有书）。去「发现」或「搜索」找书后点「加入书架」。")
                    .weak(),
            );
            return;
        }
        if self.settings.shelf_grid {
            egui::ScrollArea::vertical().show(ui, |ui| {
                for chunk in list.chunks(4) {
                    ui.horizontal(|ui| {
                        for (url, b) in chunk {
                            let url = url.clone();
                            let b = b.clone();
                            card(ui, |ui| {
                                ui.set_max_width(200.0);
                                ui.vertical_centered(|ui| {
                                    if let Some(t) = self.cover(ui.ctx(), &b.cover_url) {
                                        ui.add(
                                            egui::Image::from_texture(&t)
                                                .max_size(egui::vec2(96.0, 132.0))
                                                .rounding(egui::Rounding::same(6)),
                                        );
                                    } else {
                                        ui.add(
                                            egui::Button::new(
                                                egui::RichText::new(
                                                    b.name.chars().next().unwrap_or('书').to_string(),
                                                )
                                                .size(30.0)
                                                .weak(),
                                            )
                                            .fill(egui::Color32::from_rgba_unmultiplied(
                                                if pal().dark { 255 } else { 0 },
                                                if pal().dark { 255 } else { 0 },
                                                if pal().dark { 255 } else { 0 },
                                                18,
                                            ))
                                            .stroke(egui::Stroke::NONE)
                                            .rounding(egui::Rounding::same(6))
                                            .min_size(egui::vec2(96.0, 132.0)),
                                        );
                                    }
                                    ui.add_space(4.0);
                                    if ui.add(title_btn(&b.name)).clicked() {
                                        self.open_book(&url, &b);
                                    }
                                    if let Some((i, t)) = self.progress_map.get(&url).copied() {
                                        if t > 0 {
                                            let f = (i as f32 / t as f32).min(1.0);
                                            ui.add(
                                                egui::ProgressBar::new(f)
                                                    .text(format!("{}%", (f * 100.0) as i32))
                                                    .desired_width(120.0),
                                            );
                                        }
                                    } else {
                                        ui.label(egui::RichText::new("未开始").size(12.0).weak());
                                    }
                                });
                            });
                            ui.add_space(4.0);
                        }
                    });
                    ui.add_space(4.0);
                }
            });
        } else {
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (url, b) in list {
                    let sub = {
                        let mut t = if b.author.is_empty() {
                            String::new()
                        } else {
                            format!("{} · ", b.author)
                        };
                        if let Some((i, total)) = self.progress_map.get(&url).copied() {
                            t.push_str(&format!("第 {}/{} 章", i + 1, total));
                        } else if !b.last_chapter.is_empty() {
                            t.push_str(&format!(
                                "最新 {}",
                                b.last_chapter.lines().next().unwrap_or_default()
                            ));
                        }
                        t
                    };
                    card(ui, |ui| {
                        ui.horizontal(|ui| {
                            if let Some(t) = self.cover(ui.ctx(), &b.cover_url) {
                                ui.add(
                                    egui::Image::from_texture(&t)
                                        .max_size(egui::vec2(44.0, 60.0))
                                        .rounding(egui::Rounding::same(5)),
                                );
                            }
                            ui.vertical(|ui| {
                                if ui.add(title_btn(&b.name)).clicked() {
                                    self.open_book(&url.clone(), &b);
                                }
                                ui.label(egui::RichText::new(sub).size(12.5).weak());
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.add(ghost_btn("移除")).clicked() {
                                    let _ = self.store.remove(SHELF, &url);
                                    self.shelf.retain(|(k, _)| k != &url);
                                }
                                let cur_group = if b.group.is_empty() {
                                    "未分组".to_string()
                                } else {
                                    b.group.clone()
                                };
                                let mut picked = cur_group.clone();
                                egui::ComboBox::from_id_salt(("grp", url.clone()))
                                    .selected_text(cur_group.clone())
                                    .show_ui(ui, |ui| {
                                        for g in ["未分组", "追更中", "养肥区", "已读完"] {
                                            ui.selectable_value(&mut picked, g.to_string(), g);
                                        }
                                    });
                                if picked != cur_group {
                                    let mut nb = b.clone();
                                    nb.group = if picked == "未分组" {
                                        String::new()
                                    } else {
                                        picked.clone()
                                    };
                                    let _ = self.store.put_json(SHELF, &url, &nb);
                                    if let Some(slot) = self.shelf.iter_mut().find(|(k, _)| k == &url) {
                                        slot.1 = nb;
                                    }
                                }
                                if ui.add(action_btn("阅读")).clicked() {
                                    self.open_book(&url.clone(), &b);
                                }
                            });
                        });
                    });
                    ui.add_space(2.0);
                }
            });
        }
    }
    fn draw_explore(&mut self, ui: &mut egui::Ui) {
        titled(ui, "发现");
        ui.horizontal(|ui| {
            let names: Vec<String> = self
                .sources
                .iter()
                .map(|s| s.book_source_name.clone())
                .collect();
            egui::ComboBox::from_label("书源")
                .selected_text(
                    names
                        .get(self.explore_source)
                        .cloned()
                        .unwrap_or_else(|| "—".into()),
                )
                .show_ui(ui, |ui| {
                    for (i, n) in names.iter().enumerate() {
                        ui.selectable_value(&mut self.explore_source, i, n);
                    }
                });
            let cats = self
                .sources
                .get(self.explore_source)
                .map(|s| s.explore_entries())
                .unwrap_or_default();
            let labels: Vec<String> = cats.iter().map(|(t, _)| t.clone()).collect();
            egui::ComboBox::from_label("分类")
                .selected_text(
                    labels
                        .get(self.explore_cat)
                        .cloned()
                        .unwrap_or_else(|| "—".into()),
                )
                .show_ui(ui, |ui| {
                    for (i, n) in labels.iter().enumerate() {
                        ui.selectable_value(&mut self.explore_cat, i, n);
                    }
                });
            ui.add(
                egui::DragValue::new(&mut self.explore_page)
                    .prefix("第 ")
                    .suffix(" 页")
                    .range(1..=200),
            );
            if ui.add(action_btn("抓取")).clicked() {
                self.do_explore();
            }
            if self.explore_ms != 0 {
                ui.label(egui::RichText::new(format!("{}ms", self.explore_ms)).weak());
            }
        });
        ui.add_space(4.0);
        if self.explore_books.is_empty() {
            ui.label(
                egui::RichText::new("选好书源和分类后点「抓取」。").weak(),
            );
            return;
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            let books = self.explore_books.clone();
            for (i, b) in books.iter().enumerate() {
                let sub = {
                    let kind = if b.kind.is_empty() {
                        String::new()
                    } else {
                        format!("{} · ", b.kind)
                    };
                    if b.author.is_empty() {
                        format!("{}第 {} 本", kind, i + 1)
                    } else {
                        format!("{}{}", kind, b.author)
                    }
                };
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        if let Some(t) = self.cover(ui.ctx(), &b.cover_url) {
                            ui.add(
                                egui::Image::from_texture(&t)
                                    .max_size(egui::vec2(42.0, 56.0))
                                    .rounding(egui::Rounding::same(4)),
                            );
                        }
                        ui.vertical(|ui| {
                            if ui.add(title_btn(&b.name)).clicked() {
                                self.fetch_book_info(b.book_url.clone());
                            }
                            ui.label(egui::RichText::new(sub).size(12.5).weak());
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(ghost_btn("加入书架")).clicked() {
                                let key = b.book_url.clone();
                                let _ = self.store.put_json(SHELF, &key, b);
                                self.shelf.push((key, b.clone()));
                                self.toast = format!("已加入书架：{}", b.name);
                            }
                            if ui.add(action_btn("打开")).clicked() {
                                self.fetch_book_info(b.book_url.clone());
                            }
                        });
                    });
                });
                ui.add_space(2.0);
            }
        });
    }

    fn draw_search(&mut self, ui: &mut egui::Ui) {
        titled(ui, "全源搜索");
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("书名 / 作者关键词")
                    .desired_width(320.0),
            );
            let go = ui.add(action_btn("搜索")).clicked()
                || (resp.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter)));
            if go && !self.query.trim().is_empty() {
                self.do_search();
            }
            if ui.add(ghost_btn("停止")).clicked() {
                self.stop_flag.store(true, Ordering::Relaxed);
                self.toast = "已请求停止（正在跑的源跑完为止）".to_string();
            }
            if self.search_ms != 0 {
                ui.label(format!("{}ms，命中 {}", self.search_ms, self.hits.len()));
            }
        });
        ui.add_space(4.0);
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.collapsing("过程日志", |ui| {
                for line in &self.search_log {
                    ui.small(line);
                }
            });
            ui.add_space(6.0);
            let hits = self.hits.clone();
            for h in &hits {
                let sub = format!(
                    "{} · {}  [{}]",
                    h.book.author,
                    h.book.kind,
                    h.source_name
                );
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        if let Some(t) = self.cover(ui.ctx(), &h.book.cover_url) {
                            ui.add(
                                egui::Image::from_texture(&t)
                                    .max_size(egui::vec2(42.0, 56.0))
                                    .rounding(egui::Rounding::same(4)),
                            );
                        }
                        ui.vertical(|ui| {
                            if ui.add(title_btn(&h.book.name)).clicked() {
                                self.fetch_book_info(h.book.book_url.clone());
                            }
                            ui.label(egui::RichText::new(sub).size(12.5).weak());
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(ghost_btn("+书架")).clicked() {
                                let key = h.book.book_url.clone();
                                let _ = self.store.put_json(SHELF, &key, &h.book);
                                self.shelf.push((key, h.book.clone()));
                                self.toast = format!("已加入书架：{}", h.book.name);
                            }
                            if ui.add(action_btn("打开")).clicked() {
                                self.fetch_book_info(h.book.book_url.clone());
                            }
                        });
                    });
                });
                ui.add_space(2.0);
            }
            if self.hits.is_empty() {
                ui.label(egui::RichText::new("暂无结果。").weak());
            }
        });
    }

    fn draw_sources(&mut self, ui: &mut egui::Ui) {
        titled(ui, "书源管理");
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.import_path)
                    .hint_text("书源 JSON 路径或 https:// 链接，多个用 ; 分隔")
                    .desired_width(420.0),
            );
            if ui.add(ghost_btn("选择文件…")).clicked() {
                if let Some(p) = pick_file_json() {
                    self.import_path = p.to_string_lossy().to_string();
                    self.do_import();
                }
            }
            if ui.add(action_btn("导入")).clicked() {
                self.do_import();
            }
            if ui.add(ghost_btn("全部启用")).clicked() {
                self.sources_batch(true);
            }
            if ui.add(ghost_btn("全部停用")).clicked() {
                self.sources_batch(false);
            }
        });
        ui.add_space(4.0);
        let on_cnt = self.sources.iter().filter(|x| x.enabled).count();
        let c_cnt = self
            .sources
            .iter()
            .filter(|x| !x.search_url.trim().is_empty())
            .count();
        ui.label(
            egui::RichText::new(format!(
                "{} 个源 · {} 启用 · {} 可搜索",
                self.sources.len(),
                on_cnt,
                c_cnt
            ))
            .size(12.5)
            .weak(),
        );
        ui.add_space(6.0);
        egui::ScrollArea::vertical().show(ui, |ui| {
            let list = self.sources.clone();
            for (i, s) in list.iter().enumerate() {
                let mut on = s.enabled;
                let label = if s.enabled { "启用" } else { "停用" };
                let meta = {
                    let mut t = s.book_source_url.clone();
                    if !s.search_url.trim().is_empty() {
                        t.push_str(" · 可搜索");
                    }
                    let cats = s.explore_entries().len();
                    if cats > 0 {
                        t.push_str(&format!(" · {} 分类", cats));
                    }
                    if let Some(g) = s.book_source_group.as_deref() {
                        if !g.trim().is_empty() {
                            t.push_str(&format!(" · {}", g));
                        }
                    }
                    t
                };
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("●")
                                .size(13.0)
                                .color(if s.enabled {
                                    egui::Color32::from_rgb(96, 200, 130)
                                } else {
                                    egui::Color32::from_rgb(120, 124, 134)
                                }),
                        );
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(&s.book_source_name).size(15.5).strong());
                            ui.label(egui::RichText::new(meta).size(12.5).weak());
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(ghost_btn("删除")).clicked() {
                                let _ = self.store.remove(SOURCES, &s.book_source_url);
                                self.sources.remove(i);
                                self.clients.remove(&s.book_source_url);
                                self.toast = format!("已删除 {}", s.book_source_name);
                            }
                            if ui.checkbox(&mut on, label).changed() {
                                self.source_toggle(i, on);
                            }
                        });
                    });
                });
                ui.add_space(2.0);
            }
        });
    }

    fn source_toggle(&mut self, idx: usize, on: bool) {
        if let Some(s) = self.sources.get(idx).cloned() {
            let mut ns = (*s).clone();
            ns.enabled = on;
            let key = ns.book_source_url.clone();
            if let Ok(json) = serde_json::to_string(&ns) {
                let _ = self.store.put_raw(SOURCES, &key, &json);
            }
            self.sources[idx] = std::sync::Arc::new(ns);
            self.clients.remove(&key);
        }
    }

    fn sources_batch(&mut self, on: bool) {
        let mut pairs = Vec::new();
        for s in &self.sources {
            let mut ns = (**s).clone();
            ns.enabled = on;
            pairs.push((
                ns.book_source_url.clone(),
                serde_json::to_string(&ns).unwrap_or_default(),
            ));
        }
        let _ = self.store.put_many(SOURCES, &pairs);
        for s in self.sources.iter_mut() {
            let mut ns = (**s).clone();
            ns.enabled = on;
            *s = std::sync::Arc::new(ns);
        }
        self.clients.clear();
        self.toast = if on {
            "书源已全部启用".to_string()
        } else {
            "书源已全部停用".to_string()
        };
    }
    fn draw_reader(&mut self, ui: &mut egui::Ui) {
        let Some(book) = self.reader_book.clone() else {
            titled(ui, "阅读");
            ui.label(egui::RichText::new("从书架或搜索结果里选一本书开始阅读。").weak());
            return;
        };
        if self.reader_chapters.is_empty() {
            if let Some(cached) = self
                .store
                .get_json::<Vec<Chapter>>(TOC_CACHE, &self.reader_toc_key())
                .ok()
                .flatten()
            {
                self.reader_chapters = cached;
            }
        }
        let th = self.settings.active_theme();
        let mode_page = self.settings.mode == "翻页";
        ui.horizontal(|ui| {
            if ui.add(ghost_btn("← 书架")).clicked() {
                self.view = View::Shelf;
            }
            ui.label(egui::RichText::new(&book.name).size(17.0).strong());
            if !book.author.is_empty() {
                ui.label(egui::RichText::new(format!("· {}", book.author)).size(13.0).weak());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(ghost_btn(if mode_page { "翻页" } else { "滚动" }))
                    .clicked()
                {
                    self.settings.mode = if mode_page {
                        "滚动".to_string()
                    } else {
                        "翻页".to_string()
                    };
                    self.reader_page = 0;
                    self.save_settings();
                }
                if ui.add(ghost_btn(&format!("主题·{}", th.name))).clicked() {
                    let names: Vec<&str> = crate::theme::THEMES.iter().map(|t| t.name).collect();
                    let cur = names
                        .iter()
                        .position(|n| *n == self.settings.theme)
                        .unwrap_or(0);
                    self.settings.theme = names[(cur + 1) % names.len()].to_string();
                    self.save_settings();
                }
                if ui.add(ghost_btn("排版")).clicked() {
                    self.settings_open = !self.settings_open;
                }
                if ui
                    .add(action_btn("下一章 ›"))
                    .clicked()
                    && self.reader_index + 1 < self.reader_chapters.len()
                {
                    self.reader_index += 1;
                    self.reader_page = 0;
                    self.fetch_content();
                }
                if ui.add(ghost_btn("‹ 上一章")).clicked() && self.reader_index > 0 {
                    self.reader_index -= 1;
                    self.reader_page = 0;
                    self.fetch_content();
                }
            });
        });
        if self.settings_open {
            let changed = egui::Window::new("排版微调")
                .collapsible(false)
                .resizable(false)
                .show(ui.ctx(), |ui| {
                    let c = self.draw_typography_panel(ui);
                    ui.separator();
                    if ui.add(ghost_btn("关闭")).clicked() {
                        self.settings_open = false;
                    }
                    c
                })
                .and_then(|r| r.inner)
                .unwrap_or(false);
            if changed {
                self.save_settings();
            }
        }
        ui.horizontal(|ui| {
            let cur = self
                .reader_chapters
                .get(self.reader_index)
                .map(|c| c.title.clone())
                .unwrap_or_else(|| "—".to_string());
            let (crect, _) = ui.allocate_at_least(egui::vec2(260.0, 30.0), egui::Sense::hover());
            let mc = accent();
            ui.painter_at(crect.expand(4.0)).rect_stroke(
                crect,
                egui::Rounding::same(10),
                egui::Stroke::new(1.4, mc.gamma_multiply(0.75)),
                egui::StrokeKind::Outside,
            );
            ui.painter_at(crect.expand(4.0)).text(
                crect.min + egui::vec2(12.0, crect.height() / 2.0 + 1.0),
                egui::Align2::LEFT_CENTER,
                format!("第 {} 章 · {}", self.reader_index + 1, cur),
                egui::FontId::new(14.5, egui::FontFamily::Proportional),
                mc.gamma_multiply(0.95),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some((done, total, title)) = self.cache_task.clone() {
                    if ui.add(ghost_btn("停止")).clicked() {
                        self.stop_flag.store(true, Ordering::Relaxed);
                    }
                    ui.add(
                        egui::ProgressBar::new(if total > 0 {
                            done as f32 / total as f32
                        } else {
                            0.0
                        })
                        .text(format!("缓存 {}/{} · {}", done, total, title)),
                    );
                } else if ui
                    .add(ghost_btn(&format!("缓存 {} 章", self.settings.cache_ahead)))
                    .clicked()
                {
                    self.cache_ahead();
                }
            });
        });
        if !self.reader_error.is_empty() {
            ui.colored_label(
                if pal().dark {
                    egui::Color32::from_rgb(235, 120, 120)
                } else {
                    egui::Color32::from_rgb(190, 60, 60)
                },
                &self.reader_error,
            );
        }
        ui.add_space(2.0);
        let bg = egui::Color32::from_rgb(th.bg[0], th.bg[1], th.bg[2]);
        let fg = egui::Color32::from_rgb(th.text[0], th.text[1], th.text[2]);
        let dimc = egui::Color32::from_rgb(th.dim[0], th.dim[1], th.dim[2]);
        let size = self.settings.font;
        let ls = self.settings.line_spacing;
        let ps = self.settings.para_spacing;
        let mg = self.settings.margin;
        let area_h = (ui.available_height() - 96.0).max(320.0);
        let use_font = self.settings.use_custom_font && self.settings.font_path.is_some();
        let fam = if use_font {
            egui::FontFamily::Name("用户字体".into())
        } else {
            egui::FontFamily::Proportional
        };
        egui::Frame::new()
            .fill(bg)
            .rounding(egui::Rounding::same(12))
            .inner_margin(egui::Margin::symmetric(4, 4))
            .show(ui, |ui| {
                // 背景图：先铺底再写字（Painter::image 需要 TextureId + rect + uv + tint）
                let bg_rect = ui.max_rect();
                let bg_path = self.settings.bg_image.clone();
                if let Some(p) = bg_path.as_deref() {
                    let key = format!("bg:{p}");
                    let tex_opt = self.covers.get(&key).cloned();
                    if let Some(tex) = tex_opt {
                        let a = (self.settings.bg_alpha * 255.0).clamp(0.0, 255.0) as u8;
                        ui.painter().image(
                            tex.id(),
                            bg_rect,
                            egui::Rect::from_min_max(
                                egui::pos2(0.0, 0.0),
                                egui::pos2(1.0, 1.0),
                            ),
                            egui::Color32::from_white_alpha(a),
                        );
                    } else {
                        self.load_bg_texture(p);
                    }
                }
                egui::ScrollArea::vertical()
                    .id_salt("content")
                    .auto_shrink([false, false])
                    .max_height(area_h)
                    .show(ui, |ui| {
                        ui.add_space(mg * 0.6);
                        let avail = ui.available_width();
                        let col = self
                            .settings
                            .column_width
                            .min((avail - mg * 2.0).max(320.0))
                            .max(320.0);
                        let pad = mg + ((avail - mg * 2.0 - col) / 2.0).max(0.0);
                        let text = self.reader_content.clone();
                        ui.horizontal(|ui| {
                            ui.add_space(pad);
                            ui.vertical(|ui| {
                                ui.set_max_width(col);
                                if text.is_empty() {
                                    ui.label(
                                        egui::RichText::new("正在加载正文…（若一直为空，从上方目录点一章）")
                                            .color(dimc),
                                    );
                                } else if mode_page {
                                    let cap = self.settings.page_capacity(avail, area_h - mg);
                                    let mut pages: Vec<String> = Vec::new();
                                    let mut cur = String::new();
                                    for para in text.split('\n') {
                                        let para = para.trim();
                                        if para.is_empty() {
                                            continue;
                                        }
                                        if cur.chars().count() + para.chars().count() + 1 > cap
                                            && !cur.is_empty()
                                        {
                                            pages.push(std::mem::take(&mut cur));
                                        }
                                        if !cur.is_empty() {
                                            cur.push('\n');
                                        }
                                        cur.push_str(para);
                                    }
                                    if !cur.is_empty() {
                                        pages.push(cur);
                                    }
                                    if pages.is_empty() {
                                        pages.push(String::new());
                                    }
                                    if self.reader_page >= pages.len() {
                                        self.reader_page = pages.len() - 1;
                                    }
                                    self.reader_pages = pages.len();
                                    ui.label(
                                        egui::RichText::new(&pages[self.reader_page])
                                            .size(size)
                                            .line_height(Some(size * ls))
                                            .color(fg)
                                            .font(egui::FontId::new(size, fam.clone())),
                                    );
                                } else {
                                    for para in text.split('\n') {
                                        let para = para.trim();
                                        if para.is_empty() {
                                            continue;
                                        }
                                        ui.label(
                                            egui::RichText::new(para)
                                                .size(size)
                                                .line_height(Some(size * ls))
                                                .color(fg)
                                                .font(egui::FontId::new(size, fam.clone())),
                                        );
                                        ui.add_space(ps);
                                    }
                                }
                            });
                        });
                        ui.add_space(mg * 0.6);
                    });
            });
        let ci = self.reader_index;
        let ct = self.reader_chapters.len().max(1);
        let page_frac = if mode_page && self.reader_pages > 0 {
            self.reader_page as f32 / self.reader_pages as f32
        } else {
            0.0
        };
        let overall = ((ci as f32 + page_frac) / ct as f32).clamp(0.0, 1.0);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if mode_page {
                if ui.add(ghost_btn("‹ 上一页")).clicked() && self.reader_page > 0 {
                    self.reader_page -= 1;
                }
                ui.label(
                    egui::RichText::new(format!(
                        "{}/{} 页",
                        self.reader_page + 1,
                        self.reader_pages.max(1)
                    ))
                    .size(12.5)
                    .weak(),
                );
                if ui
                    .add(ghost_btn("下一页 ›"))
                    .clicked()
                    && self.reader_page + 1 < self.reader_pages
                {
                    self.reader_page += 1;
                }
                if ui
                    .add(ghost_btn("下一章 ›"))
                    .clicked()
                    && self.reader_page + 1 >= self.reader_pages
                    && self.reader_index + 1 < self.reader_chapters.len()
                {
                    self.reader_index += 1;
                    self.reader_page = 0;
                    self.fetch_content();
                }
            }
            ui.add_space(12.0);
            ui.add(
                egui::ProgressBar::new(overall)
                    .text(format!("{}%", (overall * 100.0) as i32))
                    .desired_width(360.0),
            );
            ui.label(egui::RichText::new(format!("{}/{} 章", ci + 1, ct)).size(12.5).weak());
            if self.reader_index + 1 >= self.reader_chapters.len() {
                ui.label(egui::RichText::new("已是最新章，去追更～").size(12.5).weak());
            }
        });
    }
    fn do_explore(&mut self) {
        let Some(client) = self.client(self.explore_source) else {
            self.toast = "书源不存在".to_string();
            return;
        };
        let cats = client.source.explore_entries();
        let Some((title, url)) = cats.get(self.explore_cat).cloned() else {
            self.toast = "分类不存在".to_string();
            return;
        };
        if url.is_empty() {
            self.toast = format!("分类「{title}」没有配置 URL");
            return;
        }
        let page = self.explore_page.max(1);
        self.explore_key = format!("{}|{}|{}", client.source.book_source_url, title, page);
        self.toast = format!("正在抓取「{title}」第 {page} 页…");
        let key = self.explore_key.clone();
        self.spawn(move |tx| {
            let t0 = std::time::Instant::now();
            match client.explore(&url, page) {
                Ok(books) => {
                    let _ = tx.send(UiEvent::ExploreReady {
                        key,
                        books,
                        ms: t0.elapsed().as_millis(),
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::Failed(format!("抓取失败: {e}")));
                }
            }
        });
    }

    fn do_search(&mut self) {
        let idxs: Vec<usize> = self
            .sources
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.search_url.trim().is_empty())
            .map(|(i, _)| i)
            .collect();
        let clients: Vec<Arc<SourceClient>> =
            idxs.into_iter().filter_map(|i| self.client(i)).collect();
        if clients.is_empty() {
            self.toast = "当前书源都不支持站内搜索（天意文学网的搜索接口已被劫持，请用发现页）"
                .to_string();
            return;
        }
        self.hits.clear();
        self.search_log.clear();
        self.search_ms = 0;
        let key = self.query.trim().to_string();
        let stats = self.stats.clone();
        let tx = self.tx.clone();
        let busy = self.busy.clone();
        // 搜索不能用 self.spawn 的单任务闸门（要先占位再派发）
        if busy.swap(true, Ordering::Relaxed) {
            self.toast = "已有任务在进行中".to_string();
            return;
        }
        let stop = self.stop_flag.clone();
        stop.store(false, Ordering::Relaxed);
        std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            let report = search::search_books(
                &clients,
                &stats,
                &key,
                search::suggested_concurrency(clients.len()),
                std::time::Duration::from_secs(25),
                120,
                stop,
                |hit| {
                    let _ = tx.send(UiEvent::SearchHit(hit));
                },
            );
            let _ = tx.send(UiEvent::SearchDone {
                dispatched: report.started,
                finished: report.finished,
                ms: t0.elapsed().as_millis(),
                early: report.stopped_early,
            });
            busy.store(false, Ordering::Relaxed);
        });
    }

    fn fetch_book_info(&mut self, url: String) {
        let Some(idx) = self.source_index_for(&url) else {
            self.toast = "没有匹配的书源".to_string();
            return;
        };
        let Some(client) = self.client(idx) else {
            return;
        };
        self.view = View::Reader;
        self.reader_error.clear();
        self.reader_content.clear();
        self.reader_chapters.clear();
        self.toast = "正在打开书籍…".to_string();
        self.spawn(move |tx| {
            match client.book_info(&url) {
                Ok(info) => {
                    let _ = tx.send(UiEvent::BookInfoReady(info));
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::Failed(format!("详情抓取失败: {e}")));
                }
            }
        });
    }

    fn open_book(&mut self, url: &str, b: &BookInfo) {
        self.view = View::Reader;
        self.reader_page = 0;
        self.reader_pages = 0;
        self.last_read = Some(url.to_string());
        let _ = self.store.put_raw(KV, "last_read", url);
        if let Some((i, _)) = self.progress_map.get(url).copied() {
            self.reader_index = i;
        }
        self.reader_book = Some(b.clone());
        self.reader_error.clear();
        // 恢复进度
        if let Ok(Some(p)) = self
            .store
            .get_json::<Progress>(PROGRESS, url)
        {
            self.reader_index = p.index;
        }
        if self.reader_chapters.is_empty() {
            if let Some(cached) = self
                .store
                .get_json::<Vec<Chapter>>(TOC_CACHE, &self.reader_toc_key())
                .ok()
                .flatten()
            {
                self.reader_chapters = cached;
            }
        }
        if !self.reader_chapters.is_empty() {
            self.fetch_content();
        } else {
            self.fetch_book_info(url.to_string());
        }
    }

    fn fetch_content(&mut self) {
        let Some(book) = self.reader_book.clone() else { return };
        let Some(chapter) = self.reader_chapters.get(self.reader_index).cloned() else {
            return;
        };
        // 正文缓存
        if let Ok(Some(cached)) = self.store.get_raw(CONTENT_CACHE, &chapter.url) {
            self.reader_content = cached;
            self.reader_ms = 0;
            self.save_progress();
            self.toast = format!("缓存直读：{}", chapter.title);
            return;
        }
        let Some(client) = self.matching_client(&book) else {
            self.reader_error = "找不到对应书源".to_string();
            return;
        };
        self.reader_page = 0;
        self.reader_pages = 0;
        self.toast = format!("正在加载《{}》…", chapter.title);
        let url = chapter.url.clone();
        self.spawn(move |tx| {
            let t0 = std::time::Instant::now();
            match client.content(&url, 6) {
                Ok(content) => {
                    let _ = tx.send(UiEvent::ContentReady {
                        url,
                        content,
                        ms: t0.elapsed().as_millis(),
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::Failed(format!("正文抓取失败: {e}")));
                }
            }
        });
    }

    fn matching_client(&mut self, book: &BookInfo) -> Option<Arc<SourceClient>> {
        self.source_index_for(&book.book_url)
            .and_then(|i| self.client(i))
    }

    /// 书籍链接域名 → 书源下标；匹配不到时退回第一个源
    fn source_index_for(&self, url: &str) -> Option<usize> {
        let host_of = |u: &str| {
            u.split("://")
                .nth(1)
                .unwrap_or("")
                .split('/')
                .next()
                .unwrap_or("")
                .trim_start_matches("www.")
                .to_string()
        };
        let host = host_of(url);
        if host.is_empty() {
            return Some(0);
        }
        self.sources
            .iter()
            .position(|s| host_of(&s.book_source_url) == host)
            .or(Some(0))
    }

    fn reader_toc_key(&self) -> String {
        self.reader_book
            .as_ref()
            .map(|b| b.toc_url.clone())
            .unwrap_or_default()
    }

    fn save_progress(&mut self) {
        if let Some(b) = &self.reader_book {
            let p = Progress {
                index: self.reader_index,
                title: self
                    .reader_chapters
                    .get(self.reader_index)
                    .map(|c| c.title.clone())
                    .unwrap_or_default(),
                total: self.reader_chapters.len(),
            };
            self.progress_map
                .insert(b.book_url.clone(), (self.reader_index, self.reader_chapters.len()));
            let _ = self.store.put_raw(KV, "last_read", &b.book_url);
            self.last_read = Some(b.book_url.clone());
            let _ = self.store.put_json(PROGRESS, &b.book_url, &p);
        }
    }

    fn do_import(&mut self) {
        let mut paths: Vec<String> = self
            .import_path
            .split([';', '\n'])
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect();
        if paths.is_empty() {
            // 没填就直接弹框：先问本地文件还是链接
            self.toast = "请点「选择文件…」或粘贴 https:// 书源链接".to_string();
            return;
        }
        // 分离 https 链接与本地路径
        let urls: Vec<String> = paths
            .iter()
            .filter(|p| p.starts_with("http://") || p.starts_with("https://"))
            .cloned()
            .collect();
        paths.retain(|p| !p.starts_with("http://") && !p.starts_with("https://"));
        for p in &paths {
            match std::fs::read_to_string(p) {
                Ok(text) => self.import_book_source_text(&text),
                Err(e) => self.toast = format!("读取失败：{p} ({e})"),
            }
        }
        if !urls.is_empty() {
            let n_urls = urls.len();
            let fetcher = crate::net::Fetcher::default();
            let tx = self.tx.clone();
            self.spawn(move |tx| {
                for u in urls {
                    let text = fetcher.get_text(&u);
                    let trimmed = text.trim_start();
                    if trimmed.starts_with('[') || trimmed.starts_with('{') {
                        let _ = tx.send(UiEvent::BookSourceText(text));
                    } else {
                        let _ = tx.send(UiEvent::Failed(format!(
                            "链接未返回书源 JSON（前 60 字：{}）",
                            text.chars().take(60).collect::<String>()
                        )));
                    }
                }
            });
            self.toast = format!("正在拉取 {n_urls} 个网络书源…");
        }
    }

    /// 解析并入库书源 JSON（本地文件与网络导入共用）
    fn import_book_source_text(&mut self, text: &str) {
        let sources = parse_book_sources(text);
        if sources.is_empty() {
            self.toast = "未解析出书源，请确认是阅读 App 导出的 JSON".to_string();
            return;
        }
        let searchable = sources.iter().filter(|s| !s.search_url.trim().is_empty()).count();
        let pairs: Vec<(String, String)> = sources
            .iter()
            .map(|s| (s.book_source_url.clone(), serde_json::to_string(s).unwrap_or_default()))
            .collect();
        let _ = self.store.put_many(SOURCES, &pairs);
        self.sources = self
            .store
            .entries(SOURCES)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(_, json)| parse_book_sources(&json).into_iter().next())
            .map(Arc::new)
            .collect();
        self.clients.clear();
        self.toast = format!("导入 {} 个书源（{} 个可搜索）", pairs.len(), searchable);
    }

}

#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
pub struct Progress {
    pub index: usize,
    pub title: String,
    #[serde(default)]
    pub total: usize,
}

/// UI 层临时桥：BookInfo 的来源域匹配辅助
impl BookInfo {
    pub fn source_url_hint(&self) -> String {
        let host = self
            .book_url
            .split("://")
            .nth(1)
            .unwrap_or("")
            .split('/')
            .next()
            .unwrap_or("");
        format!("https://{host}/")
    }
}

pub fn run() -> Result<(), eframe::Error> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("legado 阅读 · Rust 引擎")
            .with_inner_size([1180.0, 780.0])
            .with_min_inner_size([880.0, 600.0])
            .with_transparent(true),
        ..Default::default()
    };
    eframe::run_native(
        "legado-rs",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)) as Box<dyn eframe::App>)),
    )
}

/// 毛玻璃/acrylic 背景：Win10/11 的 DWM 模糊，egui 底色配半透明才透得出来。
/// 不支持的系统自动退级：acrylic → mica → 无效果（普通不透明窗口）。
fn apply_backdrop(cc: &eframe::CreationContext<'_>, hwnd: Option<std::num::NonZeroIsize>) {
    // 启动时先按设置解析一次外观；后续每帧对比系统主题变化
    let sys_dark = cc
        .egui_ctx
        .system_theme()
        .map(|t| t == egui::Theme::Dark)
        .unwrap_or(true);
    let dark = sys_dark;
    DARK_MODE.store(if dark { 1 } else { 0 }, std::sync::atomic::Ordering::Relaxed);
    cc.egui_ctx.set_visuals(if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    });
    // 1) 半透明底色：clear_color 默认就是 rgba(...,180)，这里再把面板调透
    let p = crate::theme::Palette::of(dark);
    cc.egui_ctx.all_styles_mut(|s| {
        s.visuals.panel_fill = egui::Color32::from_rgba_unmultiplied(p.panel[0], p.panel[1], p.panel[2], p.panel[3]);
        s.visuals.window_fill = egui::Color32::from_rgba_unmultiplied(
            p.window_fill[0],
            p.window_fill[1],
            p.window_fill[2],
            p.window_fill[3],
        );
        s.visuals.extreme_bg_color = egui::Color32::from_rgba_unmultiplied(
            p.extreme[0],
            p.extreme[1],
            p.extreme[2],
            p.extreme[3],
        );
        s.visuals.faint_bg_color =
            egui::Color32::from_rgba_unmultiplied(p.faint[0], p.faint[1], p.faint[2], p.faint[3]);
        // 文字亮度层级（夜间大幅调亮，白天压深）
        let ink_main = if p.dark { 232u8 } else { 36u8 };
        let ink_dim = if p.dark { 196u8 } else { 82u8 };
        s.visuals.widgets.noninteractive.fg_stroke =
            egui::Stroke::new(1.0, egui::Color32::from_gray(ink_main));
        s.visuals.widgets.inactive.fg_stroke =
            egui::Stroke::new(1.0, egui::Color32::from_gray(ink_main));
        s.visuals.widgets.hovered.fg_stroke = egui::Stroke::new(
            1.0,
            egui::Color32::from_gray(if p.dark { 245 } else { 30 }),
        );
        s.visuals.widgets.active.fg_stroke = egui::Stroke::new(
            1.0,
            egui::Color32::from_gray(if p.dark { 250 } else { 20 }),
        );
        s.visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(
            1.0,
            egui::Color32::from_gray(if p.dark { 52 } else { 205 }),
        );
        s.visuals.faint_bg_color =
            egui::Color32::from_rgba_unmultiplied(p.faint[0], p.faint[1], p.faint[2], p.faint[3]);
        s.visuals.extreme_bg_color = egui::Color32::from_rgba_unmultiplied(
            p.extreme[0],
            p.extreme[1],
            p.extreme[2],
            p.extreme[3],
        );
        s.visuals.selection.bg_fill = accent().gamma_multiply(0.45);
        s.visuals.selection.stroke = egui::Stroke::new(1.2, accent());
        let _ = ink_dim;
        s.visuals.widgets.inactive.bg_fill =
            egui::Color32::from_rgba_unmultiplied(p.inactive[0], p.inactive[1], p.inactive[2], p.inactive[3]);
        s.visuals.widgets.hovered.bg_fill =
            egui::Color32::from_rgba_unmultiplied(p.hovered[0], p.hovered[1], p.hovered[2], p.hovered[3]);
        s.visuals.widgets.active.bg_fill =
            egui::Color32::from_rgba_unmultiplied(p.active[0], p.active[1], p.active[2], p.active[3]);
        // 字号体系：正文/按钮/标题/小字
        s.text_styles.insert(
            egui::TextStyle::Body,
            egui::FontId::new(16.0, egui::FontFamily::Proportional),
        );
        s.text_styles.insert(
            egui::TextStyle::Button,
            egui::FontId::new(15.0, egui::FontFamily::Proportional),
        );
        s.text_styles.insert(
            egui::TextStyle::Heading,
            egui::FontId::new(21.0, egui::FontFamily::Proportional),
        );
        s.text_styles.insert(
            egui::TextStyle::Small,
            egui::FontId::new(12.5, egui::FontFamily::Proportional),
        );
        s.text_styles.insert(
            egui::TextStyle::Monospace,
            egui::FontId::new(14.0, egui::FontFamily::Monospace),
        );
        // 间距与圆角
        s.spacing.item_spacing = egui::vec2(10.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
    });
    // 2) DWM 背景
    match window_vibrancy::apply_acrylic(cc, Some((p.acrylic[0], p.acrylic[1], p.acrylic[2], p.acrylic[3]))) {
        Ok(()) => {}
        Err(_) => {
            let _ = window_vibrancy::apply_mica(cc, Some(dark));
        }
    }
    // 3) 标题栏深浅色（DWMWA_USE_IMMERSIVE_DARK_MODE = 20）
    if let Some(h) = hwnd {
        let flag: i32 = if dark { 1 } else { 0 };
        unsafe {
            windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                h.get() as _,
                20,
                &flag as *const _ as *const core::ffi::c_void,
                4,
            );
        }
    }
}

/// 运行中切换外观：重设 visuals、acrylic 色调与标题栏
pub fn apply_appearance(ctx: &egui::Context, dark: bool, hwnd: Option<std::num::NonZeroIsize>) {
    DARK_MODE.store(if dark { 1 } else { 0 }, std::sync::atomic::Ordering::Relaxed);
    let p = crate::theme::Palette::of(dark);
    ctx.set_visuals(if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    });
    ctx.all_styles_mut(|s| {
        s.visuals.panel_fill = egui::Color32::from_rgba_unmultiplied(p.panel[0], p.panel[1], p.panel[2], p.panel[3]);
        s.visuals.window_fill = egui::Color32::from_rgba_unmultiplied(
            p.window_fill[0],
            p.window_fill[1],
            p.window_fill[2],
            p.window_fill[3],
        );
        s.visuals.extreme_bg_color = egui::Color32::from_rgba_unmultiplied(
            p.extreme[0],
            p.extreme[1],
            p.extreme[2],
            p.extreme[3],
        );
        s.visuals.faint_bg_color =
            egui::Color32::from_rgba_unmultiplied(p.faint[0], p.faint[1], p.faint[2], p.faint[3]);
        // 文字亮度层级（夜间大幅调亮，白天压深）
        let ink_main = if p.dark { 232u8 } else { 36u8 };
        let ink_dim = if p.dark { 196u8 } else { 82u8 };
        s.visuals.widgets.noninteractive.fg_stroke =
            egui::Stroke::new(1.0, egui::Color32::from_gray(ink_main));
        s.visuals.widgets.inactive.fg_stroke =
            egui::Stroke::new(1.0, egui::Color32::from_gray(ink_main));
        s.visuals.widgets.hovered.fg_stroke = egui::Stroke::new(
            1.0,
            egui::Color32::from_gray(if p.dark { 245 } else { 30 }),
        );
        s.visuals.widgets.active.fg_stroke = egui::Stroke::new(
            1.0,
            egui::Color32::from_gray(if p.dark { 250 } else { 20 }),
        );
        s.visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(
            1.0,
            egui::Color32::from_gray(if p.dark { 52 } else { 205 }),
        );
        s.visuals.faint_bg_color =
            egui::Color32::from_rgba_unmultiplied(p.faint[0], p.faint[1], p.faint[2], p.faint[3]);
        s.visuals.extreme_bg_color = egui::Color32::from_rgba_unmultiplied(
            p.extreme[0],
            p.extreme[1],
            p.extreme[2],
            p.extreme[3],
        );
        s.visuals.selection.bg_fill = accent().gamma_multiply(0.45);
        s.visuals.selection.stroke = egui::Stroke::new(1.2, accent());
        let _ = ink_dim;
        s.visuals.widgets.inactive.weak_bg_fill =
            egui::Color32::from_rgba_unmultiplied(p.inactive[0], p.inactive[1], p.inactive[2], p.inactive[3]);
        s.visuals.widgets.inactive.bg_fill =
            egui::Color32::from_rgba_unmultiplied(p.inactive[0], p.inactive[1], p.inactive[2], p.inactive[3]);
        s.visuals.widgets.hovered.bg_fill =
            egui::Color32::from_rgba_unmultiplied(p.hovered[0], p.hovered[1], p.hovered[2], p.hovered[3]);
        s.visuals.widgets.active.bg_fill =
            egui::Color32::from_rgba_unmultiplied(p.active[0], p.active[1], p.active[2], p.active[3]);
    });
    if let Some(h) = hwnd {
        let handle = HwndHandle(h);
        let _ = window_vibrancy::apply_acrylic(&handle, Some((p.acrylic[0], p.acrylic[1], p.acrylic[2], p.acrylic[3])));
        let flag: i32 = if dark { 1 } else { 0 };
        unsafe {
            windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                h.get() as _,
                20,
                &flag as *const _ as *const core::ffi::c_void,
                4,
            );
        }
    }
    ctx.request_repaint();
}

impl App {
    // ---------------------------------------------------------------- 主题/进度（v0.4.0，参照 Fushi）

    pub fn load_settings(store: &Store) -> ReaderSettings {
        store
            .get_raw(KV, "reader_settings")
            .ok()
            .flatten()
            .and_then(|j| serde_json::from_str::<ReaderSettings>(&j).ok())
            .unwrap_or_default()
    }

    pub fn save_settings(&mut self) {
        if let Ok(json) = serde_json::to_string(&self.settings) {
            let _ = self.store.put_raw(KV, "reader_settings", &json);
        }
        self.settings.font = self.settings.font.clamp(12.0, 44.0);
    }

    pub fn reload_progress(&mut self) {
        self.progress_map.clear();
        for (k, v) in self.store.entries(PROGRESS).unwrap_or_default() {
            if let Ok(p) = serde_json::from_str::<Progress>(&v) {
                let total = if p.total == 0 { p.index + 1 } else { p.total };
                self.progress_map.insert(k, (p.index, total));
            }
        }
        if self.last_read.is_none() {
            self.last_read = self.store.get_raw(KV, "last_read").ok().flatten();
        }
    }

    pub fn last_read_book(&self) -> Option<(String, BookInfo)> {
        let last = self.last_read.as_ref()?;
        self.shelf.iter().find(|(k, _)| k == last).cloned()
    }

    pub fn draw_home(&mut self, ui: &mut egui::Ui) {
        ui.add_space(12.0);
        let ink1 = ui.visuals().text_color();
        ui.label(egui::RichText::new("阅读 legado").size(30.0).strong().color(ink1));
        ui.label(egui::RichText::new("书源检索 · 桌面阅读 · Rust 引擎").size(14.0).weak());
        ui.add_space(18.0);
        let stat_sources = self.sources.len();
        let stat_shelf = self.shelf.len();
        let stat_rules = self.rules.iter().filter(|r| r.enabled).count();
        let stat_rss = self.rss_sources.len();
        ui.horizontal(|ui| {
            for (num, label) in [
                (stat_sources, "书源"),
                (stat_shelf, "书架"),
                (stat_rules, "净化规则"),
                (stat_rss, "订阅源"),
            ] {
                card(ui, |ui| {
                    ui.set_min_width(118.0);
                    ui.label(
                        egui::RichText::new(num.to_string())
                            .size(24.0)
                            .strong()
                            .color(stat_color()),
                    );
                    ui.label(egui::RichText::new(label).size(12.5).weak());
                });
                ui.add_space(2.0);
            }
        });
        ui.add_space(20.0);
        self.reload_progress();
        let cont = self.last_read_book();
        if let Some((url, b)) = cont {
            let pct = self
                .progress_map
                .get(&url)
                .map(|(i, t)| if *t > 0 { *i as f32 / *t as f32 } else { 0.0 })
                .unwrap_or(0.0)
                .min(1.0);
            let sub = self
                .progress_map
                .get(&url)
                .map(|(i, t)| format!("第 {} / {} 章", i + 1, t))
                .unwrap_or_else(|| "尚未开始".to_string());
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some(t) = self.cover(ui.ctx(), &b.cover_url) {
                        ui.add(
                            egui::Image::from_texture(&t)
                                .max_size(egui::vec2(68.0, 92.0))
                                .rounding(egui::Rounding::same(6)),
                        );
                    }
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("继续阅读").size(12.5).weak());
                        let ink3 = ui.visuals().text_color();
                        ui.label(egui::RichText::new(&b.name).size(19.0).strong().color(ink3));
                        ui.label(egui::RichText::new(sub).size(12.5).weak());
                        ui.add(
                            egui::ProgressBar::new(pct)
                                .text(format!("{}%", (pct * 100.0) as i32))
                                .desired_width(360.0),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(action_btn("继续读 →")).clicked() {
                            self.open_book(&url.clone(), &b);
                        }
                    });
                });
            });
            ui.add_space(20.0);
        }
        ui.label(egui::RichText::new("入口").size(16.0).strong());
        ui.add_space(8.0);
        let mut home_jump: Option<View> = None;
        ui.columns(4, |cols| {
            let mods: [(&str, &str, &str, View); 4] = [
                ("发", "发现", "分类浏览在线源", View::Explore),
                ("搜", "搜索", "全源并发检索", View::Search),
                ("订", "订阅", "RSS 源与文章", View::Rss),
                ("源", "书源", "导入与启用管理", View::Sources),
            ];
            for (i, (letter, title, desc, view)) in mods.into_iter().enumerate() {
                let u = &mut cols[i];
                let mc = module_color(view);
                let resp = egui::Frame::group(u.style())
                    .fill(card_color())
                    .stroke(egui::Stroke::new(1.2, mc.gamma_multiply(0.45)))
                    .rounding(egui::Rounding::same(14))
                    .inner_margin(egui::Margin::symmetric(16, 14))
                    .show(u, |ui| {
                        ui.set_min_height(104.0);
                        ui.label(
                            egui::RichText::new(letter)
                                .size(28.0)
                                .strong()
                                .color(mc),
                        );
                        let ink2 = ui.visuals().text_color();
                        ui.label(egui::RichText::new(title).size(17.0).strong().color(ink2));
                        ui.label(egui::RichText::new(desc).size(12.5).weak());
                    });
                let hit = u.interact(resp.response.rect, egui::Id::new(("mod", i)), egui::Sense::click());
                if hit.clicked() {
                    home_jump = Some(view);
                }
            }
        });
        if let Some(v) = home_jump {
            self.view = v;
        }
    }

    pub fn draw_settings(&mut self, ui: &mut egui::Ui) {
        titled(ui, "设置");
        let ctx_hint = ui
            .ctx()
            .system_theme()
            .map(|t| t == egui::Theme::Dark);
        // 内容多：整页可滚动
        egui::ScrollArea::vertical()
            .id_salt("settings")
            .auto_shrink([false, false])
            .show(ui, |ui| {
        let changed = card(ui, |ui| {
            ui.label(egui::RichText::new("外观").size(16.0).strong());
            ui.horizontal(|ui| {
                ui.label("模式");
                for a in crate::theme::APPEARANCES {
                    if chip(ui, a, self.settings.appearance == *a) {
                        self.settings.appearance = a.to_string();
                    }
                }
                let sys = ctx_hint.map(|d| if d { "系统当前：深色" } else { "系统当前：浅色" });
                if let Some(t) = sys {
                    ui.label(egui::RichText::new(t).size(12.5).weak());
                }
            });
            ui.separator();
            ui.label(egui::RichText::new("阅读").size(16.0).strong());
            ui.add_space(4.0);
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label("主题");
                for t in crate::theme::THEMES {
                    if ui.selectable_label(self.settings.theme == t.name, t.name).clicked() {
                        self.settings.theme = t.name.to_string();
                        changed = true;
                    }
                }
                if ui.checkbox(&mut self.settings.follow_time, "跟随时间(19–6 点夜色)").changed() {
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("模式");
                for m in ["滚动", "翻页"] {
                    if chip(ui, m, self.settings.mode == m) {
                        self.settings.mode = m.to_string();
                        changed = true;
                    }
                }
            });
            if ui
                .add(egui::Slider::new(&mut self.settings.font, 14.0..=36.0).text("字号").step_by(0.5))
                .changed()
            {
                changed = true;
            }
            if ui
                .add(egui::Slider::new(&mut self.settings.line_spacing, 1.2..=2.6).text("行距"))
                .changed()
            {
                changed = true;
            }
            if ui
                .add(egui::Slider::new(&mut self.settings.para_spacing, 0.0..=24.0).text("段距"))
                .changed()
            {
                changed = true;
            }
            if ui
                .add(egui::Slider::new(&mut self.settings.margin, 8.0..=96.0).text("页边距"))
                .changed()
            {
                changed = true;
            }
            if ui
                .add(
                    egui::Slider::new(&mut self.settings.column_width, 420.0..=1200.0)
                        .text("栏宽")
                        .step_by(10.0),
                )
                .changed()
            {
                changed = true;
            }
            ui.separator();
            ui.label(egui::RichText::new("缓存与书架").size(16.0).strong());
            if ui
                .add(egui::Slider::new(&mut self.settings.cache_ahead, 1..=100).text("向后缓存章数"))
                .changed()
            {
                changed = true;
            }
            if ui.checkbox(&mut self.settings.shelf_grid, "书架使用封面墙").changed() {
                changed = true;
            }
            changed
        });
        if changed {
            self.save_settings();
        }
        ui.add_space(10.0);
        ui.label(
            egui::RichText::new(format!(
                "数据目录：{}（单文件，可整体备份）",
                self.store.path.display()
            ))
            .size(12.5)
            .weak(),
        );

        // ------------------------------------------------ 外观资源：背景图 / 字体
        ui.add_space(12.0);
        card(ui, |ui| {
            ui.label(egui::RichText::new("外观资源").size(16.0).strong());
            ui.horizontal(|ui| {
                ui.label("背景图");
                let cur = self
                    .settings
                    .bg_image
                    .clone()
                    .unwrap_or_else(|| "无".to_string());
                let short: String = cur.chars().take(46).collect();
                ui.label(egui::RichText::new(short).size(12.5).weak());
            });
            ui.horizontal(|ui| {
                if ui.add(ghost_btn("选择背景图…")).clicked() {
                    self.pick_background();
                }
                if ui.add(ghost_btn("清除背景")).clicked() {
                    self.clear_background();
                }
                if ui
                    .add(egui::Slider::new(&mut self.settings.bg_alpha, 0.05..=1.0).text("不透明度"))
                    .changed()
                {
                    self.save_settings();
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("字体");
                let cur = self
                    .settings
                    .font_path
                    .clone()
                    .unwrap_or_else(|| "系统默认（微软雅黑等）".to_string());
                let short: String = cur.chars().take(46).collect();
                ui.label(egui::RichText::new(short).size(12.5).weak());
            });
            ui.horizontal(|ui| {
                if ui.add(ghost_btn("选择字体…")).clicked() {
                    self.pick_font(ui.ctx());
                }
                if ui.add(ghost_btn("恢复默认字体")).clicked() {
                    self.reset_font(ui.ctx());
                }
                if ui
                    .checkbox(&mut self.settings.use_custom_font, "正文使用自定义字体")
                    .changed()
                {
                    self.save_settings();
                    self.apply_user_font(ui.ctx());
                }
            });
        });

        // ------------------------------------------------ WebDAV 备份
        ui.add_space(12.0);
        card(ui, |ui| {
            ui.label(egui::RichText::new("WebDAV 备份（飞牛 / 坚果云）").size(16.0).strong());
            ui.add(
                egui::TextEdit::singleline(&mut self.dav_cfg.url)
                    .hint_text("如 https://dav.jianguoyun.com/dav/legado-rs")
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.dav_cfg.username)
                        .hint_text("账号 / 邮箱")
                        .desired_width(200.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.dav_cfg.password)
                        .hint_text("密码 / 应用专用密码")
                        .password(true)
                        .desired_width(220.0),
                );
            });
            ui.horizontal(|ui| {
                if ui.add(ghost_btn("坚果云模板")).clicked() {
                    self.dav_cfg.url = crate::webdav::PRESET_JIANYUN.to_string();
                }
                if ui.add(ghost_btn("飞牛模板")).clicked() {
                    self.dav_cfg.url = crate::webdav::PRESET_FNOS_TEMPLATE.to_string();
                }
                ui.label(
                    egui::RichText::new("坚果云请用「安全密码」；飞牛把 IP/端口换成你自己的")
                        .size(12.0)
                        .weak(),
                );
            });
            ui.horizontal(|ui| {
                if ui.add(action_btn("测试连接")).clicked() {
                    self.dav_test();
                }
                if ui.add(ghost_btn("上传备份")).clicked() {
                    self.dav_upload();
                }
                if ui.add(ghost_btn("恢复最新")).clicked() {
                    self.dav_restore_latest();
                }
                if ui.add(ghost_btn("备份列表")).clicked() {
                    self.dav_list();
                }
            });
            if !self.dav_status.is_empty() {
                ui.label(egui::RichText::new(&self.dav_status).size(12.5).weak());
            }
            let backups = self.dav_backups.clone();
            for (i, e) in backups.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "{}  ·  {} KB  ·  {}",
                        e.name,
                        e.size / 1024,
                        e.modified
                    ));
                    if ui.add(ghost_btn("恢复此份")).clicked() {
                        self.dav_restore_at(i);
                    }
                });
            }
        });
            });
        ui.add_space(16.0);
    }

    pub fn draw_typography_panel(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        if ui
            .add(egui::Slider::new(&mut self.settings.font, 14.0..=36.0).text("字号").step_by(0.5))
            .changed()
        {
            changed = true;
        }
        if ui
            .add(egui::Slider::new(&mut self.settings.line_spacing, 1.2..=2.6).text("行距"))
            .changed()
        {
            changed = true;
        }
        if ui
            .add(egui::Slider::new(&mut self.settings.para_spacing, 0.0..=24.0).text("段距"))
            .changed()
        {
            changed = true;
        }
        if ui
            .add(egui::Slider::new(&mut self.settings.margin, 8.0..=96.0).text("页边距"))
            .changed()
        {
            changed = true;
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("主题");
            for t in crate::theme::THEMES {
                if chip(ui, t.name, self.settings.theme == t.name) {
                    self.settings.theme = t.name.to_string();
                    changed = true;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("模式");
            for m in ["滚动", "翻页"] {
                if chip(ui, m, self.settings.mode == m) {
                    self.settings.mode = m.to_string();
                    changed = true;
                }
            }
        });
        changed
    }

    /// 向后批量缓存（跳过 UI 线程，落库经事件回主线程做）
    pub fn cache_ahead(&mut self) {
        let rb = self.reader_book.clone();
        let client = match rb.as_ref().and_then(|b| self.matching_client(b)) {
            Some(c) => c,
            None => {
                self.toast = "找不到对应书源".to_string();
                return;
            }
        };
        let chapters: Vec<Chapter> = self
            .reader_chapters
            .iter()
            .skip(self.reader_index)
            .take(self.settings.cache_ahead)
            .cloned()
            .collect();
        if chapters.is_empty() {
            self.toast = "没有可缓存的章节".to_string();
            return;
        }
        let total = chapters.len();
        self.cache_task = Some((0, total, chapters[0].title.clone()));
        self.stop_flag.store(false, Ordering::Relaxed);
        let tx = self.tx.clone();
        let stop = self.stop_flag.clone();
        std::thread::spawn(move || {
            let mut done = 0usize;
            for c in &chapters {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let _ = tx.send(UiEvent::CacheProgress {
                    done,
                    total,
                    title: c.title.clone(),
                });
                if let Ok(content) = client.content(&c.url, 6) {
                    let _ = tx.send(UiEvent::CachePut {
                        url: c.url.clone(),
                        body: content.body,
                    });
                }
                done += 1;
            }
            let _ = tx.send(UiEvent::CacheDone { count: done, total });
        });
    }
}

impl App {
    // ------------------------------------------------------------ 背景图 / 字体

    pub fn load_bg_texture(&mut self, path: &str) {
        let key = format!("bg:{path}");
        if self.cover_pending.contains(&key) {
            return;
        }
        self.cover_pending.insert(key.clone());
        let tx = self.img_tx.clone();
        let p = path.to_string();
        std::thread::spawn(move || {
            if let Ok(bytes) = std::fs::read(&p) {
                if let Ok(img) = image::load_from_memory(&bytes) {
                    let rgba = img.to_rgba8();
                    let ci = egui::ColorImage::from_rgba_unmultiplied(
                        [rgba.width() as usize, rgba.height() as usize],
                        rgba.as_raw(),
                    );
                    let _ = tx.send((key, ci));
                }
            }
        });
    }

    pub fn apply_user_font(&mut self, ctx: &egui::Context) {
        let mut fonts = self.base_fonts.clone();
        if let Some(p) = self.settings.font_path.as_deref() {
            if let Ok(bytes) = std::fs::read(p) {
                fonts
                    .font_data
                    .insert("用户字体".to_owned(), egui::FontData::from_owned(bytes).into());
                for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                    fonts
                        .families
                        .entry(fam)
                        .or_default()
                        .insert(0, "用户字体".to_owned());
                }
            }
        }
        ctx.set_fonts(fonts);
    }

    pub fn pick_background(&mut self) {
        let Some(src) = pick_file_image() else {
            self.toast = "未选择图片".to_string();
            return;
        };
        let dir = data_dir().join("backgrounds");
        let _ = std::fs::create_dir_all(&dir);
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "bg.png".to_string());
        let dst = dir.join(&name);
        if std::fs::copy(&src, &dst).is_err() {
            self.toast = "复制背景图失败".to_string();
            return;
        }
        let p = dst.to_string_lossy().to_string();
        self.settings.bg_image = Some(p.clone());
        self.save_settings();
        self.load_bg_texture(&p);
        self.toast = format!("背景图已设置：{name}");
    }

    pub fn clear_background(&mut self) {
        self.settings.bg_image = None;
        self.save_settings();
        self.toast = "已清除背景图".to_string();
    }

    pub fn pick_font(&mut self, ctx: &egui::Context) {
        let Some(src) = pick_file_font() else {
            self.toast = "未选择字体".to_string();
            return;
        };
        let dir = data_dir().join("fonts");
        let _ = std::fs::create_dir_all(&dir);
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "font.ttf".to_string());
        let dst = dir.join(&name);
        if std::fs::copy(&src, &dst).is_err() {
            self.toast = "复制字体文件失败".to_string();
            return;
        }
        let p = dst.to_string_lossy().to_string();
        self.settings.font_path = Some(p);
        self.settings.use_custom_font = true;
        self.save_settings();
        self.apply_user_font(ctx);
        self.toast = format!("字体已加载：{name}");
    }

    pub fn reset_font(&mut self, ctx: &egui::Context) {
        self.settings.font_path = None;
        self.settings.use_custom_font = false;
        self.save_settings();
        self.apply_user_font(ctx);
        self.toast = "已恢复默认字体".to_string();
    }

    // ------------------------------------------------------------ WebDAV

    pub fn save_dav_cfg(&mut self) {
        if let Ok(json) = serde_json::to_string(&self.dav_cfg) {
            let _ = self.store.put_raw(KV, "webdav_cfg", &json);
        }
    }

    pub fn dav_test(&mut self) {
        self.save_dav_cfg();
        let cfg = self.dav_cfg.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = if cfg.url.trim().is_empty() {
                Err("请先填写 WebDAV 地址".to_string())
            } else {
                crate::webdav::WebDav::new(cfg).test()
            };
            let _ = tx.send(UiEvent::DavTested(r));
        });
    }

    pub fn dav_upload(&mut self) {
        self.save_dav_cfg();
        if self.dav_cfg.url.trim().is_empty() {
            self.dav_status = "请先填写 WebDAV 地址".to_string();
            return;
        }
        // 备份内容在 UI 线程打包（数据量小、避免 Store 跨线程）
        let b = crate::webdav::build_backup(&self.store);
        let json = serde_json::to_string_pretty(&b).unwrap_or_default();
        let name = crate::webdav::backup_filename(chrono::Local::now());
        let cfg = self.dav_cfg.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let dav = crate::webdav::WebDav::new(cfg);
            let r = dav
                .write(&name, &json)
                .and_then(|_| dav.write("latest.json", &json).map(|_| name.clone()));
            let _ = tx.send(UiEvent::DavUploaded(r));
        });
    }

    pub fn dav_list(&mut self) {
        self.save_dav_cfg();
        let cfg = self.dav_cfg.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = crate::webdav::WebDav::new(cfg).list("");
            let _ = tx.send(UiEvent::DavListed(r));
        });
    }

    pub fn dav_restore_latest(&mut self) {
        self.dav_restore_named("latest.json");
    }

    pub fn dav_restore_at(&mut self, i: usize) {
        if let Some(e) = self.dav_backups.get(i) {
            let path = e.name.clone();
            self.dav_restore_named(&path);
        }
    }

    fn dav_restore_named(&mut self, name: &str) {
        self.save_dav_cfg();
        let cfg = self.dav_cfg.clone();
        let name = name.to_string();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = crate::webdav::WebDav::new(cfg).read(&name);
            let _ = tx.send(UiEvent::DavFetched(r));
        });
    }
}
