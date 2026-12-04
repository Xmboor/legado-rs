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
use crate::storage::{Store, TOC_CACHE, CONTENT_CACHE, SHELF, PROGRESS, SOURCES};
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
    Failed(String),
}

#[derive(Clone, Copy, PartialEq)]
pub enum View {
    Shelf,
    Explore,
    Search,
    Sources,
    Rss,
    Rules,
    Reader,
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
        apply_backdrop(cc);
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
        cc.egui_ctx.set_fonts(fonts);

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
        let mut app = App {
            store,
            sources,
            clients: HashMap::new(),
            stats: SourceStats::default(),
            rx,
            tx,
            busy: Arc::new(AtomicBool::new(false)),
            stop_flag: Arc::new(AtomicBool::new(false)),
            view: View::Shelf,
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
        };
        app.reload_rules();
        app.reload_rss();
        app.reload_shelf()
    }

    fn reload_shelf(mut self) -> Self {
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

/// 主强调色（选中态 / 主按钮）
pub(crate) fn accent() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(64, 108, 235, 235)
}
/// 列表卡片底色（半透明，让 acrylic 透出来）
pub(crate) fn card_color() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(255, 255, 255, 16)
}
/// 次级文字
pub(crate) fn dim() -> egui::Color32 {
    egui::Color32::from_rgb(158, 164, 178)
}

pub(crate) fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) {
    egui::Frame::group(ui.style())
        .fill(card_color())
        .stroke(egui::Stroke::NONE)
        .rounding(egui::Rounding::same(10))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, add);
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
    egui::Button::new(egui::RichText::new(text).size(14.0))
        .fill(egui::Color32::from_rgba_unmultiplied(255, 255, 255, 24))
        .rounding(egui::Rounding::same(8))
        .min_size(egui::vec2(64.0, 30.0))
}

/// 无边框标题按钮（整行点按的手感）
pub(crate) fn title_btn(text: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).size(16.0).strong())
        .fill(egui::Color32::TRANSPARENT)
        .stroke(egui::Stroke::NONE)
        .min_size(egui::vec2(0.0, 26.0))
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        self.draw(ctx);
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
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 14)).fill(
                egui::Color32::from_rgba_unmultiplied(16, 18, 24, 170),
            ))
            .show(ctx, |ui| {
                ui.set_min_width(150.0);
                ui.add_space(6.0);
                ui.label(egui::RichText::new("阅读 legado").size(21.0).strong());
                ui.label(egui::RichText::new("Rust 引擎").size(12.0).weak());
                ui.add_space(12.0);
                for (v, label) in [
                    (View::Shelf, "书架"),
                    (View::Explore, "发现"),
                    (View::Search, "搜索"),
                    (View::Sources, "书源"),
                    (View::Rss, "订阅"),
                    (View::Rules, "规则"),
                    (View::Reader, "阅读"),
                ] {
                    let sel = self.view == v;
                    let fill = if sel {
                        accent()
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                    let txt = if sel {
                        egui::RichText::new(label).size(16.0).strong()
                    } else {
                        egui::RichText::new(label).size(16.0)
                    };
                    if ui
                        .add(
                            egui::Button::new(txt)
                                .fill(fill)
                                .stroke(egui::Stroke::NONE)
                                .rounding(egui::Rounding::same(9))
                                .min_size(egui::vec2(124.0, 36.0)),
                        )
                        .clicked()
                    {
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
                    }
                    ui.add_space(3.0);
                }
                ui.add_space(10.0);
                egui::Frame::group(ui.style())
                    .fill(card_color())
                    .stroke(egui::Stroke::NONE)
                    .rounding(egui::Rounding::same(10))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "书源 {} · 书架 {}",
                                self.sources.len(),
                                self.shelf.len()
                            ))
                            .size(12.5)
                            .weak(),
                        );
                    });
                ui.add_space(8.0);
                if !self.toast.is_empty() {
                    egui::Frame::group(ui.style())
                        .fill(card_color())
                        .stroke(egui::Stroke::NONE)
                        .rounding(egui::Rounding::same(10))
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_max_width(128.0);
                            ui.label(egui::RichText::new(&self.toast).size(12.5).weak());
                        });
                }
            });

        egui::CentralPanel::default().show(ctx, |ui| match self.view {
            View::Shelf => self.draw_shelf(ui),
            View::Explore => self.draw_explore(ui),
            View::Search => self.draw_search(ui),
            View::Sources => self.draw_sources(ui),
            View::Rss => self.draw_rss(ui),
            View::Rules => self.draw_rules(ui),
            View::Reader => self.draw_reader(ui),
        });
    }

    fn draw_shelf(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("书架").size(22.0).strong());
        ui.add_space(6.0);
        if self.shelf.is_empty() {
            ui.label(
                egui::RichText::new("书架为空。去「发现」或「搜索」找到书后点「加入书架」。")
                    .weak(),
            );
            return;
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (url, b) in self.shelf.clone() {
                let sub = if b.author.is_empty() {
                    b.last_chapter.clone()
                } else {
                    format!(
                        "{} · {}",
                        b.author,
                        b.last_chapter
                            .lines()
                            .next()
                            .unwrap_or_default()
                    )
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
                                self.open_book(&url, &b);
                            }
                            ui.label(egui::RichText::new(sub).size(12.5).weak());
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(ghost_btn("移除")).clicked() {
                                let _ = self.store.remove(SHELF, &url);
                                self.shelf.retain(|(k, _)| k != &url);
                            }
                            if ui.add(action_btn("阅读")).clicked() {
                                self.open_book(&url, &b);
                            }
                        });
                    });
                });
                ui.add_space(2.0);
            }
        });
    }

    fn draw_explore(&mut self, ui: &mut egui::Ui) {
        ui.heading("发现");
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
        ui.heading("全源搜索");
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
        ui.heading("书源管理");
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.import_path)
                    .hint_text("书源 JSON 文件路径（可多个，用 ; 分隔）")
                    .desired_width(420.0),
            );
            if ui.add(action_btn("导入")).clicked() {
                self.do_import();
            }
        });
        ui.add_space(6.0);
        egui::ScrollArea::vertical().show(ui, |ui| {
            let list = self.sources.clone();
            for (i, s) in list.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "[{}] {} — {} {}",
                        i,
                        s.book_source_name,
                        s.book_source_url,
                        if s.search_url.trim().is_empty() {
                            ""
                        } else {
                            "(可搜索)"
                        }
                    ));
                    if ui.add(ghost_btn("删除")).clicked() {
                        let _ = self.store.remove(SOURCES, &s.book_source_url);
                        self.sources.remove(i);
                        self.clients.remove(&s.book_source_url);
                        self.toast = format!("已删除 {}", s.book_source_name);
                    }
                });
            }
        });
    }

    fn draw_reader(&mut self, ui: &mut egui::Ui) {
        let Some(book) = self.reader_book.clone() else {
            ui.heading("阅读");
            ui.label("从书架或搜索结果里选一本书开始阅读。");
            return;
        };
        if self.reader_chapters.is_empty() {
            // 尝试本地目录缓存
            if let Some(cached) = self
                .store
                .get_json::<Vec<Chapter>>(TOC_CACHE, &self.reader_toc_key())
                .ok()
                .flatten()
            {
                self.reader_chapters = cached;
            }
        }
        ui.horizontal(|ui| {
            ui.heading(&book.name);
            if !book.author.is_empty() {
                ui.label(format!("· {}", book.author));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(ghost_btn("上一章")).clicked() && self.reader_index > 0 {
                    self.reader_index -= 1;
                    self.fetch_content();
                }
                if ui.add(ghost_btn("下一章")).clicked()
                    && self.reader_index + 1 < self.reader_chapters.len()
                {
                    self.reader_index += 1;
                    self.fetch_content();
                }
                ui.add(
                    egui::DragValue::new(&mut self.reader_font)
                        .prefix("字号 ")
                        .range(12.0..=40.0)
                        .speed(0.5),
                );
            });
        });
        ui.add_space(4.0);
        // 目录抽屉
        let toc = egui::ScrollArea::vertical()
            .id_salt("toc")
            .max_height(140.0)
            .show(ui, |ui| {
                let chapters = self.reader_chapters.clone();
                for (i, c) in chapters.iter().enumerate() {
                    if ui
                        .selectable_label(i == self.reader_index, &c.title)
                        .clicked()
                    {
                        self.reader_index = i;
                        self.fetch_content();
                    }
                }
            });
        let _ = toc;
        ui.separator();
        if !self.reader_error.is_empty() {
            ui.colored_label(egui::Color32::RED, &self.reader_error);
        }
        egui::ScrollArea::vertical()
            .id_salt("content")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // 居中栏：阅读宽度约 780px，段落间留白
                let avail = ui.available_width();
                let col = 780.0_f32.min(avail - 24.0);
                let pad = ((avail - col) / 2.0).max(6.0);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    ui.vertical(|ui| {
                        ui.set_max_width(col - pad);
                        let size = self.reader_font;
                        let text = self.reader_content.clone();
                        if text.is_empty() {
                            ui.label(
                                egui::RichText::new("正在加载正文…（点上方目录里的章节开始）")
                                    .weak(),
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
                                        .line_height(Some(size * 1.7))
                                        .color(egui::Color32::from_rgb(214, 218, 228)),
                                );
                                ui.add_space(7.0);
                            }
                        }
                        ui.add_space(14.0);
                        if self.reader_index + 1 < self.reader_chapters.len() {
                            ui.horizontal(|ui| {
                                if ui.add(action_btn("下一章 →")).clicked() {
                                    self.reader_index += 1;
                                    self.fetch_content();
                                }
                            });
                        }
                    });
                });
                ui.add_space(16.0);
            });
    }

    // ---------------------------------------------------------------- 动作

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
            };
            let _ = self.store.put_json(PROGRESS, &b.book_url, &p);
        }
    }

    fn do_import(&mut self) {
        let paths: Vec<&str> = self
            .import_path
            .split([';', '\n'])
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if paths.is_empty() {
            self.toast = "请填书源 JSON 路径".to_string();
            return;
        }
        let mut total = 0usize;
        let mut searchable = 0usize;
        let mut pairs = Vec::new();
        for p in &paths {
            let Ok(text) = std::fs::read_to_string(p) else {
                self.toast = format!("读取失败：{p}");
                return;
            };
            for s in parse_book_sources(&text) {
                if !s.search_url.trim().is_empty() {
                    searchable += 1;
                }
                pairs.push((s.book_source_url.clone(), serde_json::to_string(&s).unwrap_or_default()));
                total += 1;
            }
        }
        if total == 0 {
            self.toast = "未解析出书源".to_string();
            return;
        }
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
        self.toast = format!("导入 {total} 个书源（{searchable} 个可搜索）");
    }
}

#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
pub struct Progress {
    pub index: usize,
    pub title: String,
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
fn apply_backdrop(cc: &eframe::CreationContext<'_>) {
    // 0) 先定暗色基调，再叠半透明底色（否则暗底+暗字没法看）
    cc.egui_ctx.set_visuals(egui::Visuals::dark());
    // 1) 半透明底色：clear_color 默认就是 rgba(...,180)，这里再把面板调透
    cc.egui_ctx.all_styles_mut(|s| {
        s.visuals.panel_fill = egui::Color32::from_rgba_unmultiplied(22, 24, 30, 150);
        s.visuals.window_fill = egui::Color32::from_rgba_unmultiplied(26, 28, 34, 160);
        s.visuals.extreme_bg_color = egui::Color32::from_rgba_unmultiplied(14, 16, 20, 170);
        s.visuals.faint_bg_color = egui::Color32::from_rgba_unmultiplied(255, 255, 255, 12);
        s.visuals.selection.bg_fill = accent().gamma_multiply(0.45);
        s.visuals.selection.stroke = egui::Stroke::new(1.2, accent());
        s.visuals.widgets.inactive.bg_fill = egui::Color32::from_rgba_unmultiplied(255, 255, 255, 18);
        s.visuals.widgets.hovered.bg_fill = egui::Color32::from_rgba_unmultiplied(255, 255, 255, 34);
        s.visuals.widgets.active.bg_fill = egui::Color32::from_rgba_unmultiplied(255, 255, 255, 46);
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
    match window_vibrancy::apply_acrylic(cc, None) {
        Ok(()) => {}
        Err(_) => {
            let _ = window_vibrancy::apply_mica(cc, None);
        }
    }
    // 3) 深色标题栏（DWMWA_USE_IMMERSIVE_DARK_MODE = 20）
    use raw_window_handle::HasWindowHandle;
    if let Ok(h) = cc.window_handle() {
        if let raw_window_handle::RawWindowHandle::Win32(w) = h.as_raw() {
            let hwnd = w.hwnd.get() as windows_sys::Win32::Foundation::HWND;
            let dark: i32 = 1; // BOOL
            unsafe {
                windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                    hwnd,
                    20,
                    &dark as *const _ as *const core::ffi::c_void,
                    4,
                );
            }
        }
    }
}
