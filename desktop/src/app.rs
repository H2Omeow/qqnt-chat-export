//! egui GUI (eframe). Everything heavy runs on worker threads; UI stays responsive.

use crate::dbmod::{self, Chat};
use crate::export;
use crate::keyfind;
use crate::media::MediaIndex;
use crate::model::{Msg, Part, Stats};
use crate::state;
use eframe::egui;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

#[derive(Debug)]
enum Evt {
    Log(String),
    Chats(Vec<Chat>),
    Prepared(PathBuf),
    Loaded(Vec<Msg>, Stats),
    Key([u8; 16]),
    NtData(PathBuf),
    Exported(PathBuf),
    Err(String),
    Done,
}

pub struct App {
    db_dir: String,
    work_dir: String,
    key_path: String,
    export_dir: String,
    key: Option<[u8; 16]>,
    chats: Vec<Chat>,
    group_idx: Option<usize>,
    start_date: String,
    end_date: String,
    search: String,
    messages: Vec<Msg>,
    filtered: Vec<usize>,
    /// Lowercased display text per message, so typing in the search box does
    /// not re-render every message on each keystroke.
    search_text: Vec<String>,
    filter_dirty: bool,
    stats: Option<Stats>,
    plain: Option<PathBuf>,
    status: String,
    log: Vec<String>,
    busy: bool,
    tx: Sender<Evt>,
    rx: Receiver<Evt>,
    auto_prepare: bool,
    auto_load: bool,
    nt_data: Option<PathBuf>,
    media: Option<MediaIndex>,
    selected: Option<usize>,
    textures: HashMap<PathBuf, egui::TextureHandle>,
    export_filtered: bool,
    incremental: bool,
    ft_text: bool,
    ft_image: bool,
    ft_media: bool,
    ft_file: bool,
    ft_system: bool,
    ft_other: bool,
    regex_mode: bool,
    re: Option<regex::Regex>,
    lang_en: bool,
    cleanup_on_exit: bool,
    demo: bool,
    cand_pos: usize,
}

fn env_flag(name: &str, default: bool) -> bool {
    std::env::var(name).map(|v| v == "1").unwrap_or(default)
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        let (tx, rx) = channel();
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let cache = dirs::cache_dir().unwrap_or_else(|| home.join(".cache"));
        let start = (chrono::Local::now().date_naive() - chrono::Duration::days(7))
            .format("%Y-%m-%d")
            .to_string();
        let saved = state::load();
        let db_dir = dbmod::detect_nt_db()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| saved.db_dir.clone());
        let demo = env_flag("QQNT_DEMO", false);
        let (chats, messages) = if demo {
            demo_data()
        } else {
            (Vec::new(), Vec::new())
        };
        let mut app = Self {
            demo,
            cand_pos: 0,
            chats,
            messages,
            db_dir,
            work_dir: if saved.work_dir.is_empty() {
                cache.join("qqnt-desktop/work").display().to_string()
            } else {
                saved.work_dir.clone()
            },
            key_path: home.join(".qqnt-key").display().to_string(),
            export_dir: home.join("qqnt-export").display().to_string(),
            key: None,
            group_idx: if demo { Some(0) } else { None },
            start_date: start,
            end_date: String::new(),
            search: std::env::var("QQNT_AUTO_SEARCH").unwrap_or_default(),
            filtered: Vec::new(),
            search_text: Vec::new(),
            filter_dirty: true,
            stats: None,
            plain: None,
            status: "就绪：确认数据目录后点击「准备数据」".into(),
            log: Vec::new(),
            busy: false,
            tx,
            rx,
            auto_prepare: env_flag("QQNT_AUTO_PREPARE", false),
            auto_load: env_flag("QQNT_AUTO_LOAD", true),
            nt_data: None,
            media: None,
            selected: None,
            textures: HashMap::new(),
            export_filtered: false,
            incremental: false,
            ft_text: true,
            ft_image: true,
            ft_media: true,
            ft_file: true,
            ft_system: true,
            ft_other: true,
            regex_mode: false,
            re: None,
            lang_en: false,
            cleanup_on_exit: false,
        };
        if demo {
            app.plain = Some(PathBuf::from("demo"));
            app.status = "演示模式：合成数据，无需解密".into();
            app.filter_dirty = true;
            app.apply_filter();
            app.stats = Some(Stats::from(&app.messages));
            app.log.push("demo mode: synthetic chats loaded".into());
        }
        app
    }

    fn push_log(&mut self, s: String) {
        self.log.push(s);
        if self.log.len() > 200 {
            self.log.drain(..100);
        }
    }

    fn start_prepare(&mut self) {
        if self.busy {
            return;
        }
        state::save_prefs(&self.db_dir, &self.work_dir);
        let db_dir = PathBuf::from(self.db_dir.trim());
        if !db_dir.is_dir() {
            self.status = format!("数据目录不存在: {}", db_dir.display());
            return;
        }
        // Streaming decryption writes only the plaintext databases, so the peak
        // usage is roughly the encrypted size plus a small safety margin.
        let total = dbmod::data_size(&db_dir);
        let need = total
            .saturating_add(total / 10)
            .saturating_add(256 * 1024 * 1024);
        if let Some(free) = dbmod::free_bytes(&work_dir_path(&self.work_dir)) {
            if free < need {
                self.status = format!(
                    "磁盘剩余 {}，按当前数据库大小（{}）预计需要约 {} 临时空间，请先清理磁盘",
                    crate::export::human_bytes(free),
                    crate::export::human_bytes(total),
                    crate::export::human_bytes(need)
                );
                return;
            }
        }
        self.push_log(format!(
            "数据目录共 {}，预计临时占用约 {}（流式解密，不生成额外加密副本）",
            crate::export::human_bytes(total),
            crate::export::human_bytes(need)
        ));
        self.busy = true;
        self.status = "准备中：冻结快照 → 取密钥 → 解密（大库可能需要几分钟）".into();
        let work = PathBuf::from(self.work_dir.trim());
        let key_file = PathBuf::from(self.key_path.trim());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut log = |s: String| {
                let _ = tx.send(Evt::Log(s));
            };
            let result = (|| -> Result<(PathBuf, Vec<Chat>, [u8; 16]), String> {
                let settings_clear = dbmod::strip_settings(&db_dir, &work)?;
                let key = keyfind::resolve_key(
                    if key_file.exists() {
                        Some(&key_file)
                    } else {
                        None
                    },
                    Some(&settings_clear),
                    &mut log,
                )?;
                let _ = tx.send(Evt::Key(key));
                let (nt_plain, gi_plain, profile_plain) =
                    dbmod::decrypt_direct(&db_dir, &work, &key, &mut log)?;
                let chats = dbmod::load_chats(&nt_plain, &gi_plain, &profile_plain)?;
                Ok((nt_plain, chats, key))
            })();
            match result {
                Ok((plain, chats, key)) => {
                    if let Some(parent) = db_dir.parent() {
                        let nt_data = parent.join("nt_data");
                        if nt_data.is_dir() {
                            let _ = tx.send(Evt::NtData(nt_data));
                        }
                    }
                    let _ = tx.send(Evt::Chats(chats));
                    let _ = tx.send(Evt::Key(key));
                    let _ = tx.send(Evt::Prepared(plain));
                }
                Err(e) => {
                    let _ = tx.send(Evt::Err(e));
                }
            }
            let _ = tx.send(Evt::Done);
        });
    }

    fn start_load(&mut self) {
        if self.busy {
            return;
        }
        let Some(plain) = self.plain.clone() else {
            self.status = "请先点击「准备数据」".into();
            return;
        };
        let Some(idx) = self.group_idx else {
            self.status = "请先选择一个群或好友".into();
            return;
        };
        let chat = self.chats[idx].clone();
        let Some(mut start_ts) = parse_day_start(&self.start_date) else {
            self.status = "起始日期格式应为 YYYY-MM-DD".into();
            return;
        };
        let kind_tag = chat_kind_tag(&chat);
        if self.incremental {
            if let Some(last) = state::load()
                .chats
                .get(&state::key(kind_tag, chat.id))
                .copied()
            {
                start_ts = start_ts.max(last + 1);
                self.push_log(format!("增量：从上次导出位置之后开始（ts {}）", start_ts));
            }
        }
        self.busy = true;
        self.status = "加载消息中…".into();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut log = |s: String| {
                let _ = tx.send(Evt::Log(s));
            };
            match dbmod::load_messages(&plain, &chat, start_ts, &mut log) {
                Ok(msgs) => {
                    let stats = Stats::from(&msgs);
                    let _ = tx.send(Evt::Loaded(msgs, stats));
                }
                Err(e) => {
                    let _ = tx.send(Evt::Err(e));
                }
            }
            let _ = tx.send(Evt::Done);
        });
    }

    fn start_export(&mut self) {
        if self.busy {
            return;
        }
        if self.messages.is_empty() {
            self.status = "没有可导出的消息".into();
            return;
        }
        let Some(idx) = self.group_idx else { return };
        let chat = self.chats[idx].clone();
        let group = chat.id;
        let name = chat.name.clone();
        let kind_tag = chat_kind_tag(&chat).to_string();
        let dir = PathBuf::from(self.export_dir.trim());
        let mut msgs = self.messages.clone();
        if self.export_filtered
            && !self.filtered.is_empty()
            && self.filtered.len() < self.messages.len()
        {
            msgs = self
                .filtered
                .iter()
                .filter_map(|&i| self.messages.get(i).cloned())
                .collect();
        }
        let stats = Stats::from(&msgs);
        let nt_data = self.nt_data.clone();
        let tx = self.tx.clone();
        self.busy = true;
        self.status = format!("导出中（{} 条）…", msgs.len());
        std::thread::spawn(move || {
            let r = (|| -> Result<(PathBuf, usize, usize), String> {
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let mut copied = 0;
                let mut missing = 0;
                if let Some(nt_data) = &nt_data {
                    let index = MediaIndex::scan(nt_data);
                    if !index.is_empty() {
                        let (c, m) = crate::media::attach(&mut msgs, &index, &dir);
                        copied = c;
                        missing = m;
                    }
                }
                let safe = format!("{}_{}", group, sanitize(&name));
                let base = dir.join(safe);
                export::write_txt(&msgs, &base.with_extension("txt"))?;
                export::write_json(&msgs, &base.with_extension("json"))?;
                export::write_html(&msgs, &base.with_extension("html"), &name, &stats, group)?;
                export::write_stats(&stats, &base.with_extension("stats.json"))?;
                if let Some(last) = msgs.iter().map(|m| m.ts).max() {
                    state::mark(&kind_tag, group, last);
                }
                Ok((dir, copied, missing))
            })();
            match r {
                Ok((p, copied, missing)) => {
                    let _ = tx.send(Evt::Log(format!(
                        "媒体：已复制 {} 个，本地缺失 {} 个（缺失的只显示文件名）",
                        copied, missing
                    )));
                    let _ = tx.send(Evt::Exported(p));
                }
                Err(e) => {
                    let _ = tx.send(Evt::Err(e));
                }
            }
            let _ = tx.send(Evt::Done);
        });
    }

    fn cleanup_temps(&mut self) -> u64 {
        let work = PathBuf::from(self.work_dir.trim());
        let mut freed = 0u64;
        for name in [
            "nt_msg.clear.db",
            "nt_msg.plain.db",
            "group_info.clear.db",
            "group_info.plain.db",
            "profile_info.clear.db",
            "profile_info.plain.db",
            "settings.clear.db",
            "nt_msg.db-wal",
            "nt_msg.raw-wal",
        ] {
            let p = work.join(name);
            if let Ok(m) = std::fs::metadata(&p) {
                freed += m.len();
            }
            let _ = std::fs::remove_file(&p);
        }
        self.plain = None;
        self.messages.clear();
        self.filtered.clear();
        self.stats = None;
        freed
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(evt) = self.rx.try_recv() {
            match evt {
                Evt::Log(s) => {
                    self.push_log(s);
                    ctx.request_repaint();
                }
                Evt::Chats(c) => {
                    self.chats = c;
                    if let Ok(want) = std::env::var("QQNT_AUTO_CHAT") {
                        if let Ok(id) = want.parse::<i64>() {
                            if let Some(pos) = self.chats.iter().position(|c| c.id == id) {
                                self.group_idx = Some(pos);
                            }
                        }
                    }
                    if self.group_idx.is_none() {
                        let st = state::load();
                        if !st.last_chat.is_empty() {
                            if let Some(pos) = self
                                .chats
                                .iter()
                                .position(|c| state::key(chat_kind_tag(c), c.id) == st.last_chat)
                            {
                                self.group_idx = Some(pos);
                            }
                        }
                    }
                    if self.group_idx.is_none() && !self.chats.is_empty() {
                        self.group_idx = Some(0);
                    }
                }
                Evt::NtData(p) => {
                    self.media = Some(MediaIndex::scan(&p));
                    self.push_log(format!(
                        "媒体索引: {} 个本地文件",
                        self.media.as_ref().map(|m| m.len()).unwrap_or(0)
                    ));
                    self.nt_data = Some(p);
                    self.textures.clear();
                }
                Evt::Prepared(p) => {
                    self.plain = Some(p);
                    self.status = format!(
                        "数据就绪：{} 个会话。选择群/好友和起始日期后点「加载消息」",
                        self.chats.len()
                    );
                }
                Evt::Loaded(msgs, stats) => {
                    self.messages = msgs;
                    self.search_text = self
                        .messages
                        .iter()
                        .map(|m| m.display_text().to_lowercase())
                        .collect();
                    self.stats = Some(stats);
                    self.filter_dirty = true;
                    self.status = format!("已加载 {} 条消息", self.messages.len());
                }
                Evt::Key(k) => {
                    self.key = Some(k);
                }
                Evt::Exported(p) => {
                    self.status = format!("已导出到 {}", p.display());
                }
                Evt::Err(e) => {
                    self.push_log(format!("错误: {}", e));
                    self.status = format!("失败：{}", e);
                }
                Evt::Done => {
                    self.busy = false;
                    if self.auto_load && self.plain.is_some() && self.group_idx.is_some() {
                        self.auto_load = false;
                        self.start_load();
                    }
                    ctx.request_repaint();
                }
            }
        }
    }

    fn apply_filter(&mut self) {
        let q = self.search.trim().to_lowercase();
        if self.regex_mode && !q.is_empty() {
            self.re = regex::Regex::new(&q).ok();
        } else {
            self.re = None;
        }
        let end_ts = parse_day_start(&self.end_date).map(|t| t + 86_400);
        let (ft, fi, fm, ff, fs, fo) = (
            self.ft_text,
            self.ft_image,
            self.ft_media,
            self.ft_file,
            self.ft_system,
            self.ft_other,
        );
        let re = self.re.clone();
        let hits: Vec<usize> = self
            .messages
            .iter()
            .enumerate()
            .filter(|(i, m)| {
                if let Some(e) = end_ts {
                    if m.ts >= e {
                        return false;
                    }
                }
                if !m.parts.iter().any(|p| {
                    (ft && matches!(
                        p.kind.as_str(),
                        "text" | "reply" | "forward" | "forward_old"
                    )) || (fi && matches!(p.kind.as_str(), "image" | "sticker" | "face"))
                        || (fm && matches!(p.kind.as_str(), "voice" | "video"))
                        || (ff && p.kind == "file")
                        || (fs && p.kind == "system")
                        || (fo
                            && matches!(
                                p.kind.as_str(),
                                "other" | "card" | "gamecard" | "redpacket"
                            ))
                }) {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                let who = m.sender_label();
                match &re {
                    Some(re) => {
                        let text = m.display_text();
                        re.is_match(&text) || re.is_match(&who)
                    }
                    None => {
                        self.search_text
                            .get(*i)
                            .map(|t| t.contains(&q))
                            .unwrap_or(false)
                            || who.to_lowercase().contains(&q)
                    }
                }
            })
            .map(|(i, _)| i)
            .collect();
        self.filtered = hits;
        self.filter_dirty = false;
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let en = self.lang_en;
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.heading(tr(en, "QQNT 聊天记录导出器", "QQNT Chat Exporter"));
            if self.demo {
                ui.label(
                    egui::RichText::new(tr(en, "演示模式", "DEMO"))
                        .color(egui::Color32::from_rgb(240, 170, 60)),
                );
            }
            ui.add_space(12.0);
            if ui
                .button(tr(en, "检测 QQ 数据目录", "Detect QQ dir"))
                .clicked()
            {
                let cands = dbmod::candidate_dirs();
                if !cands.is_empty() {
                    self.cand_pos = (self.cand_pos + 1) % cands.len();
                    self.db_dir = cands[self.cand_pos].display().to_string();
                    self.push_log(format!(
                        "候选目录 {}/{}: {}",
                        self.cand_pos + 1,
                        cands.len(),
                        self.db_dir
                    ));
                } else {
                    self.push_log("没有找到 QQ 数据目录".into());
                }
            }
            ui.label(tr(en, "数据目录:", "DB dir:"));
            ui.add(egui::TextEdit::singleline(&mut self.db_dir).desired_width(
                if ui.available_width() > 640.0 {
                    420.0
                } else {
                    260.0
                },
            ));
            if !self.demo
                && ui
                    .add_sized(
                        [96.0, 22.0],
                        egui::Button::new(tr(en, "准备数据", "Prepare")),
                    )
                    .clicked()
            {
                self.start_prepare();
            }
            if self.busy {
                ui.spinner();
            }
        });
        ui.add_space(4.0);
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        let en = self.lang_en;
        let mut changed = false;
        ui.heading(tr(en, "群 / 好友", "Chats"));
        ui.label(format!("({} {})", self.chats.len(), tr(en, "个", "chats")));
        ui.separator();
        egui::ScrollArea::vertical()
            .max_height(190.0)
            .show(ui, |ui| {
                for (i, c) in self.chats.iter().enumerate() {
                    let selected = self.group_idx == Some(i);
                    let (rect, resp) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 42.0),
                        egui::Sense::click(),
                    );
                    if resp.clicked() {
                        self.group_idx = Some(i);
                        if let Some(c) = self.chats.get(i) {
                            state::remember_chat(chat_kind_tag(c), c.id);
                        }
                    }
                    let bg = if selected {
                        ui.visuals().selection.bg_fill
                    } else if resp.hovered() {
                        ui.visuals().widgets.hovered.bg_fill
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                    ui.painter().rect_filled(rect, 4.0, bg);
                    // round avatar with the first character of the name
                    let ac = egui::pos2(rect.left() + 18.0, rect.center().y);
                    let color = avatar_color(&c.name);
                    ui.painter().circle_filled(ac, 13.0, color);
                    ui.painter().text(
                        ac,
                        egui::Align2::CENTER_CENTER,
                        first_char(&c.name),
                        egui::FontId::proportional(13.0),
                        egui::Color32::WHITE,
                    );
                    let x = rect.left() + 36.0;
                    let title = format!("{} {}", c.kind_tag(), clip(&c.name, 22));
                    ui.painter().text(
                        egui::pos2(x, rect.top() + 5.0),
                        egui::Align2::LEFT_TOP,
                        title,
                        egui::FontId::proportional(14.0),
                        ui.visuals().strong_text_color(),
                    );
                    ui.painter().text(
                        egui::pos2(x, rect.top() + 23.0),
                        egui::Align2::LEFT_TOP,
                        clip(&c.last_text, 30),
                        egui::FontId::proportional(11.0),
                        ui.visuals().weak_text_color(),
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                }
            });
        ui.separator();
        ui.label(tr(en, "起始日期（含当天）:", "Start date:"));
        let r = ui.add(egui::TextEdit::singleline(&mut self.start_date).desired_width(120.0));
        changed |= r.changed();
        ui.horizontal(|ui| {
            ui.label(tr(en, "结束日期（可空）:", "End date (opt):"));
            let r = ui.add(egui::TextEdit::singleline(&mut self.end_date).desired_width(110.0));
            changed |= r.changed();
        });
        ui.horizontal(|ui| {
            if ui.button(tr(en, "最近7天", "7d")).clicked() {
                self.start_date = (chrono::Local::now().date_naive() - chrono::Duration::days(7))
                    .format("%Y-%m-%d")
                    .to_string();
            }
            if ui.button(tr(en, "最近30天", "30d")).clicked() {
                self.start_date = (chrono::Local::now().date_naive() - chrono::Duration::days(30))
                    .format("%Y-%m-%d")
                    .to_string();
            }
        });
        ui.label(tr(en, "类型过滤:", "Types:"));
        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(&mut self.ft_text, tr(en, "文本", "text"))
                .changed();
            changed |= ui
                .checkbox(&mut self.ft_image, tr(en, "图片/表情", "image"))
                .changed();
            changed |= ui
                .checkbox(&mut self.ft_media, tr(en, "语音/视频", "av"))
                .changed();
            changed |= ui
                .checkbox(&mut self.ft_file, tr(en, "文件", "file"))
                .changed();
            changed |= ui
                .checkbox(&mut self.ft_system, tr(en, "系统", "system"))
                .changed();
            changed |= ui
                .checkbox(&mut self.ft_other, tr(en, "其它", "other"))
                .changed();
        });
        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(&mut self.regex_mode, tr(en, "正则", "regex"))
                .changed();
            changed |= ui
                .checkbox(&mut self.lang_en, tr(en, "English UI", "中文界面"))
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.cleanup_on_exit,
                    tr(en, "退出时清理", "clean on exit"),
                )
                .changed();
        });
        ui.horizontal(|ui| {
            changed |= ui
                .checkbox(
                    &mut self.incremental,
                    tr(en, "增量（接上次）", "incremental"),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.export_filtered,
                    tr(en, "只导出筛选结果", "export filtered only"),
                )
                .changed();
        });
        ui.add_space(6.0);
        if ui
            .add_sized(
                [ui.available_width(), 24.0],
                egui::Button::new(tr(en, "加载消息", "Load messages")),
            )
            .clicked()
        {
            self.start_load();
        }
        ui.separator();
        if let Some(stats) = &self.stats {
            ui.label(format!(
                "{} {} · {} {} · {} {}",
                stats.total,
                tr(en, "条", "msgs"),
                stats.senders,
                tr(en, "人", "people"),
                stats.days.len(),
                tr(en, "天", "days")
            ));
            if stats.unknown > 0 {
                ui.colored_label(
                    egui::Color32::from_rgb(224, 123, 57),
                    format!(
                        "{}: {}",
                        tr(en, "未能解析的消息段", "undecodable parts"),
                        stats.unknown
                    ),
                );
            }
            ui.collapsing(tr(en, "每日统计", "Per day"), |ui| {
                for (d, c) in &stats.days {
                    ui.label(format!("{}: {}", d, c));
                }
            });
            ui.collapsing(tr(en, "类型统计", "By type"), |ui| {
                for (k, c) in &stats.kinds {
                    ui.label(format!("{}: {}", k, c));
                }
            });
            ui.collapsing(tr(en, "发言排行", "Top senders"), |ui| {
                for (n, c) in &stats.top {
                    ui.label(format!("{}: {}", n, c));
                }
            });
        }
        ui.separator();
        ui.label(tr(en, "导出目录:", "Export to:"));
        ui.add(
            egui::TextEdit::singleline(&mut self.export_dir)
                .desired_width(f32::max(160.0, ui.available_width() - 8.0)),
        );
        ui.add_space(2.0);
        if ui
            .add_sized(
                [ui.available_width(), 24.0],
                egui::Button::new(tr(en, "导出 TXT / JSON / HTML", "Export TXT / JSON / HTML")),
            )
            .clicked()
        {
            self.start_export();
        }
        ui.add_space(4.0);
        if ui
            .add_sized(
                [ui.available_width(), 24.0],
                egui::Button::new(tr(en, "清理临时文件（解密副本）", "Clean temp files")),
            )
            .clicked()
        {
            let freed = self.cleanup_temps();
            self.status = format!("已清理临时文件，释放 {}", crate::export::human_bytes(freed));
        }
        if let Some(free) = dbmod::free_bytes(&PathBuf::from(self.work_dir.trim())) {
            ui.label(
                egui::RichText::new(format!(
                    "{}: {}",
                    tr(en, "临时目录剩余空间", "Free temp space"),
                    crate::export::human_bytes(free)
                ))
                .small()
                .weak(),
            );
        }
        ui.separator();
        ui.label(format!(
            "密钥: {}",
            if self.key.is_some() {
                "已就绪"
            } else {
                "未提取"
            }
        ));
        ui.label(format!("工作目录: {}", self.work_dir));
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        let en = self.lang_en;
        ui.horizontal(|ui| {
            ui.label(tr(en, "搜索:", "Search:"));
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .desired_width(320.0)
                    .hint_text(tr(en, "内容或昵称", "text or sender")),
            );
            if r.changed() {
                self.filter_dirty = true;
            }
            ui.label(format!("{} / {}", self.filtered.len(), self.messages.len()));
        });
        ui.separator();
        if self.filter_dirty {
            self.apply_filter();
        }
        struct Row {
            mi: usize,
            time: String,
            who: String,
            text: String,
            mine: bool,
            system: bool,
            thumbs: Vec<std::path::PathBuf>,
        }
        let mut rows: Vec<Row> = Vec::with_capacity(self.filtered.len());
        for &mi in &self.filtered {
            let Some(m) = self.messages.get(mi) else {
                continue;
            };
            let mut thumbs = Vec::new();
            for p in &m.parts {
                if p.kind != "image" {
                    continue;
                }
                if let Some(local) = &p.local {
                    let path = std::path::PathBuf::from(local);
                    if path.is_file() {
                        thumbs.push(path);
                        continue;
                    }
                }
                if let Some(md5) = &p.md5 {
                    if let Some(path) = self.media.as_ref().and_then(|i| i.resolve(md5)) {
                        thumbs.push(path);
                    }
                }
                if thumbs.len() >= 3 {
                    break;
                }
            }
            rows.push(Row {
                mi,
                time: m.time(),
                who: m.sender_label(),
                text: m.display_text(),
                mine: m.dir == 1 || m.dir == 2,
                system: m.parts.iter().all(|p| p.kind == "system"),
                thumbs,
            });
        }
        let mut clicked = self.selected;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for row in &rows {
                    let selected = self.selected == Some(row.mi);
                    let r = ui.horizontal(|ui| {
                        ui.monospace(&row.time);
                        ui.add_space(4.0);
                        let color = if row.mine {
                            egui::Color32::from_rgb(120, 180, 255)
                        } else if row.system {
                            egui::Color32::GRAY
                        } else {
                            egui::Color32::from_rgb(160, 220, 160)
                        };
                        ui.colored_label(color, egui::RichText::new(&row.who).strong());
                        ui.label(":");
                        ui.label(&row.text);
                    });
                    if !row.thumbs.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            for path in &row.thumbs {
                                self.thumbnail(ui, path);
                            }
                        });
                    }
                    if r.response.interact(egui::Sense::click()).clicked() {
                        clicked = Some(row.mi);
                    }
                    if selected {
                        ui.painter().rect_stroke(
                            r.response.rect,
                            2.0,
                            egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(90, 130, 200)),
                            egui::StrokeKind::Inside,
                        );
                    }
                    ui.add_space(2.0);
                }
            });
        self.selected = clicked;
    }

    /// Draw a small lazily-loaded thumbnail for `path`.
    fn thumbnail(&mut self, ui: &mut egui::Ui, path: &std::path::Path) {
        if let Some(tex) = self.textures.get(path) {
            let s = tex.size_vec2();
            let scale = (110.0 / s.y).min(1.0);
            ui.add(egui::Image::new((tex.id(), s * scale)));
            return;
        }
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let Ok(img) = image::load_from_memory(&bytes) else {
            return;
        };
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let color =
            egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw());
        let tex = ui.ctx().load_texture(
            path.display().to_string(),
            color,
            egui::TextureOptions::LINEAR,
        );
        let s = tex.size_vec2();
        let scale = (110.0 / s.y).min(1.0);
        ui.add(egui::Image::new((tex.id(), s * scale)));
        self.textures.insert(path.to_path_buf(), tex);
    }
}

impl App {
    fn inspector(&mut self, ui: &mut egui::Ui) {
        let en = self.lang_en;
        ui.horizontal(|ui| {
            ui.heading(tr(en, "消息详情", "Message"));
            if ui.small_button("关闭").clicked() {
                self.selected = None;
            }
        });
        ui.separator();
        let Some(sel) = self.selected else { return };
        let Some(m) = self.messages.get(sel).cloned() else {
            self.selected = None;
            return;
        };
        ui.label(format!("{} {}", m.day(), m.time()));
        ui.label(egui::RichText::new(m.sender_label()).strong());
        ui.separator();
        for p in &m.parts {
            if p.kind == "image" {
                if let Some(md5) = &p.md5 {
                    self.show_image(ui, md5);
                }
                if let Some(name) = &p.name {
                    ui.label(egui::RichText::new(name).small().weak());
                }
            } else {
                ui.label(&p.text);
            }
            if let Some(rel) = &p.rel {
                ui.label(
                    egui::RichText::new(format!("已导出: {}", rel))
                        .small()
                        .weak(),
                );
            }
        }
    }

    fn show_image(&mut self, ui: &mut egui::Ui, md5: &str) {
        let Some(index) = &self.media else {
            ui.label("点击「准备数据」后可预览图片");
            return;
        };
        let Some(path) = index.resolve(md5) else {
            ui.label("本地未找到该图片（可能未下载）");
            return;
        };
        if let Some(t) = self.textures.get(&path) {
            ui.image(egui::load::SizedTexture::new(t.id(), t.size_vec2()));
            return;
        }
        match image::open(&path) {
            Ok(img) => {
                let img = img.thumbnail(520, 400);
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                let tex =
                    ui.ctx()
                        .load_texture(path.display().to_string(), color, Default::default());
                ui.image(egui::load::SizedTexture::new(tex.id(), tex.size_vec2()));
                self.textures.insert(path, tex);
            }
            Err(e) => {
                ui.label(format!("图片解码失败: {}", e));
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) && self.cleanup_on_exit {
            let freed = self.cleanup_temps();
            self.push_log(format!(
                "退出清理：释放 {}",
                crate::export::human_bytes(freed)
            ));
        }
        self.drain_events(ctx);
        if self.auto_prepare && !self.busy && self.chats.is_empty() {
            self.auto_prepare = false;
            self.start_prepare();
        }
        egui::TopBottomPanel::top("top").show(ctx, |ui| self.top_bar(ui));
        egui::TopBottomPanel::bottom("bottom").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&self.status).strong());
            });
            let start = self.log.len().saturating_sub(6);
            for line in &self.log[start..] {
                ui.label(egui::RichText::new(line).small().weak());
            }
        });
        egui::SidePanel::left("left")
            .resizable(true)
            .default_width(340.0)
            .width_range(300.0..=520.0)
            .show(ctx, |ui| self.side_panel(ui));
        if self.selected.is_some() {
            egui::SidePanel::right("inspector")
                .resizable(true)
                .default_width(340.0)
                .width_range(260.0..=600.0)
                .show(ctx, |ui| self.inspector(ui));
        }
        egui::CentralPanel::default().show(ctx, |ui| self.central(ui));
        if self.busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }
}

pub fn run() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([900.0, 560.0])
            .with_title(format!(
                "QQNT 聊天记录导出器 v{}",
                env!("CARGO_PKG_VERSION")
            )),
        ..Default::default()
    };
    eframe::run_native(
        "QQNT 聊天记录导出器",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}

fn parse_day_start(s: &str) -> Option<i64> {
    use chrono::TimeZone;
    let d = chrono::NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()?;
    let dt = d.and_hms_opt(0, 0, 0)?;
    Some(chrono::Local.from_local_datetime(&dt).single()?.timestamp())
}

fn tr(en: bool, zh: &'static str, en_s: &'static str) -> &'static str {
    if en {
        en_s
    } else {
        zh
    }
}

fn chat_kind_tag(c: &Chat) -> &'static str {
    match c.kind {
        dbmod::ChatKind::Group => "group",
        dbmod::ChatKind::Friend => "friend",
    }
}

fn sanitize(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() || c == '-' || c == '_' {
            out.push(c);
        } else if c.is_whitespace() {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push_str("group");
    }
    out
}

// ------------------------------------------------------------------- fonts

fn windir_font(name: &str) -> Option<String> {
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
    Some(format!("{dir}\\Fonts\\{name}"))
}

fn install_fonts(ctx: &egui::Context) {
    let candidates = [
        std::env::var("QQNT_GUI_FONT").ok(),
        Some("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc".to_string()),
        Some("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc".to_string()),
        Some("/usr/share/fonts/truetype/fonts-japanese-gothic.ttf".to_string()),
        windir_font("msyh.ttc"),
        windir_font("msyhbd.ttc"),
        windir_font("simhei.ttf"),
        windir_font("simsun.ttc"),
        windir_font("Deng.ttf"),
        Some("C:/Windows/Fonts/msyh.ttc".to_string()),
        Some("C:/Windows/Fonts/simhei.ttf".to_string()),
        Some("C:/Windows/Fonts/simsun.ttc".to_string()),
    ];
    for cand in candidates.into_iter().flatten() {
        let Ok(data) = std::fs::read(&cand) else {
            continue;
        };
        let ttf = if data.starts_with(b"ttcf") {
            match ttc_first_face(&data) {
                Some(t) => t,
                None => continue,
            }
        } else {
            data
        };
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "cjk".to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(ttf)),
        );
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "cjk".to_owned());
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push("cjk".to_owned());
        ctx.set_fonts(fonts);
        return;
    }
}

/// Extract the first face of a TTC collection into a standalone TTF.
fn ttc_first_face(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 16 || &data[..4] != b"ttcf" {
        return None;
    }
    let num_fonts = u32::from_be_bytes(data[8..12].try_into().ok()?) as usize;
    if num_fonts == 0 {
        return None;
    }
    let off = u32::from_be_bytes(data[12..16].try_into().ok()?) as usize;
    if off + 12 > data.len() {
        return None;
    }
    let version = data[off..off + 4].to_vec();
    let num_tables = u16::from_be_bytes(data[off + 4..off + 6].try_into().ok()?) as usize;
    if num_tables == 0 || (num_tables as u64) > 4096 {
        return None;
    }
    let mut records: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for i in 0..num_tables {
        let r = off + 12 + i * 16;
        if r + 16 > data.len() {
            return None;
        }
        let tag = data[r..r + 4].to_vec();
        let t_off = u32::from_be_bytes(data[r + 8..r + 12].try_into().ok()?) as usize;
        let t_len = u32::from_be_bytes(data[r + 12..r + 16].try_into().ok()?) as usize;
        if t_off + t_len > data.len() {
            return None;
        }
        records.push((tag, data[t_off..t_off + t_len].to_vec()));
    }
    let n = num_tables as u16;
    let mut max_pow: u16 = 1;
    while max_pow.saturating_mul(2) <= n {
        max_pow *= 2;
    }
    let search_range = max_pow * 16;
    let entry_selector = (max_pow.trailing_zeros()) as u16;
    let range_shift = n - search_range / 16;

    let mut out = Vec::new();
    out.extend_from_slice(&version);
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    let mut data_off = 12 + num_tables * 16;
    let mut offsets = Vec::with_capacity(num_tables);
    for (_, body) in &records {
        offsets.push(data_off as u32);
        data_off += body.len() + (4 - body.len() % 4) % 4;
    }
    for (i, (tag, body)) in records.iter().enumerate() {
        out.extend_from_slice(tag);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&offsets[i].to_be_bytes());
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    }
    for (_, body) in &records {
        out.extend_from_slice(body);
        let pad = (4 - body.len() % 4) % 4;
        out.extend(std::iter::repeat_n(0u8, pad));
    }
    Some(out)
}

fn work_dir_path(s: &str) -> PathBuf {
    PathBuf::from(s.trim())
}

/// Truncate a string to `n` characters (no ellipsis when shorter).
fn clip(s: &str, n: usize) -> String {
    let s = s.trim();
    let count = s.chars().count();
    if count <= n {
        s.to_string()
    } else {
        let cut: String = s.chars().take(n).collect();
        format!("{cut}…")
    }
}

fn first_char(s: &str) -> String {
    s.trim()
        .chars()
        .next()
        .map(|c| c.to_string())
        .unwrap_or_else(|| "?".to_string())
}

/// Deterministic pleasant colour derived from a name.
fn avatar_color(s: &str) -> egui::Color32 {
    const PALETTE: [egui::Color32; 8] = [
        egui::Color32::from_rgb(0x5b, 0x8d, 0xef),
        egui::Color32::from_rgb(0x8a, 0x6c, 0xe8),
        egui::Color32::from_rgb(0x2f, 0xa3, 0x8f),
        egui::Color32::from_rgb(0xd9, 0x7c, 0x2f),
        egui::Color32::from_rgb(0xc6, 0x53, 0x6f),
        egui::Color32::from_rgb(0x3f, 0x9a, 0xd1),
        egui::Color32::from_rgb(0x74, 0x9a, 0x3c),
        egui::Color32::from_rgb(0xb0, 0x5a, 0x9b),
    ];
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        hash = (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3);
    }
    PALETTE[(hash % PALETTE.len() as u64) as usize]
}

/// Synthetic chats/messages used by `QQNT_DEMO=1` so the UI can be
/// screenshotted or tried without touching any local QQ data.
fn demo_data() -> (Vec<Chat>, Vec<Msg>) {
    let now = chrono::Local::now();
    let day0 = now - chrono::Duration::days(2);
    let day1 = now - chrono::Duration::days(1);
    let image = make_demo_image();
    let text = |ts: i64, dir: i32, who: &str, s: &str| Msg {
        ts,
        dir,
        uid: String::new(),
        qq: String::new(),
        card: who.into(),
        nick: String::new(),
        seq: 0,
        reply_seq: 0,
        parts: vec![Part {
            kind: "text".into(),
            text: s.into(),
            ..Default::default()
        }],
    };
    let image_msg = |ts: i64, dir: i32, who: &str, name: &str| Msg {
        ts,
        dir,
        uid: String::new(),
        qq: String::new(),
        card: who.into(),
        nick: String::new(),
        seq: 0,
        reply_seq: 0,
        parts: vec![Part {
            kind: "image".into(),
            text: name.into(),
            name: Some(name.into()),
            local: image.as_ref().map(|p| p.display().to_string()),
            ..Default::default()
        }],
    };
    let t = |d: chrono::DateTime<chrono::Local>, h: u32, m: u32| {
        d.date_naive()
            .and_hms_opt(h, m, 0)
            .unwrap()
            .and_local_timezone(chrono::Local)
            .single()
            .unwrap()
            .timestamp()
    };
    let msgs = vec![
        text(t(day0, 19, 2), 0, "示例群友·小明", "晚上好，今晚开黑吗？"),
        text(t(day0, 19, 3), 1, "我", "可以，等我吃完饭"),
        image_msg(t(day0, 19, 40), 0, "示例群友·阿狸", "screenshot.png"),
        text(t(day0, 19, 41), 0, "示例群友·小明", "这图太真实了，笑死"),
        text(t(day0, 20, 5), 1, "我", "九点准时开，先睡一会儿"),
        text(t(day1, 0, 30), 0, "示例群友·小明", "人呢？都几点了"),
        text(t(day1, 0, 31), 0, "示例群友·阿狸", "来了来了，刚上线"),
        text(t(day1, 0, 32), 1, "我", "来了，开房吧"),
        text(t(day1, 21, 10), 0, "示例群友·阿狸", "今天这把打得漂亮"),
        text(t(day1, 21, 12), 1, "我", "明天继续"),
    ];
    let chats = vec![
        dbmod::Chat {
            id: 1000001,
            kind: dbmod::ChatKind::Group,
            name: "示例群 A".into(),
            count: msgs.len() as i64,
            last_ts: msgs.last().map(|m| m.ts).unwrap_or(0),
            last_text: msgs.last().map(|m| m.display_text()).unwrap_or_default(),
        },
        dbmod::Chat {
            id: 1000001,
            kind: dbmod::ChatKind::Friend,
            name: "示例好友·小红".into(),
            count: 1,
            last_ts: now.timestamp() - 3600,
            last_text: "在吗？".into(),
        },
    ];
    (chats, msgs)
}

fn make_demo_image() -> Option<PathBuf> {
    let dir = std::env::temp_dir().join("qqnt-demo");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("welcome.png");
    let img = image::RgbaImage::from_fn(320, 180, |x, y| {
        let r = (40 + x * 150 / 320) as u8;
        let g = (70 + y * 120 / 180) as u8;
        image::Rgba([r, g, 210, 255])
    });
    img.save(&path).ok()?;
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::parse_day_start;
    use chrono::TimeZone;

    #[test]
    fn parse_day_start_uses_local_midnight() {
        let ts = parse_day_start("2026-12-03").unwrap();
        let dt = chrono::Local.timestamp_opt(ts, 0).unwrap();
        assert_eq!(
            dt.format("%Y-%m-%d %H:%M:%S").to_string(),
            "2026-12-03 00:00:00"
        );
        assert!(parse_day_start("").is_none());
        assert!(parse_day_start("2026-13-01").is_none());
    }

    #[test]
    fn ttc_extraction_keeps_sfnt_version() {
        let path = "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc";
        let Ok(data) = std::fs::read(path) else {
            return;
        };
        let ttf = super::ttc_first_face(&data).expect("first face");
        let off = u32::from_be_bytes(data[12..16].try_into().unwrap()) as usize;
        assert_eq!(&ttf[..4], &data[off..off + 4]);
        assert!(ttf[4..6] != [0u8, 0u8]);
    }
}
