//! GUI 扩展视图：订阅源、净化规则、封面图。
//!
//! `impl App` 放在独立模块，gui.rs 只保留主骨架；字段仍在 App 上，
//! 事件同样走 mpsc 通道，UI 线程不做任何网络操作。

use crate::gui::{App, UiEvent, View};
use crate::source::rss::Article;
use crate::storage::{REPLACE, RSS, SOURCES};
use std::sync::atomic::Ordering;

pub const RSS_TABLE: crate::storage::Td = RSS;
pub const REPLACE_TABLE: crate::storage::Td = REPLACE;
pub const _SOURCES_TABLE: crate::storage::Td = SOURCES;

impl App {
    // ------------------------------------------------------------ 订阅源

    pub fn reload_rss(&mut self) {
        self.rss_sources = self
            .store
            .entries(RSS)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(_, json)| {
                crate::source::rss::parse_rss_sources(&json).into_iter().next()
            })
            .map(std::sync::Arc::new)
            .collect();
        self.rss_sources
            .sort_by(|a, b| a.source_name.cmp(&b.source_name));
    }

    pub fn rss_client(&mut self, idx: usize) -> Option<std::sync::Arc<crate::rss_book::RssClient>> {
        let src = self.rss_sources.get(idx)?.clone();
        let key = src.source_url.clone();
        if let Some(c) = self.rss_clients.get(&key) {
            return Some(c.clone());
        }
        let c = std::sync::Arc::new(crate::rss_book::RssClient::new((*src).clone()));
        self.rss_clients.insert(key, c.clone());
        Some(c)
    }

    pub fn draw_rss(&mut self, ui: &mut egui::Ui) {
        ui.heading("订阅源");
        ui.add_space(4.0);
        // 导入行：本地文件 / 粘贴 / 链接
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.rss_import_path)
                    .hint_text("订阅源 JSON 路径，或 https:// 链接")
                    .desired_width(380.0),
            );
            if ui.add(crate::gui::ghost_btn("导入文件")).clicked() {
                if let Some(p) = crate::gui::pick_file_json() {
                    self.rss_import_path = p.to_string_lossy().to_string();
                    self.do_rss_import_file();
                } else if !self.rss_import_path.trim().is_empty() {
                    self.do_rss_import_file();
                } else {
                    self.toast = "未选择文件".to_string();
                }
            }
            if ui.add(crate::gui::ghost_btn("导入链接")).clicked() {
                self.do_rss_import_url();
            }
            if ui.add(crate::gui::ghost_btn("粘贴导入")).clicked() {
                self.do_rss_import_clipboard();
            }
        });
        ui.add_space(6.0);
        // 工具行：批量启停
        ui.horizontal(|ui| {
            if ui.add(crate::gui::action_btn("全部启用")).clicked() {
                self.rss_batch(true);
            }
            if ui.add(crate::gui::ghost_btn("全部停用")).clicked() {
                self.rss_batch(false);
            }
            if ui.add(crate::gui::ghost_btn("删除停用")).clicked() {
                self.rss_remove_disabled();
            }
            ui.separator();
            ui.label(format!("{} 个订阅源", self.rss_sources.len()));
        });
        ui.add_space(6.0);
        ui.label(egui::RichText::new("粘贴 JSON 后点「粘贴导入」").size(12.5).weak());
        ui.add(
            egui::TextEdit::multiline(&mut self.rss_paste)
                .hint_text("在此粘贴订阅源 JSON")
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
        ui.add_space(6.0);
        // 源列表 + 开关
        let list = self.rss_sources.clone();
        for (i, s) in list.iter().enumerate() {
            ui.horizontal(|ui| {
                let mut on = s.enabled;
                if ui.checkbox(&mut on, "").changed() {
                    self.rss_toggle(i, on);
                }
                let sel = i == self.rss_sel;
                let label = format!(
                    "{} [{}]{}",
                    s.source_name,
                    s.source_group.clone().unwrap_or_default(),
                    if s.sort_entries().is_empty() { "" } else { " 分类" }
                );
                if ui.selectable_label(sel, &label).clicked() {
                    self.rss_sel = i;
                    self.rss_articles.clear();
                    self.rss_content.clear();
                    let entries = s.sort_entries();
                    if entries.is_empty() && !s.single_url {
                        self.toast = "该源没有分类地址，试试 singleUrl".to_string();
                    } else if let Some((_, url)) = entries.first().filter(|(_, u)| !u.is_empty()) {
                        let url = url.clone();
                        self.rss_cat = 0;
                        self.load_rss_articles(&url, 1);
                    }
                }
                if ui.add(crate::gui::ghost_btn("删")).clicked() {
                    let _ = self.store.remove(RSS, &s.source_url);
                    self.reload_rss();
                }
            });
        }
        ui.separator();
        // 分类行
        if let Some(s) = self.rss_sources.get(self.rss_sel).cloned() {
            let entries = s.sort_entries();
            if !entries.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for (i, (title, url)) in entries.iter().enumerate() {
                        if crate::gui::chip(ui, title, self.rss_cat == i) {
                            self.rss_cat = i;
                            self.load_rss_articles(url, 1);
                        }
                    }
                });
            }
        }
        // 文章列表
        egui::ScrollArea::vertical().show(ui, |ui| {
            let articles = self.rss_articles.clone();
            for a in &articles {
                crate::gui::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            let btn = ui.add(egui::Button::new(
                                egui::RichText::new(&a.title).size(15.5).strong(),
                            ).fill(egui::Color32::TRANSPARENT).stroke(egui::Stroke::NONE));
                            let btn = if let Some(desc) = self.rss_desc_of(a) {
                                btn.on_hover_text(desc)
                            } else {
                                btn
                            };
                            if btn.clicked() {
                                self.load_rss_content(a);
                            }
                            let sub = if a.time.is_empty() {
                                a.desc.chars().take(50).collect::<String>()
                            } else {
                                a.time.clone()
                            };
                            if !sub.is_empty() {
                                ui.label(egui::RichText::new(sub).size(12.5).weak());
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(crate::gui::ghost_btn("阅读")).clicked() {
                                self.load_rss_content(a);
                            }
                        });
                    });
                });
                ui.add_space(2.0);
            }
            if !articles.is_empty() {
                ui.add_space(4.0);
            }
            if !self.rss_content.is_empty() {
                ui.separator();
                ui.collapsing(
                    format!("《{}》正文", self.rss_content_title),
                    |ui| {
                        ui.label(egui::RichText::new(&self.rss_content).size(15.5));
                    },
                );
            }
        });
        if self.rss_ms != 0 {
            ui.small(format!("{}ms", self.rss_ms));
        }
    }

    fn rss_desc_of(&self, a: &Article) -> Option<String> {
        if a.desc.trim().is_empty() {
            None
        } else {
            Some(a.desc.chars().take(120).collect())
        }
    }

    pub fn load_rss_articles(&mut self, url: &str, page: usize) {
        let Some(client) = self.rss_client(self.rss_sel) else {
            self.toast = "订阅源不存在".to_string();
            return;
        };
        if !self.busy.swap(true, Ordering::Relaxed) {
            self.toast = "正在抓取订阅内容…".to_string();
            let url = url.to_string();
            let tx = self.tx.clone();
            let busy = self.busy.clone();
            std::thread::spawn(move || {
                let t0 = std::time::Instant::now();
                match client.articles(&url, page) {
                    Ok(list) => {
                        let _ = tx.send(UiEvent::RssArticlesReady {
                            articles: list,
                            ms: t0.elapsed().as_millis(),
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(UiEvent::Failed(format!("订阅抓取失败: {e}")));
                    }
                }
                busy.store(false, Ordering::Relaxed);
            });
        } else {
            self.toast = "已有任务在进行中".to_string();
        }
    }

    pub fn load_rss_content(&mut self, a: &Article) {
        let Some(client) = self.rss_client(self.rss_sel) else {
            return;
        };
        let url = a.link.clone();
        if url.is_empty() {
            self.toast = "该文章没有链接".to_string();
            return;
        }
        self.rss_content_title = a.title.clone();
        self.toast = "正在抓取文章…".to_string();
        let rules = self.rules.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            match client.content(&url) {
                Ok(body) => {
                    let (cleaned, hits) = crate::replace::apply_rules(&rules, &body);
                    let _ = tx.send(UiEvent::RssContentReady {
                        title: String::new(),
                        body: cleaned,
                        ms: t0.elapsed().as_millis(),
                        cleaned: hits,
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::Failed(format!("文章抓取失败: {e}")));
                }
            }
        });
    }

    fn rss_toggle(&mut self, idx: usize, on: bool) {
        if let Some(s) = self.rss_sources.get_mut(idx) {
            let mut src = (**s).clone();
            src.enabled = on;
            let key = src.source_url.clone();
            let _ = self
                .store
                .put_json(RSS, &key, &src);
            self.rss_sources[idx] = std::sync::Arc::new(src);
            self.rss_clients.remove(&key);
        }
    }

    pub fn rss_batch(&mut self, on: bool) {
        let mut pairs = Vec::new();
        for s in &self.rss_sources {
            let mut src = (**s).clone();
            src.enabled = on;
            pairs.push((src.source_url.clone(), serde_json::to_string(&src).unwrap_or_default()));
        }
        let _ = self.store.put_many(RSS, &pairs);
        self.reload_rss();
        self.clients.clear();
        self.toast = if on { "已全部启用" } else { "已全部停用" }.to_string();
    }

    pub fn rss_remove_disabled(&mut self) {
        let disabled: Vec<String> = self
            .rss_sources
            .iter()
            .filter(|s| !s.enabled)
            .map(|s| s.source_url.clone())
            .collect();
        for k in &disabled {
            let _ = self.store.remove(RSS, k);
        }
        self.reload_rss();
        self.toast = format!("删除 {} 个停用源", disabled.len());
    }

    fn do_rss_import_file(&mut self) {
        let p = self.rss_import_path.trim().to_string();
        let p = if p.is_empty() {
            // 没填路径就直接弹原生文件框，一次完成
            match crate::gui::pick_file_json() {
                Some(sel) => {
                    self.rss_import_path = sel.to_string_lossy().to_string();
                    self.rss_import_path.clone()
                }
                None => {
                    self.toast = "已取消导入".to_string();
                    return;
                }
            }
        } else {
            p
        };
        match std::fs::read_to_string(&p) {
            Ok(text) => self.rss_import_text(&text),
            Err(e) => self.toast = format!("读取失败: {e}"),
        }
    }

    fn do_rss_import_url(&mut self) {
        let p = self.rss_import_path.trim().to_string();
        if !p.starts_with("http") {
            self.toast = "请填 https:// 链接".to_string();
            return;
        }
        let fetcher = crate::net::Fetcher::default();
        self.spawn(move |tx| {
            let body = fetcher.get_text(&p);
            let _ = tx.send(UiEvent::RssImportText(body));
        });
    }

    fn do_rss_import_clipboard(&mut self) {
        // egui 剪贴板在 update 线程才有意义，这里由 ui 层先复制到 rss_paste 字段
        let text = std::mem::take(&mut self.rss_paste);
        if text.trim().is_empty() {
            self.toast = "请先把 JSON 粘贴到下方文本框".to_string();
            return;
        }
        self.rss_import_text(&text);
    }

    pub fn rss_import_text(&mut self, text: &str) {
        let sources = crate::source::rss::parse_rss_sources(text);
        if sources.is_empty() {
            self.toast = "未解析出订阅源".to_string();
            return;
        }
        let pairs: Vec<(String, String)> = sources
            .iter()
            .map(|s| {
                (
                    s.source_url.clone(),
                    serde_json::to_string(s).unwrap_or_default(),
                )
            })
            .collect();
        let _ = self.store.put_many(RSS, &pairs);
        self.reload_rss();
        self.toast = format!("导入 {} 个订阅源", sources.len());
    }

    // ------------------------------------------------------------ 净化规则

    pub fn reload_rules(&mut self) {
        self.rules = self
            .store
            .entries(REPLACE)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(_, json)| {
                crate::replace::parse_replace_rules(&json).into_iter().next()
            })
            .collect();
        self.rules.sort_by_key(|r| (r.rule_order, r.id));
    }

    pub fn draw_rules(&mut self, ui: &mut egui::Ui) {
        ui.heading("净化替换规则");
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.rules_path)
                    .hint_text("规则 JSON 路径或 https:// 链接")
                    .desired_width(380.0),
            );
            if ui.add(crate::gui::ghost_btn("选择文件…")).clicked() {
                if let Some(p) = crate::gui::pick_file_json() {
                    self.rules_path = p.to_string_lossy().to_string();
                }
            }
            if ui.add(crate::gui::action_btn("导入")).clicked() {
                if self.rules_path.trim().is_empty() {
                    if let Some(p) = crate::gui::pick_file_json() {
                        self.rules_path = p.to_string_lossy().to_string();
                    } else {
                        self.toast = "已取消导入".to_string();
                        return;
                    }
                }
                let p = self.rules_path.trim().to_string();
                if p.starts_with("http://") || p.starts_with("https://") {
                    let fetcher = crate::net::Fetcher::default();
                    let tx = self.tx.clone();
                    self.spawn(move |tx| {
                        let text = fetcher.get_text(&p);
                        let t = text.trim_start().to_string();
                        if t.starts_with('[') || t.starts_with('{') {
                            let _ = tx.send(UiEvent::RulesText(text));
                        } else {
                            let _ = tx.send(UiEvent::Failed(format!(
                                "链接未返回规则 JSON（前 60 字：{}）",
                                t.chars().take(60).collect::<String>()
                            )));
                        }
                    });
                    self.toast = "正在拉取网络规则…".to_string();
                } else {
                    match std::fs::read_to_string(&p) {
                        Ok(text) => self.rules_import_text(&text),
                        Err(e) => self.toast = format!("读取失败: {e}"),
                    }
                }
            }
            if ui.add(crate::gui::ghost_btn("全部启用")).clicked() {
                self.rules_batch(true);
            }
            if ui.add(crate::gui::ghost_btn("全部停用")).clicked() {
                self.rules_batch(false);
            }
        });
        ui.add_space(6.0);
        egui::ScrollArea::vertical().show(ui, |ui| {
            let list = self.rules.clone();
            for (i, r) in list.iter().enumerate() {
                ui.horizontal(|ui| {
                    let mut on = r.enabled;
                    if ui.checkbox(&mut on, "").changed() {
                        self.rule_toggle(i, on);
                    }
                    ui.label(format!(
                        "[{}] {} {}→{} {}",
                        i,
                        r.name,
                        r.pattern,
                        r.replacement,
                        if r.regex { "(正则)" } else { "" }
                    ));
                    if ui.add(crate::gui::ghost_btn("删")).clicked() {
                        let _ = self.store.remove(REPLACE, &r.name);
                        self.reload_rules();
                    }
                });
            }
            if list.is_empty() {
                ui.label("还没有规则。把阅读 App 导出的替换规则 JSON 路径填进来点导入。");
            }
        });
    }

    pub fn rules_import_text(&mut self, text: &str) {
        let rules = crate::replace::parse_replace_rules(text);
        if rules.is_empty() {
            self.toast = "未解析出规则".to_string();
            return;
        }
        let pairs: Vec<(String, String)> = rules
            .iter()
            .map(|r| (r.name.clone(), serde_json::to_string(r).unwrap_or_default()))
            .collect();
        let _ = self.store.put_many(REPLACE, &pairs);
        self.reload_rules();
        self.toast = format!("导入 {} 条替换规则", rules.len());
    }

    fn rule_toggle(&mut self, idx: usize, on: bool) {
        if let Some(r) = self.rules.get_mut(idx) {
            r.enabled = on;
            let _ = self.store.put_json(REPLACE, &r.name, r);
        }
    }

    pub fn rules_batch(&mut self, on: bool) {
        let mut pairs = Vec::new();
        for r in &self.rules {
            let mut x = r.clone();
            x.enabled = on;
            pairs.push((x.name.clone(), serde_json::to_string(&x).unwrap_or_default()));
        }
        let _ = self.store.put_many(REPLACE, &pairs);
        self.reload_rules();
        self.toast = if on { "规则已全部启用" } else { "规则已全部停用" }.to_string();
    }

    // ------------------------------------------------------------ 封面图

    /// 列表里调用：有缓存直接画，没有就发起后台抓取
    pub fn cover(&mut self, ctx: &egui::Context, url: &str) -> Option<egui::TextureHandle> {
        if url.trim().is_empty() {
            return None;
        }
        if let Some(t) = self.covers.get(url) {
            return Some(t.clone());
        }
        if self.cover_pending.contains(url) {
            return None;
        }
        self.cover_pending.insert(url.to_string());
        // 找能访问该域名的书源/订阅源客户端；都没有就用裸客户端
        let fetcher = self
            .clients
            .values()
            .next()
            .map(|c| c.fetcher())
            .unwrap_or_else(|| std::sync::Arc::new(crate::net::Fetcher::default()));
        let tx = self.img_tx.clone();
        let url = url.to_string();
        std::thread::spawn(move || {
            let bytes = fetcher.get_bytes(&url);
            let img = image::load_from_memory(&bytes)
                .map(|i| {
                    let rgba = i.to_rgba8();
                    egui::ColorImage::from_rgba_unmultiplied(
                        [rgba.width() as usize, rgba.height() as usize],
                        rgba.as_raw(),
                    )
                })
                .ok();
            if let Some(img) = img {
                let _ = tx.send((url, img));
            }
        });
        ctx.request_repaint();
        None
    }

    pub fn poll_covers(&mut self, ctx: &egui::Context) {
        let mut got = false;
        while let Ok((url, img)) = self.img_rx.try_recv() {
            got = true;
            let handle = ctx.load_texture(
                format!("cover:{url}"),
                img,
                egui::TextureOptions::LINEAR,
            );
            self.covers.insert(url, handle);
        }
        if got {
            ctx.request_repaint();
        }
    }
}
