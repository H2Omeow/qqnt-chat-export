//! egui GUI (eframe). Everything heavy runs on worker threads; UI stays responsive.

use crate::dbmod::{self, Chat};
use crate::export;
use crate::keyfind;
use crate::model::{Msg, Stats};
use eframe::egui;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

#[derive(Debug)]
enum Evt {
    Log(String),
    Chats(Vec<Chat>),
    Prepared(PathBuf),
    Loaded(Vec<Msg>, Stats),
    Key([u8; 16]),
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
    search: String,
    messages: Vec<Msg>,
    filtered: Vec<usize>,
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
        let db_dir = dbmod::detect_nt_db()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        Self {
            db_dir,
            work_dir: cache.join("qqnt-desktop/work").display().to_string(),
            key_path: home.join(".qqnt-key").display().to_string(),
            export_dir: home.join("qqnt-export").display().to_string(),
            key: None,
            chats: Vec::new(),
            group_idx: None,
            start_date: start,
            search: String::new(),
            messages: Vec::new(),
            filtered: Vec::new(),
            filter_dirty: true,
            stats: None,
            plain: None,
            status: "就绪：确认数据目录后点击「准备数据」".into(),
            log: Vec::new(),
            busy: false,
            tx,
            rx,
            auto_prepare: false,
            auto_load: true,
        }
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
        let db_dir = PathBuf::from(self.db_dir.trim());
        if !db_dir.is_dir() {
            self.status = format!("数据目录不存在: {}", db_dir.display());
            return;
        }
        if let Some(free) = free_bytes(&work_dir_path(&self.work_dir)) {
            if free < 5 * GB {
                self.status = format!(
                    "磁盘剩余 {}，至少需要 5 GB 临时空间（快照+解密副本），请先清理磁盘",
                    crate::export::human_bytes(free)
                );
                return;
            }
        }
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
                let snap = dbmod::snapshot(&db_dir, &work, &mut log)?;
                let key = keyfind::resolve_key(
                    if key_file.exists() { Some(&key_file) } else { None },
                    Some(&snap.settings),
                    &mut log,
                )?;
                let _ = tx.send(Evt::Key(key));
                let (nt_plain, gi_plain, profile_plain) =
                    dbmod::decrypt_all(&snap, &work, &key, &mut log)?;
                let chats = dbmod::load_chats(&nt_plain, &gi_plain, &profile_plain)?;
                Ok((nt_plain, chats, key))
            })();
            match result {
                Ok((plain, chats, key)) => {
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
        let Some(start_ts) = parse_day_start(&self.start_date) else {
            self.status = "起始日期格式应为 YYYY-MM-DD".into();
            return;
        };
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
        let Some(stats) = self.stats.clone() else { return };
        let Some(idx) = self.group_idx else { return };
        let chat = self.chats[idx].clone();
        let group = chat.id;
        let name = chat.name.clone();
        let dir = PathBuf::from(self.export_dir.trim());
        let msgs = self.messages.clone();
        let tx = self.tx.clone();
        self.busy = true;
        self.status = "导出中…".into();
        std::thread::spawn(move || {
            let r = (|| -> Result<PathBuf, String> {
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let safe = format!("{}_{}", group, sanitize(&name));
                let base = dir.join(safe);
                export::write_txt(&msgs, &base.with_extension("txt"))?;
                export::write_json(&msgs, &base.with_extension("json"))?;
                export::write_html(&msgs, &base.with_extension("html"), &name, &stats, group)?;
                export::write_stats(&stats, &base.with_extension("stats.json"))?;
                Ok(dir)
            })();
            match r {
                Ok(p) => {
                    let _ = tx.send(Evt::Exported(p));
                }
                Err(e) => {
                    let _ = tx.send(Evt::Err(e));
                }
            }
            let _ = tx.send(Evt::Done);
        });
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
                    if self.group_idx.is_none() && !self.chats.is_empty() {
                        self.group_idx = Some(0);
                    }
                }
                Evt::Prepared(p) => {
                    self.plain = Some(p);
                    self.status = format!(
                        "数据就绪：{} 个会话。选择群/好友和起始日期后点「加载消息」",
                        self.chats.len()
                    );
                    if self.auto_load && self.group_idx.is_some() {
                        self.auto_load = false;
                        self.start_load();
                    }
                }
                Evt::Loaded(msgs, stats) => {
                    self.messages = msgs;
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
                    ctx.request_repaint();
                }
            }
        }
    }

    fn apply_filter(&mut self) {
        let q = self.search.trim().to_lowercase();
        self.filtered = if q.is_empty() {
            (0..self.messages.len()).collect()
        } else {
            self.messages
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    m.display_text().to_lowercase().contains(&q)
                        || m.sender_label().to_lowercase().contains(&q)
                })
                .map(|(i, _)| i)
                .collect()
        };
        self.filter_dirty = false;
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.heading("QQNT 聊天记录导出器");
            ui.add_space(12.0);
            if ui.button("检测 QQ 数据目录").clicked() {
                let cands = dbmod::candidate_dirs();
                if let Some(first) = cands.first() {
                    self.db_dir = first.display().to_string();
                }
                self.push_log(format!("候选目录: {:?}", cands));
            }
            ui.label("数据目录:");
            ui.add(
                egui::TextEdit::singleline(&mut self.db_dir)
                    .desired_width(if ui.available_width() > 640.0 { 420.0 } else { 260.0 }),
            );
            if ui.add_sized([96.0, 22.0], egui::Button::new("准备数据")).clicked() {
                self.start_prepare();
            }
            if self.busy {
                ui.spinner();
            }
        });
        ui.add_space(4.0);
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("群 / 好友");
        ui.label(format!("（{} 个）", self.chats.len()));
        ui.separator();
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for (i, c) in self.chats.iter().enumerate() {
                    let selected = self.group_idx == Some(i);
                    let label = c.label();
                    if ui.selectable_label(selected, label).clicked() {
                        self.group_idx = Some(i);
                    }
                }
            });
        ui.separator();
        ui.label("起始日期（含当天）:");
        ui.add(egui::TextEdit::singleline(&mut self.start_date).desired_width(120.0));
        ui.horizontal(|ui| {
            if ui.button("最近7天").clicked() {
                self.start_date = (chrono::Local::now().date_naive() - chrono::Duration::days(7))
                    .format("%Y-%m-%d")
                    .to_string();
            }
            if ui.button("最近30天").clicked() {
                self.start_date = (chrono::Local::now().date_naive() - chrono::Duration::days(30))
                    .format("%Y-%m-%d")
                    .to_string();
            }
        });
        ui.add_space(6.0);
        if ui.add_sized([ui.available_width(), 24.0], egui::Button::new("加载消息")).clicked() {
            self.start_load();
        }
        ui.separator();
        if let Some(stats) = &self.stats {
            ui.label(format!("共 {} 条 · {} 人 · {} 天", stats.total, stats.senders, stats.days.len()));
            ui.collapsing("每日统计", |ui| {
                for (d, c) in &stats.days {
                    ui.label(format!("{}: {}", d, c));
                }
            });
            ui.collapsing("类型统计", |ui| {
                for (k, c) in &stats.kinds {
                    ui.label(format!("{}: {}", k, c));
                }
            });
            ui.collapsing("发言排行", |ui| {
                for (n, c) in &stats.top {
                    ui.label(format!("{}: {}", n, c));
                }
            });
        }
        ui.separator();
        ui.label("导出目录:");
        ui.add(
            egui::TextEdit::singleline(&mut self.export_dir)
                .desired_width(f32::max(160.0, ui.available_width() - 8.0)),
        );
        ui.add_space(2.0);
        if ui
            .add_sized([ui.available_width(), 24.0], egui::Button::new("导出 TXT / JSON / HTML"))
            .clicked()
        {
            self.start_export();
        }
        ui.add_space(4.0);
        if ui
            .add_sized([ui.available_width(), 24.0], egui::Button::new("清理临时文件（解密副本）"))
            .clicked()
        {
            let work = PathBuf::from(self.work_dir.trim());
            let mut freed = 0u64;
            for name in [
                "nt_msg.clear.db", "nt_msg.plain.db",
                "group_info.clear.db", "group_info.plain.db",
                "profile_info.clear.db", "profile_info.plain.db",
                "settings.clear.db", "nt_msg.db-wal", "nt_msg.raw-wal",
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
            self.status = format!("已清理临时文件，释放 {}", crate::export::human_bytes(freed));
        }
        if let Some(free) = free_bytes(&PathBuf::from(self.work_dir.trim())) {
            ui.label(
                egui::RichText::new(format!("临时目录剩余空间：{}", crate::export::human_bytes(free)))
                    .small()
                    .weak(),
            );
        }
        ui.separator();
        ui.label(format!("密钥: {}", if self.key.is_some() { "已就绪" } else { "未提取" }));
        ui.label(format!("工作目录: {}", self.work_dir));
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("搜索:");
            ui.add(egui::TextEdit::singleline(&mut self.search).desired_width(320.0).hint_text("内容或昵称"));
            ui.label(format!("{} / {}", self.filtered.len(), self.messages.len()));
        });
        ui.separator();
        if self.filter_dirty {
            self.apply_filter();
        }
        let row_h = 26.0;
        let total = self.filtered.len();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, row_h, total, |ui, range| {
                for idx in range {
                    let Some(&mi) = self.filtered.get(idx) else { continue };
                    let m = &self.messages[mi];
                    ui.horizontal(|ui| {
                        ui.monospace(m.time());
                        ui.add_space(4.0);
                        let who = m.sender_label();
                        let color = if m.dir == 1 || m.dir == 2 {
                            egui::Color32::from_rgb(120, 180, 255)
                        } else if m.parts.iter().all(|p| p.kind == "system") {
                            egui::Color32::GRAY
                        } else {
                            egui::Color32::from_rgb(160, 220, 160)
                        };
                        ui.colored_label(color, egui::RichText::new(who).strong());
                        ui.label(":");
                        ui.label(m.display_text());
                    });
                }
            });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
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
            .with_title(format!("QQNT 聊天记录导出器 v{}", env!("CARGO_PKG_VERSION"))),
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
        let Ok(data) = std::fs::read(&cand) else { continue };
        let ttf = if data.starts_with(b"ttcf") {
            match ttc_first_face(&data) {
                Some(t) => t,
                None => continue,
            }
        } else {
            data
        };
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert("cjk".to_owned(), std::sync::Arc::new(egui::FontData::from_owned(ttf)));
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
        out.extend(std::iter::repeat(0u8).take(pad));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn ttc_extraction_keeps_sfnt_version() {
        let path = "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc";
        let Ok(data) = std::fs::read(path) else { return };
        let ttf = super::ttc_first_face(&data).expect("first face");
        let off = u32::from_be_bytes(data[12..16].try_into().unwrap()) as usize;
        assert_eq!(&ttf[..4], &data[off..off + 4]);
        assert!(&ttf[4..6] != [0u8, 0u8]);
    }
}

const GB: u64 = 1024 * 1024 * 1024;

fn work_dir_path(s: &str) -> PathBuf {
    PathBuf::from(s.trim())
}

/// Free bytes on the filesystem holding `path` (Linux; None elsewhere).
fn free_bytes(path: &std::path::Path) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let p = if path.exists() { path.to_path_buf() } else { path.parent()?.to_path_buf() };
        let out = std::process::Command::new("df")
            .arg("-B1")
            .arg("--output=avail")
            .arg(p)
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        text.lines().nth(1)?.trim().parse::<u64>().ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        None
    }
}
