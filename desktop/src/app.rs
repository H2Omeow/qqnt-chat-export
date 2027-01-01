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
    Loaded(Vec<Msg>, Stats, Vec<dbmod::Member>),
    Key([u8; 16]),
    NtData(PathBuf),
    Exported(PathBuf),
    Err(String),
    GlobalHits(Vec<dbmod::SearchHit>),
    Update(String),
    Done,
}

/// Ask the GitHub releases API (via curl, no extra crate) for the newest tag.
/// Silent on any failure: offline users must not be bothered.
fn check_latest_version(current: &str) -> Option<String> {
    let out = std::process::Command::new("curl")
        .args([
            "--silent",
            "--max-time",
            "6",
            "-H",
            "User-Agent: qqnt-desktop",
            "https://api.github.com/repos/H2Omeow/qqnt-chat-export/releases/latest",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let body = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(&body).ok()?;
    let tag = v.get("tag_name")?.as_str()?.trim_start_matches('v');
    let num = |s: &str| -> Vec<u64> {
        s.split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect()
    };
    if num(tag) > num(current) {
        Some(tag.to_string())
    } else {
        None
    }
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
    members: Vec<dbmod::Member>,
    member_filter: Option<String>,
    member_search: String,
    global_query: String,
    global_hits: Vec<dbmod::SearchHit>,
    searching: bool,
    pending_focus: Option<(i64, i64)>,
    redact: bool,
    single_file: bool,
    pdf: bool,
    settings_open: bool,
    theme: u8,
    font_scale: f32,
    search_id: Option<egui::Id>,
    auto_global: Option<String>,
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
    viewer: Option<ImageViewer>,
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
    accounts: Vec<PathBuf>,
    latest: Option<String>,
    wordcloud_open: bool,
    cloud_pending: bool,
    cloud: Vec<crate::analysis::Placed>,
    /// Row index inside `filtered` to scroll to on the next frame.
    scroll_to_row: Option<usize>,
    /// Message index to select after the next filter run.
    pending_jump: Option<usize>,
    /// Currently highlighted search match (index into `filtered`).
    match_pos: usize,
    /// Test hook: jump to this day once the messages are loaded.
    auto_day: Option<String>,
}

fn env_flag(name: &str, default: bool) -> bool {
    std::env::var(name).map(|v| v == "1").unwrap_or(default)
}

/// Find http(s)/mailto/www URLs inside `text`.
fn link_ranges(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < text.len() {
        let rest = &text[i..];
        let lower = rest.to_ascii_lowercase();
        let is_link = lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("mailto:")
            || lower.starts_with("www.");
        let start = if is_link { Some(0) } else { None };
        match start {
            Some(_) => {
                let mut end = i;
                while end < text.len() {
                    let c = text[end..].chars().next().unwrap();
                    if c.is_whitespace() || matches!(c, '）' | '」' | '】' | '>' | '"') {
                        break;
                    }
                    end += c.len_utf8();
                }
                let mut e = end;
                while e > i {
                    let c = text[..e].chars().next_back().unwrap();
                    if matches!(
                        c,
                        '。' | '，' | '！' | '？' | ',' | '.' | '!' | '?' | ';' | ':' | ')' | '）'
                    ) {
                        e -= c.len_utf8();
                    } else {
                        break;
                    }
                }
                let url = text[i..e].to_string();
                if url.len() > 8 {
                    out.push((i, e, url));
                }
                i = e.max(i + 1);
            }
            None => {
                let mut n = i + 1;
                while n < text.len() && !text.is_char_boundary(n) {
                    n += 1;
                }
                i = n;
            }
        }
    }
    out
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let font_path = install_fonts(&cc.egui_ctx);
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
            accounts: dbmod::candidate_dirs(),
            latest: None,
            wordcloud_open: false,
            cloud_pending: false,
            cloud: Vec::new(),
            scroll_to_row: None,
            pending_jump: None,
            match_pos: 0,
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
            auto_day: std::env::var("QQNT_AUTO_DAY").ok(),
            stats: None,
            plain: None,
            members: Vec::new(),
            member_filter: None,
            member_search: String::new(),
            global_query: String::new(),
            global_hits: Vec::new(),
            searching: false,
            pending_focus: None,
            redact: false,
            single_file: false,
            pdf: false,
            settings_open: false,
            theme: saved.theme,
            font_scale: if saved.font_scale <= 0.0 {
                1.0
            } else {
                saved.font_scale
            },
            search_id: None,
            auto_global: std::env::var("QQNT_AUTO_GLOBAL").ok(),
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
            viewer: None,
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
        match &font_path {
            Some(path) => app.log.push(format!("已加载中文字体：{path}")),
            None => app.log.push(
                "未找到中文字体，中文可能显示为方框（可用 QQNT_GUI_FONT 指定字体文件）".into(),
            ),
        }
        if (demo || !demo) && std::env::var("QQNT_AUTO_CLOUD").is_ok() && !app.messages.is_empty() {
            app.build_cloud();
            app.wordcloud_open = true;
        }
        if !demo {
            let tx = app.tx.clone();
            std::thread::spawn(move || {
                if let Some(latest) = check_latest_version(env!("CARGO_PKG_VERSION")) {
                    let _ = tx.send(Evt::Update(latest));
                }
            });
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
        let work_path = work_dir_path(&self.work_dir);
        let reused = dbmod::plain_ready(&work_path).is_some();
        if let Some(free) = dbmod::free_bytes(&work_path) {
            if !reused && free < need {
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
                    let gi = plain.with_file_name("group_info.plain.db");
                    let members = if matches!(chat.kind, dbmod::ChatKind::Group) {
                        dbmod::load_members(&gi, chat.id)
                    } else {
                        Vec::new()
                    };
                    let _ = tx.send(Evt::Loaded(msgs, stats, members));
                }
                Err(e) => {
                    let _ = tx.send(Evt::Err(e));
                }
            }
            let _ = tx.send(Evt::Done);
        });
    }

    fn start_global_search(&mut self) {
        if self.searching || self.busy {
            return;
        }
        let Some(plain) = self.plain.clone() else {
            self.status = "请先点击「准备数据」".into();
            return;
        };
        let q = self.global_query.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.searching = true;
        self.status = "全局搜索中…".into();
        let chats = self.chats.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut log = |s: String| {
                let _ = tx.send(Evt::Log(s));
            };
            match dbmod::search_messages(&plain, &chats, &q, 300, &mut log) {
                Ok(hits) => {
                    let _ = tx.send(Evt::GlobalHits(hits));
                }
                Err(e) => {
                    let _ = tx.send(Evt::Err(e));
                }
            }
            let _ = tx.send(Evt::Done);
        });
    }

    #[cfg(unix)]
    fn extract_key_as_root(&mut self) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.status = "正在请求 root 权限读取 QQ 内存（会弹出系统授权窗口）…".into();
        let db = PathBuf::from(self.db_dir.trim());
        let key_out = dirs::home_dir().unwrap_or_default().join(".qqnt-key");
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut log = |s: String| {
                let _ = tx.send(Evt::Log(s));
            };
            let result = elevated_extract(&db, &key_out, &mut log)
                .and_then(|_| dbmod::read_key_file(&key_out));
            match result {
                Ok(k) => {
                    let _ = tx.send(Evt::Key(k));
                    let _ = tx.send(Evt::Log(
                        "已用 root 读取到密钥，并保存到 ~/.qqnt-key".into(),
                    ));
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
        let redact = self.redact;
        let single = self.single_file;
        let pdf = self.pdf;
        let tx = self.tx.clone();
        self.busy = true;
        self.status = format!("导出中（{} 条）…", msgs.len());
        std::thread::spawn(move || {
            let r = (|| -> Result<(PathBuf, usize, usize, usize), String> {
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
                if redact {
                    msgs = export::redact_messages(&msgs);
                }
                let safe = format!("{}_{}", group, sanitize(&name));
                let base = dir.join(safe);
                export::write_markdown(&msgs, &base.with_extension("md"), &name, group)?;
                if single {
                    export::write_html_single(
                        &msgs,
                        &base.with_extension("single.html"),
                        &name,
                        &stats,
                        group,
                        &|p: &crate::model::Part| {
                            p.rel.as_ref().and_then(|r| std::fs::read(dir.join(r)).ok())
                        },
                    )?;
                }
                export::write_txt(&msgs, &base.with_extension("txt"))?;
                export::write_json(&msgs, &base.with_extension("json"))?;
                export::write_csv(&msgs, &base.with_extension("csv"))?;
                export::write_html(&msgs, &base.with_extension("html"), &name, &stats, group)?;
                export::write_xlsx(&msgs, &base.with_extension("xlsx"))?;
                if pdf {
                    match export::html_to_pdf(
                        &base.with_extension("html"),
                        &base.with_extension("pdf"),
                    ) {
                        Ok(()) => {}
                        Err(e) => {
                            let _ = tx.send(Evt::Log(format!("PDF 导出失败：{}", e)));
                        }
                    }
                }
                export::write_stats(&stats, &base.with_extension("stats.json"))?;
                let zipped =
                    export::zip_media(&dir, &base.with_extension("media.zip")).unwrap_or(0);
                if let Some(last) = msgs.iter().map(|m| m.ts).max() {
                    state::mark(&kind_tag, group, last);
                }
                Ok((dir, copied, missing, zipped))
            })();
            match r {
                Ok((p, copied, missing, zipped)) => {
                    let _ = tx.send(Evt::Log(format!(
                        "媒体：已复制 {} 个，本地缺失 {} 个（缺失的只显示文件名）；打包 {} 个文件到 media.zip",
                        copied, missing, zipped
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
                Evt::Loaded(msgs, stats, members) => {
                    self.messages = msgs;
                    self.members = members;
                    if self.member_filter.is_some() {
                        self.filter_dirty = true;
                    }
                    self.search_text = self
                        .messages
                        .iter()
                        .map(|m| m.display_text().to_lowercase())
                        .collect();
                    self.stats = Some(stats);
                    if let Some((ts, seq)) = self.pending_focus.take() {
                        if let Some(pos) = self
                            .messages
                            .iter()
                            .position(|m| m.ts == ts && m.seq == seq)
                            .or_else(|| self.messages.iter().position(|m| m.ts == ts))
                        {
                            self.selected = Some(pos);
                            self.scroll_to_row = Some(pos);
                        }
                    }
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
                    let hint = if e.contains("could not find the 16-byte key") {
                        "\n提示：Ubuntu 默认的 yama ptrace_scope 会阻止读取其他进程内存。可点左下「以 root 读取内存」，或执行 sudo sysctl -w kernel.yama.ptrace_scope=0 后重试。"
                    } else {
                        ""
                    };
                    self.push_log(format!("错误: {e}{hint}"));
                    self.status = format!("失败：{e}");
                }
                Evt::GlobalHits(hits) => {
                    self.searching = false;
                    self.global_hits = hits;
                    self.status = format!("全局搜索：{} 条命中", self.global_hits.len());
                    ctx.request_repaint();
                }
                Evt::Update(v) => {
                    self.latest = Some(v.clone());
                    self.push_log(format!(
                        "发现新版本 v{}（当前 v{}）",
                        v,
                        env!("CARGO_PKG_VERSION")
                    ));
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
                if let Some(f) = &self.member_filter {
                    if m.uid != *f {
                        return false;
                    }
                }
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
            if ui
                .small_button("⚙")
                .on_hover_text(tr(en, "设置", "Settings"))
                .clicked()
            {
                self.settings_open = !self.settings_open;
            }
            if self.accounts.len() > 1 {
                let cur = std::path::PathBuf::from(&self.db_dir);
                let label = cur
                    .file_name()
                    .map(|s| {
                        s.to_string_lossy()
                            .trim_start_matches("nt_qq_")
                            .chars()
                            .take(10)
                            .collect::<String>()
                    })
                    .unwrap_or_else(|| tr(en, "账号", "account").to_string());
                egui::ComboBox::from_id_salt("account-picker")
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        let mut pick: Option<(usize, String)> = None;
                        for (i, dir) in self.accounts.iter().enumerate() {
                            let short = dir
                                .file_name()
                                .map(|s| s.to_string_lossy().chars().take(18).collect::<String>())
                                .unwrap_or_default();
                            if ui.selectable_label(cur == *dir, short).clicked() {
                                pick = Some((i, dir.display().to_string()));
                            }
                        }
                        if let Some((i, path)) = pick {
                            self.cand_pos = i;
                            self.db_dir = path.clone();
                            self.push_log(format!("切换到账号目录: {}", path));
                        }
                    });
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
        if let Some(latest) = self.latest.clone() {
            ui.horizontal(|ui| {
                ui.colored_label(
                    egui::Color32::from_rgb(120, 200, 255),
                    format!(
                        "{} v{} → v{}",
                        tr(en, "有新版本", "New release"),
                        env!("CARGO_PKG_VERSION"),
                        latest
                    ),
                );
                if ui.link(tr(en, "下载", "Download")).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(
                        "https://github.com/H2Omeow/qqnt-chat-export/releases/latest",
                    ));
                }
            });
        }
        ui.add_space(4.0);
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let en = self.lang_en;
        let mut open = self.settings_open;
        let mut changed = false;
        egui::Window::new(tr(en, "设置", "Settings"))
            .id(egui::Id::new("qqnt-settings"))
            .default_width(360.0)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr(en, "主题", "Theme"));
                    for (v, zh, e) in [
                        (0u8, "跟随系统", "system"),
                        (1, "浅色", "light"),
                        (2, "深色", "dark"),
                    ] {
                        if ui.selectable_label(self.theme == v, tr(en, zh, e)).clicked() {
                            self.theme = v;
                            changed = true;
                        }
                    }
                });
                let mut scale = self.font_scale;
                if ui
                    .add(
                        egui::Slider::new(&mut scale, 0.85..=1.35)
                            .text(tr(en, "界面缩放", "zoom")),
                    )
                    .changed()
                {
                    self.font_scale = scale;
                    changed = true;
                }
                ui.checkbox(&mut self.lang_en, tr(en, "English UI", "English UI"));
                ui.separator();
                ui.label(format!(
                    "{}: {}",
                    tr(en, "版本", "version"),
                    env!("CARGO_PKG_VERSION")
                ));
                ui.label(tr(
                    en,
                    "解密参数: SQLCipher 4 · 页 4096 · PBKDF2-SHA512 4000 轮 · HMAC-SHA1",
                    "Cipher: SQLCipher 4 · page 4096 · PBKDF2-SHA512 4000 iters · HMAC-SHA1",
                ));
                ui.label(tr(
                    en,
                    "快捷键: Ctrl+F 搜索 · Ctrl+↑/↓ 上一个/下一个 · Esc 关闭 · F5 重新加载 · Ctrl+E 导出",
                    "Shortcuts: Ctrl+F search · Ctrl+↑/↓ prev/next · Esc close · F5 reload · Ctrl+E export",
                ));
                ui.separator();
                ui.label(tr(
                    en,
                    "SILK 语音：QQ 的 .silk 需要专用解码器，当前版本在系统中打开原始文件；如需内置解码请关注后续版本。",
                    "SILK voice: QQ stores .silk which needs a dedicated decoder; this build opens the raw file.",
                ));
            });
        self.settings_open = open;
        if changed {
            let mut st = state::load();
            st.theme = self.theme;
            st.font_scale = self.font_scale;
            let _ = state::save(&st);
        }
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
                        if self.group_idx != Some(i) {
                            self.member_filter = None;
                            self.members.clear();
                        }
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
        if !self.messages.is_empty() {
            let mut days: Vec<String> = self
                .stats
                .as_ref()
                .map(|s| s.days.iter().map(|(d, _)| d.clone()).collect())
                .unwrap_or_default();
            if days.is_empty() {
                let mut seen = std::collections::BTreeSet::new();
                for m in &self.messages {
                    seen.insert(m.day());
                }
                days = seen.into_iter().collect();
            }
            let mut jump: Option<String> = None;
            ui.horizontal_wrapped(|ui| {
                ui.label(tr(en, "跳到日期:", "jump:"));
                for d in &days {
                    let label = d.get(5..).unwrap_or(d.as_str()).to_string();
                    if ui.small_button(label).clicked() {
                        jump = Some(d.clone());
                    }
                }
            });
            if let Some(d) = jump {
                self.jump_to_day(&d);
            }
        }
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
            ui.collapsing(tr(en, "活跃时段", "Hour heatmap"), |ui| {
                let mut hours = [0u32; 24];
                for m in &self.messages {
                    let h: usize = m.time()[..2].parse().unwrap_or(0);
                    hours[h.min(23)] += 1;
                }
                let max = hours.iter().copied().max().unwrap_or(1).max(1);
                for (h, &c) in hours.iter().enumerate() {
                    let bar = "█".repeat((c as f32 / max as f32 * 40.0) as usize);
                    ui.label(format!("{:02}:00 {:>5} {}", h, c, bar));
                }
            });
            ui.collapsing(tr(en, "类型统计", "By type"), |ui| {
                for (k, c) in &stats.kinds {
                    ui.label(format!("{}: {}", k, c));
                }
            });
            if ui
                .button(tr(en, "词云", "Word cloud"))
                .on_hover_text(tr(
                    en,
                    "把当前筛选结果里的高频词排成词云，可导出 SVG",
                    "Show frequent words from the current filter as a word cloud (SVG export)",
                ))
                .clicked()
            {
                self.cloud_pending = true;
            }
            ui.collapsing(tr(en, "发言排行", "Top senders"), |ui| {
                for (n, c) in &stats.top {
                    ui.label(format!("{}: {}", n, c));
                }
            });
            if !self.members.is_empty() {
                let title = format!("{} ({})", tr(en, "群成员", "Members"), self.members.len());
                let open_default = std::env::var("QQNT_AUTO_MEMBERS").is_ok();
                egui::CollapsingHeader::new(title)
                    .default_open(open_default)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.member_search)
                                .hint_text(tr(en, "搜索成员", "search member"))
                                .desired_width(f32::max(120.0, ui.available_width() - 8.0)),
                        );
                        let mut clicked: Option<String> = None;
                        if let Some(f) = &self.member_filter {
                            if ui
                                .small_button(format!("{} ✕", tr(en, "清除筛选", "clear filter")))
                                .clicked()
                            {
                                clicked = Some(String::new());
                            }
                            if let Some(m) = self.members.iter().find(|m| m.uid == *f) {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{}: {}",
                                        tr(en, "筛选", "filter"),
                                        m.card_or_uid()
                                    ))
                                    .small()
                                    .weak(),
                                );
                            }
                        }
                        let q = self.member_search.trim().to_lowercase();
                        egui::ScrollArea::vertical()
                            .max_height(220.0)
                            .show(ui, |ui| {
                                for m in &self.members {
                                    let name = m.card_or_uid();
                                    if !q.is_empty() && !name.to_lowercase().contains(&q) {
                                        continue;
                                    }
                                    let mut label = String::new();
                                    if m.role == 1 {
                                        label.push_str("👑 ");
                                    } else if m.role >= 2 {
                                        label.push_str("⚙ ");
                                    }
                                    label.push_str(&name);
                                    if !m.qq.is_empty() && m.qq != name {
                                        label.push_str(&format!(" ({})", m.qq));
                                    }
                                    let sel = self.member_filter.as_deref() == Some(m.uid.as_str());
                                    let resp =
                                        ui.selectable_label(sel, label).on_hover_text(format!(
                                            "{} {} · {} {}",
                                            tr(en, "入群", "joined"),
                                            m.join_ts,
                                            tr(en, "最后发言", "last msg"),
                                            m.last_ts
                                        ));
                                    if resp.clicked() {
                                        clicked = if sel {
                                            Some(String::new())
                                        } else {
                                            Some(m.uid.clone())
                                        };
                                    }
                                }
                            });
                        if let Some(uid) = clicked {
                            if uid.is_empty() {
                                self.member_filter = None;
                            } else {
                                self.member_filter = Some(uid);
                            }
                            self.filter_dirty = true;
                        }
                    });
            }
        }
        ui.collapsing(tr(en, "全局搜索", "Search all chats"), |ui| {
            let mut go = false;
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.global_query)
                        .hint_text(tr(en, "关键词", "keyword"))
                        .desired_width(f32::max(110.0, ui.available_width() - 56.0)),
                );
                if ui
                    .add_enabled(!self.searching, egui::Button::new(tr(en, "搜索", "Go")))
                    .clicked()
                {
                    go = true;
                }
            });
            if self.searching {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr(en, "搜索中…", "searching…"));
                });
            }
            let mut open_hit: Option<usize> = None;
            egui::ScrollArea::vertical()
                .id_salt("global-hits")
                .max_height(200.0)
                .show(ui, |ui| {
                    for (i, h) in self.global_hits.iter().enumerate() {
                        let day = chrono::DateTime::from_timestamp(h.ts, 0)
                            .map(|d| {
                                d.with_timezone(&chrono::Local)
                                    .format("%Y-%m-%d")
                                    .to_string()
                            })
                            .unwrap_or_default();
                        let snippet: String = h.text.chars().take(48).collect();
                        let label = format!("{} · {} · {}\n{}", h.chat.name, day, h.who, snippet);
                        if ui.selectable_label(false, label).clicked() {
                            open_hit = Some(i);
                        }
                    }
                });
            if let Some(i) = open_hit {
                if let Some(h) = self.global_hits.get(i).cloned() {
                    if let Some(pos) = self
                        .chats
                        .iter()
                        .position(|c| c.id == h.chat.id && c.kind == h.chat.kind)
                    {
                        self.group_idx = Some(pos);
                        self.member_filter = None;
                        self.start_date = chrono::DateTime::from_timestamp(h.ts, 0)
                            .map(|d| {
                                d.with_timezone(&chrono::Local)
                                    .format("%Y-%m-%d")
                                    .to_string()
                            })
                            .unwrap_or_else(|| self.start_date.clone());
                        self.pending_focus = Some((h.ts, h.seq));
                        self.start_load();
                    }
                }
            }
            if go {
                self.start_global_search();
            }
        });
        ui.separator();
        ui.label(tr(en, "导出目录:", "Export to:"));
        ui.add(
            egui::TextEdit::singleline(&mut self.export_dir)
                .desired_width(f32::max(160.0, ui.available_width() - 8.0)),
        );
        ui.add_space(2.0);
        ui.checkbox(
            &mut self.redact,
            tr(en, "脱敏（数字打码）", "redact digits"),
        );
        ui.checkbox(
            &mut self.single_file,
            tr(en, "单文件 HTML（内嵌图片）", "single-file HTML"),
        );
        ui.checkbox(
            &mut self.pdf,
            tr(en, "生成 PDF（浏览器打印）", "also PDF (browser)"),
        );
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
        if self.key.is_none() {
            #[cfg(unix)]
            if ui
                .button(tr(en, "以 root 读取内存（授权）", "Read memory as root"))
                .on_hover_text(tr(
                    en,
                    "通过 pkexec/sudo 弹出系统授权窗口；只读取 QQ 进程内存，密钥写入 ~/.qqnt-key",
                    "Asks the system for root via pkexec/sudo, reads QQ memory only, saves the key to ~/.qqnt-key",
                ))
                .clicked()
            {
                self.extract_key_as_root();
            }
        }
        ui.label(format!("工作目录: {}", self.work_dir));
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        if !self.messages.is_empty() {
            if let Some(q) = self.auto_global.take() {
                if !self.searching {
                    self.global_query = q;
                    self.start_global_search();
                }
            }
            if let Some(day) = self.auto_day.take() {
                self.jump_to_day(&day);
            }
        }
        let en = self.lang_en;
        let mut go_next = false;
        let mut go_prev = false;
        ui.horizontal(|ui| {
            ui.label(tr(en, "搜索:", "Search:"));
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .desired_width(320.0)
                    .hint_text(tr(en, "内容或昵称", "text or sender")),
            );
            self.search_id = Some(r.id);
            if r.changed() {
                self.filter_dirty = true;
                self.match_pos = 0;
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                go_next = true;
            }
            if !self.search.trim().is_empty() {
                if ui
                    .small_button("▲")
                    .on_hover_text(tr(en, "上一个匹配", "previous match"))
                    .clicked()
                {
                    go_prev = true;
                }
                if ui
                    .small_button("▼")
                    .on_hover_text(tr(en, "下一个匹配", "next match"))
                    .clicked()
                {
                    go_next = true;
                }
                let shown = (self.match_pos + 1).min(self.filtered.len().max(1));
                ui.label(format!("{}/{}", shown, self.filtered.len()));
            }
            ui.label(format!("{} / {}", self.filtered.len(), self.messages.len()));
        });
        ui.separator();
        if self.filter_dirty {
            self.apply_filter();
            if self.match_pos >= self.filtered.len() {
                self.match_pos = 0;
            }
            if let Some(mi) = self.pending_jump.take() {
                if let Some(pos) = self.filtered.iter().position(|&x| x == mi) {
                    self.scroll_to_row = Some(pos);
                }
            }
        }
        if go_next {
            self.match_step(1);
        }
        if go_prev {
            self.match_step(-1);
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
                    } else if let Some(md5) = &p.md5 {
                        if let Some(path) = self.media.as_ref().and_then(|i| i.resolve(md5)) {
                            thumbs.push(path);
                        }
                    }
                } else if let Some(md5) = &p.md5 {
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

        // Prefix offsets let us render only the rows inside the viewport.
        let mut offsets: Vec<f32> = Vec::with_capacity(rows.len() + 1);
        let mut heights: Vec<f32> = Vec::with_capacity(rows.len());
        let mut acc = 0.0_f32;
        for r in &rows {
            let h = if r.thumbs.is_empty() { 26.0 } else { 140.0 };
            offsets.push(acc);
            heights.push(h);
            acc += h;
        }
        offsets.push(acc);

        let query = self.search.trim().to_lowercase();
        let re = self.re.clone();
        let selected = self.selected;
        let base = ui.visuals().text_color();
        let mut clicked = self.selected;

        let mut scroll_area = egui::ScrollArea::vertical().auto_shrink([false, false]);
        if let Some(pos) = self.scroll_to_row.take() {
            if let Some(&y) = offsets.get(pos) {
                scroll_area = scroll_area.vertical_scroll_offset(y);
            }
            ui.ctx().request_repaint();
        }
        let textures = &mut self.textures;
        scroll_area.show_viewport(ui, |ui, viewport| {
            ui.set_height(offsets[rows.len()]);
            let origin = ui.min_rect().min;
            let width = ui.available_width();
            let mut lo = 0usize;
            let mut hi = rows.len();
            while lo < hi {
                let mid = (lo + hi) / 2;
                if offsets[mid] + heights[mid] <= viewport.top() {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            let mut idx = lo;
            while idx < rows.len() && offsets[idx] < viewport.bottom() {
                let row = &rows[idx];
                let rect = egui::Rect::from_min_size(
                    origin + egui::vec2(0.0, offsets[idx]),
                    egui::vec2(width, heights[idx]),
                );
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(rect.shrink2(egui::vec2(4.0, 2.0)))
                        .layout(egui::Layout::top_down(egui::Align::LEFT)),
                    |ui| {
                        ui.horizontal(|ui| {
                            ui.monospace(&row.time);
                            ui.add_space(4.0);
                            let color = if row.mine {
                                egui::Color32::from_rgb(120, 180, 255)
                            } else if row.system {
                                egui::Color32::GRAY
                            } else {
                                egui::Color32::from_rgb(160, 220, 160)
                            };
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&row.who).strong().color(color),
                                )
                                .truncate(),
                            );
                            ui.label(":");
                            ui.add(
                                egui::Label::new(highlight_job(&row.text, &query, &re, base))
                                    .truncate()
                                    .wrap_mode(egui::TextWrapMode::Truncate),
                            );
                        });
                        if !row.thumbs.is_empty() {
                            ui.horizontal_wrapped(|ui| {
                                for path in &row.thumbs {
                                    draw_thumbnail(ui, textures, path);
                                }
                            });
                        }
                    },
                );
                let resp = ui.interact(rect, ui.id().with(("row", idx)), egui::Sense::click());
                if resp.clicked() {
                    clicked = Some(row.mi);
                }
                let is_sel = selected == Some(row.mi);
                if is_sel || resp.hovered() {
                    let alpha = if is_sel { 56 } else { 26 };
                    ui.painter().rect_filled(
                        rect,
                        2.0,
                        egui::Color32::from_rgba_unmultiplied(80, 120, 170, alpha),
                    );
                }
                idx += 1;
            }
        });
        self.selected = clicked;
    }
}

/// Draw a small lazily-loaded thumbnail for `path`.
fn draw_thumbnail(
    ui: &mut egui::Ui,
    textures: &mut HashMap<PathBuf, egui::TextureHandle>,
    path: &std::path::Path,
) {
    {
        if let Some(tex) = textures.get(path) {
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
        textures.insert(path.to_path_buf(), tex);
    }
}

/// Select a message and scroll it into view (clearing filters if needed).
impl App {
    fn match_step(&mut self, delta: i32) {
        let n = self.filtered.len();
        if n == 0 || delta == 0 {
            return;
        }
        let n_i = n as i32;
        let pos = ((self.match_pos as i32 + delta).rem_euclid(n_i)) as usize;
        self.match_pos = pos;
        self.scroll_to_row = Some(pos);
    }

    fn jump_to_msg(&mut self, mi: usize) {
        self.selected = Some(mi);
        if let Some(pos) = self.filtered.iter().position(|&x| x == mi) {
            self.scroll_to_row = Some(pos);
        } else {
            self.search.clear();
            self.filter_dirty = true;
            self.pending_jump = Some(mi);
        }
    }

    /// Jump to the first message of `day` (`YYYY-MM-DD`).
    fn jump_to_day(&mut self, day: &str) {
        let mut found = None;
        if let Some(msg) = self.messages.iter().position(|m| m.day() == day) {
            found = Some(msg);
        } else if let Some(msg) = self.messages.iter().position(|m| m.day().as_str() >= day) {
            found = Some(msg);
        }
        if let Some(mi) = found {
            self.jump_to_msg(mi);
        }
    }

    fn play_voice(&mut self, p: &Part) {
        let src = p
            .local
            .as_ref()
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_file())
            .or_else(|| p.md5.as_ref().and_then(|m| self.media.as_ref()?.resolve(m)))
            .or_else(|| {
                p.name
                    .as_ref()
                    .map(std::path::PathBuf::from)
                    .filter(|p| p.is_file())
            });
        let Some(src) = src else {
            self.push_log("voice file not found locally".to_string());
            return;
        };
        let cache = dirs::cache_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir)
            .join("qqnt-desktop/voice");
        let mut msgs: Vec<String> = Vec::new();
        let res = crate::voice::play(&src, &cache, &mut |m| msgs.push(m));
        for m in msgs {
            self.push_log(m);
        }
        match res {
            Ok(()) => self.status = "voice: opened".into(),
            Err(e) => {
                self.status = format!("voice: {e}");
                self.push_log(format!("voice error: {e}"));
            }
        }
    }

    fn open_part(&mut self, p: &Part) {
        let mut path: Option<PathBuf> = None;
        if let Some(rel) = &p.rel {
            let out = PathBuf::from(self.export_dir.trim()).join(rel);
            if out.is_file() {
                path = Some(out);
            }
        }
        if path.is_none() {
            if let Some(local) = &p.local {
                let local = local.strip_prefix("::NTOSFull::").unwrap_or(local);
                let pb = PathBuf::from(local);
                if pb.is_file() {
                    path = Some(pb);
                }
            }
        }
        if path.is_none() {
            if let Some(md5) = &p.md5 {
                if let Some(pb) = self.media.as_ref().and_then(|i| i.resolve(md5)) {
                    path = Some(pb);
                }
            }
        }
        match path {
            Some(pb) => match open_path(&pb) {
                Ok(()) => self.push_log(format!("已用系统程序打开 {}", pb.display())),
                Err(e) => self.status = format!("打开失败: {e}"),
            },
            None => self.status = "本地未找到该文件（可能未下载）".into(),
        }
    }

    fn reveal_part(&mut self, p: &Part) {
        let dir = if let Some(rel) = &p.rel {
            PathBuf::from(self.export_dir.trim()).join(rel)
        } else if let Some(local) = &p.local {
            let local = local.strip_prefix("::NTOSFull::").unwrap_or(local);
            PathBuf::from(local)
        } else if let Some(md5) = &p.md5 {
            match self.media.as_ref().and_then(|i| i.resolve(md5)) {
                Some(pb) => pb,
                None => {
                    self.status = "本地未找到该文件（可能未下载）".into();
                    return;
                }
            }
        } else {
            self.status = "该消息没有本地文件".into();
            return;
        };
        let folder = dir.parent().unwrap_or(&dir).to_path_buf();
        match open_path(&folder) {
            Ok(()) => self.push_log(format!("已打开目录 {}", folder.display())),
            Err(e) => self.status = format!("打开目录失败: {e}"),
        }
    }
}

/// Render raw protobuf bytes for the inspector: pretty JSON when possible,
/// otherwise a short hex dump.
fn raw_text(raw: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(raw) {
        let trimmed = s.trim();
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
                if let Ok(pretty) = serde_json::to_string_pretty(&v) {
                    return pretty;
                }
            }
        }
        if trimmed.starts_with('<') {
            return trimmed.to_string();
        }
    }
    let mut out = String::with_capacity(80 + raw.len() * 3);
    for (i, b) in raw.iter().take(256).enumerate() {
        if i > 0 && i % 16 == 0 {
            out.push('\n');
        }
        out.push_str(&format!("{:02x} ", b));
    }
    if raw.len() > 256 {
        out.push_str(&format!("\n… ({} bytes)", raw.len()));
    }
    out
}

/// Decode animated GIF/WebP into textures (capped so memory stays reasonable).
fn load_animation(
    ctx: &egui::Context,
    path: &std::path::Path,
    out: &mut Vec<(egui::TextureHandle, f32)>,
) {
    use image::AnimationDecoder;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let frames: Vec<image::Frame> = match ext.as_str() {
        "gif" => {
            let Ok(f) = std::fs::File::open(path) else {
                return;
            };
            let Ok(dec) = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(f)) else {
                return;
            };
            dec.into_frames().collect_frames().unwrap_or_default()
        }
        "webp" => {
            let Ok(f) = std::fs::File::open(path) else {
                return;
            };
            let Ok(dec) = image::codecs::webp::WebPDecoder::new(std::io::BufReader::new(f)) else {
                return;
            };
            if !dec.has_animation() {
                return;
            }
            dec.into_frames().collect_frames().unwrap_or_default()
        }
        _ => return,
    };
    if frames.len() < 2 || frames.len() > 400 {
        return;
    }
    for (i, frame) in frames.into_iter().enumerate() {
        let delay = frame.delay().numer_denom_ms().0 as f32 / 1000.0;
        let rgba = image::DynamicImage::ImageRgba8(frame.into_buffer()).to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
        let tex = ctx.load_texture(
            format!("{}#{}", path.display(), i),
            color,
            Default::default(),
        );
        out.push((tex, if delay > 0.0 { delay } else { 0.1 }));
    }
}

/// Extract (and cache) a first-frame thumbnail for a video file with ffmpeg.
fn video_thumbnail(path: &std::path::Path, md5: &str) -> Option<std::path::PathBuf> {
    let cache = dirs::cache_dir()?.join("qqnt-desktop/thumb");
    std::fs::create_dir_all(&cache).ok()?;
    let out = cache.join(format!("video-{md5}.png"));
    if out.is_file() {
        return Some(out);
    }
    let status = std::process::Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-ss", "0", "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-vf", "scale=480:-2"])
        .arg(&out)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    match status {
        Ok(st) if st.success() && out.is_file() => Some(out),
        _ => None,
    }
}

/// Open a file or folder with the platform's default handler.
pub(crate) fn open_path(p: &std::path::Path) -> Result<(), String> {
    use std::process::Command;
    #[cfg(target_os = "linux")]
    let mut cmd = Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut cmd = Command::new("cmd");
    #[cfg(target_os = "windows")]
    {
        cmd.arg("/C").arg("start").arg("");
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    return Err("当前平台不支持打开文件".into());
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        cmd.arg(p);
        cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

/// Build a text layout with all occurrences of `q` (or the regex) highlighted.
fn highlight_job(
    text: &str,
    q: &str,
    re: &Option<regex::Regex>,
    base: egui::Color32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let plain = |color: egui::Color32| egui::TextFormat {
        color,
        background: egui::Color32::TRANSPARENT,
        ..Default::default()
    };
    let hit = egui::TextFormat {
        color: egui::Color32::from_rgb(20, 20, 20),
        background: egui::Color32::from_rgb(250, 210, 80),
        ..Default::default()
    };

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    if !q.is_empty() {
        if let Some(re) = re {
            for m in re.find_iter(text).take(500) {
                ranges.push((m.start(), m.end()));
            }
        } else {
            let lower = text.to_lowercase();
            if lower.len() == text.len() {
                let mut start = 0;
                while start < lower.len() {
                    match lower[start..].find(q) {
                        Some(p) => {
                            let a = start + p;
                            let b = a + q.len();
                            ranges.push((a, b));
                            start = b;
                            if ranges.len() >= 500 {
                                break;
                            }
                        }
                        None => break,
                    }
                }
            }
        }
    }
    // mention ranges: "@name" up to 24 chars, no whitespace inside
    let mut mention: Vec<(usize, usize)> = Vec::new();
    for (i, ch) in text.char_indices() {
        if ch != '@' {
            continue;
        }
        let mut end = i + 1;
        while end < text.len() {
            let c = text[end..].chars().next().unwrap();
            if c.is_whitespace() || matches!(c, '，' | '。' | '！' | '？' | ',' | '.' | '!' | '?')
            {
                break;
            }
            end += c.len_utf8();
            if end - i > 24 * 4 {
                break;
            }
        }
        if end > i + 1 && end - i <= 24 * 4 {
            mention.push((i, end));
        }
    }
    let mention_fmt = egui::TextFormat {
        color: egui::Color32::from_rgb(120, 200, 255),
        background: egui::Color32::TRANSPARENT,
        ..Default::default()
    };
    let mut events: Vec<(usize, usize, bool)> = Vec::new(); // (start, end, is_search)
    events.extend(ranges.iter().map(|(a, b)| (*a, *b, true)));
    events.extend(mention.iter().map(|(a, b)| (*a, *b, false)));
    events.sort_by_key(|e| e.0);
    if events.is_empty() {
        job.append(text, 0.0, plain(base));
        return job;
    }
    let mut last = 0usize;
    for (a, b, is_search) in events {
        if a < last {
            continue;
        }
        if a > last {
            job.append(&text[last..a], 0.0, plain(base));
        }
        job.append(
            &text[a..b],
            0.0,
            if is_search {
                hit.clone()
            } else {
                mention_fmt.clone()
            },
        );
        last = b;
    }
    if last < text.len() {
        job.append(&text[last..], 0.0, plain(base));
    }
    job
}

impl App {
    fn inspector(&mut self, ui: &mut egui::Ui) {
        let en = self.lang_en;
        ui.horizontal(|ui| {
            ui.heading(tr(en, "消息详情", "Message"));
            if ui.small_button(tr(en, "复制文本", "copy text")).clicked() {
                if let Some(sel) = self.selected {
                    if let Some(m) = self.messages.get(sel) {
                        ui.ctx().copy_text(m.display_text());
                    }
                }
            }
            if ui.small_button(tr(en, "关闭", "close")).clicked() {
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
        let mut jump_reply: Option<i64> = None;
        for p in &m.parts {
            ui.horizontal_wrapped(|ui| {
                if p.kind == "image" {
                    if let Some(name) = &p.name {
                        ui.label(egui::RichText::new(name).small().weak());
                    }
                } else if p.kind == "voice" || p.kind == "video" || p.kind == "file" {
                    ui.label(&p.text);
                    if p.kind == "voice"
                        && ui
                            .small_button(tr(en, "▶ 播放", "play"))
                            .on_hover_text(tr(
                                en,
                                "SILK 需 silk_v3_decoder 转 WAV；其它格式交给系统播放器",
                                "SILK needs silk_v3_decoder; other formats use the system player",
                            ))
                            .clicked()
                    {
                        self.play_voice(p);
                    }
                } else if p.kind == "face" || p.kind == "sticker" {
                    let resolved = self.media.as_ref().and_then(|m| {
                        if p.kind == "sticker" {
                            m.resolve_sticker(&p.text)
                        } else {
                            m.resolve_face(&p.text)
                        }
                    });
                    if let Some(img) = resolved {
                        if let Ok(im) = image::open(&img) {
                            let side = if p.kind == "sticker" { 128 } else { 96 };
                            let im = im.thumbnail(side, side);
                            let rgba = im.to_rgba8();
                            let size = [rgba.width() as usize, rgba.height() as usize];
                            let color =
                                egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                            let tex = ui.ctx().load_texture(
                                format!("face:{}", img.display()),
                                color,
                                Default::default(),
                            );
                            ui.image(egui::load::SizedTexture::new(tex.id(), tex.size_vec2()));
                        } else {
                            ui.label(&p.text);
                        }
                    } else {
                        ui.label(&p.text);
                    }
                } else {
                    ui.add(egui::Label::new(&p.text).selectable(true));
                    for (_, _, url) in link_ranges(&p.text).into_iter().take(2) {
                        let short: String = url.chars().take(28).collect();
                        if ui
                            .small_button(format!("🔗 {short}"))
                            .on_hover_text(url.clone())
                            .clicked()
                        {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url.clone()));
                        }
                    }
                }
                if p.kind == "reply"
                    && ui
                        .small_button(tr(en, "跳到原消息", "jump"))
                        .on_hover_text(tr(en, "查看被回复的那条", "show replied message"))
                        .clicked()
                {
                    jump_reply = Some(m.reply_seq);
                }
                if p.md5.is_some() || p.local.is_some() || p.rel.is_some() {
                    if ui.small_button(tr(en, "打开", "open")).clicked() {
                        self.open_part(p);
                    }
                    if ui.small_button(tr(en, "目录", "folder")).clicked() {
                        self.reveal_part(p);
                    }
                }
            });
            if p.kind == "image" {
                if let Some(md5) = &p.md5 {
                    self.show_image(ui, md5);
                }
            } else if p.kind == "voice" || p.kind == "video" || p.kind == "file" {
                let mut shown = false;
                if p.kind == "video" {
                    let vid = p
                        .local
                        .as_ref()
                        .map(std::path::PathBuf::from)
                        .filter(|p| p.is_file())
                        .or_else(|| p.md5.as_ref().and_then(|m| self.media.as_ref()?.resolve(m)));
                    if let (Some(vid), Some(md5)) = (vid, p.md5.clone().or(p.name.clone())) {
                        if let Some(thumb) = video_thumbnail(&vid, &md5) {
                            if let Ok(im) = image::open(&thumb) {
                                let im = im.thumbnail(480, 320);
                                let rgba = im.to_rgba8();
                                let size = [rgba.width() as usize, rgba.height() as usize];
                                let color =
                                    egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                                let tex = ui.ctx().load_texture(
                                    format!("vthumb:{}", thumb.display()),
                                    color,
                                    Default::default(),
                                );
                                ui.image(egui::load::SizedTexture::new(tex.id(), tex.size_vec2()));
                                shown = true;
                            }
                        }
                    }
                }
                if !shown {
                    ui.label(
                        egui::RichText::new(tr(
                            en,
                            "用系统播放器/程序打开上面的「打开」",
                            "use \"open\" above to play with the system app",
                        ))
                        .small()
                        .weak(),
                    );
                }
            }
            if let Some(rel) = &p.rel {
                ui.label(
                    egui::RichText::new(format!("已导出: {}", rel))
                        .small()
                        .weak(),
                );
            }
            if p.kind == "forward" || p.kind == "forward_old" {
                let lines = crate::model::forward_lines(p);
                if !lines.is_empty() {
                    let title = if en {
                        format!("Forwarded messages ({})", lines.len())
                    } else {
                        format!("转发内容（{} 条）", lines.len())
                    };
                    egui::CollapsingHeader::new(title)
                        .id_salt(("fwd", m.ts, p.kind.as_str()))
                        .default_open(true)
                        .show(ui, |ui| {
                            for line in &lines {
                                ui.label(egui::RichText::new(line).small());
                            }
                        });
                }
            }
            if let Some(raw) = &p.raw {
                let text = raw_text(raw);
                egui::CollapsingHeader::new(tr(en, "原始数据", "raw data"))
                    .id_salt(("raw", m.ts, p.kind.as_str()))
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut text.as_str())
                                .code_editor()
                                .desired_width(f32::INFINITY)
                                .desired_rows(6),
                        );
                    });
            }
            ui.add_space(2.0);
        }
        if let Some(seq) = jump_reply {
            if let Some(pos) = self.messages.iter().position(|x| x.seq == seq) {
                self.jump_to_msg(pos);
            } else {
                self.status = format!("未找到被回复的消息（序号 {}）", seq);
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
        let tex = if let Some(t) = self.textures.get(&path) {
            t.clone()
        } else {
            match image::open(&path) {
                Ok(img) => {
                    let img = img.thumbnail(520, 400);
                    let rgba = img.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                    let tex = ui.ctx().load_texture(
                        path.display().to_string(),
                        color,
                        Default::default(),
                    );
                    self.textures.insert(path.clone(), tex.clone());
                    tex
                }
                Err(e) => {
                    ui.label(format!("图片解码失败: {}", e));
                    return;
                }
            }
        };
        let resp = ui
            .add(
                egui::Image::new(egui::load::SizedTexture::new(tex.id(), tex.size_vec2()))
                    .sense(egui::Sense::click())
                    .fit_to_exact_size(tex.size_vec2()),
            )
            .on_hover_text(tr(self.lang_en, "点击查看大图", "click to view larger"));
        if resp.clicked() {
            self.open_viewer(path);
        }
    }

    /// Open the full-screen viewer for `path`, with all chat images as siblings.
    fn open_viewer(&mut self, path: std::path::PathBuf) {
        let mut siblings = Vec::new();
        for m in &self.messages {
            for p in &m.parts {
                if p.kind != "image" {
                    continue;
                }
                let Some(index) = &self.media else { continue };
                if let Some(md5) = &p.md5 {
                    if let Some(p) = index.resolve(md5) {
                        siblings.push(p);
                    }
                }
            }
        }
        let pos = siblings.iter().position(|p| *p == path).unwrap_or(0);
        self.viewer = Some(ImageViewer {
            name: path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "image".into()),
            path,
            zoom: 1.0,
            offset: egui::Vec2::ZERO,
            tex: None,
            frames: Vec::new(),
            frame_at: 0.0,
            frame_idx: 0,
            tried_anim: false,
            siblings,
            pos,
        });
    }

    /// Draw the full-screen image viewer window (called once per frame).
    /// Collect the currently visible message texts and lay out a word cloud.
    fn build_cloud(&mut self) {
        let texts: Vec<String> = if self.filtered.is_empty() {
            self.messages.iter().map(|m| m.display_text()).collect()
        } else {
            self.filtered
                .iter()
                .filter_map(|i| self.messages.get(*i))
                .map(|m| m.display_text())
                .collect()
        };
        let min_count = if self.demo { 1 } else { 3 };
        let words = crate::analysis::tokenize_min(texts.into_iter(), min_count);
        self.cloud = crate::analysis::layout(&words, 820.0, 480.0);
        self.push_log(format!("词云: {} 个词", self.cloud.len()));
    }

    fn wordcloud_ui(&mut self, ctx: &egui::Context) {
        if !self.wordcloud_open {
            return;
        }
        let en = self.lang_en;
        let mut open = self.wordcloud_open;
        egui::Window::new(tr(en, "词云", "Word cloud"))
            .id(egui::Id::new("qqnt-wordcloud"))
            .open(&mut open)
            .default_size([860.0, 560.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button(tr(en, "重新生成", "Regenerate")).clicked() {
                        self.build_cloud();
                    }
                    if ui.button(tr(en, "导出 SVG", "Export SVG")).clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .set_file_name("wordcloud.svg")
                            .add_filter("SVG", &["svg"])
                            .save_file()
                        {
                            let svg = crate::analysis::to_svg(&self.cloud, 820.0, 480.0);
                            if let Err(e) = std::fs::write(&path, svg) {
                                self.push_log(format!("写 SVG 失败: {e}"));
                            } else {
                                self.push_log(format!("已导出词云: {}", path.display()));
                            }
                        }
                    }
                    ui.label(format!("{} {}", self.cloud.len(), tr(en, "词", "words")));
                });
                ui.separator();
                let (resp, painter) =
                    ui.allocate_painter(egui::vec2(820.0, 480.0), egui::Sense::hover());
                painter.rect_filled(resp.rect, 6.0, egui::Color32::from_rgb(24, 24, 24));
                let origin = resp.rect.min;
                for p in &self.cloud {
                    painter.text(
                        origin + egui::vec2(p.x, p.y),
                        egui::Align2::CENTER_CENTER,
                        &p.text,
                        egui::FontId::proportional(p.size),
                        egui::Color32::from_rgb(p.color[0], p.color[1], p.color[2]),
                    );
                }
            });
        self.wordcloud_open = open;
    }

    fn viewer_ui(&mut self, ctx: &egui::Context) {
        let en = self.lang_en;
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.viewer = None;
            return;
        }
        let Some(mut v) = self.viewer.take() else {
            return;
        };
        let mut action_next = 0i32;
        let mut close = false;
        let mut save_as = false;
        let mut zoom_delta = 0.0f32;
        egui::Window::new(&v.name)
            .id(egui::Id::new("qqnt-image-viewer"))
            .collapsible(false)
            .resizable(true)
            .default_size([900.0, 660.0])
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button(tr(en, "保存为…", "Save as…")).clicked() {
                        save_as = true;
                    }
                    if ui.button(tr(en, "上一张", "Prev")).clicked() {
                        action_next = -1;
                    }
                    if ui.button(tr(en, "下一张", "Next")).clicked() {
                        action_next = 1;
                    }
                    if ui.button(tr(en, "关闭", "Close")).clicked() {
                        close = true;
                    }
                    ui.label(format!(
                        "{} / {}  ·  {:.0}%",
                        v.pos + 1,
                        v.siblings.len().max(1),
                        v.zoom * 100.0
                    ));
                });
                ui.separator();
                let avail = ui.available_size();
                let (rect, resp) = ui.allocate_exact_size(avail, egui::Sense::click_and_drag());
                if resp.dragged() {
                    v.offset += resp.drag_delta();
                }
                zoom_delta = ui.ctx().input(|i| i.smooth_scroll_delta.y);
                if resp.double_clicked() {
                    v.zoom = 1.0;
                    v.offset = egui::Vec2::ZERO;
                }
                if v.frames.is_empty() && !v.tried_anim {
                    v.tried_anim = true;
                    load_animation(ui.ctx(), &v.path, &mut v.frames);
                }
                if v.frames.is_empty() && v.tex.is_none() {
                    if let Ok(img) = image::open(&v.path) {
                        let rgba = img.to_rgba8();
                        let size = [rgba.width() as usize, rgba.height() as usize];
                        let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                        let tex = ui.ctx().load_texture(
                            v.path.display().to_string(),
                            color,
                            Default::default(),
                        );
                        v.tex = Some((tex, size));
                    }
                }
                if !v.frames.is_empty() {
                    let now = ui.ctx().input(|i| i.time);
                    if v.frame_at == 0.0 {
                        v.frame_at = now;
                    }
                    let delay = v.frames[v.frame_idx].1.max(0.02);
                    let mut elapsed = now - v.frame_at;
                    while elapsed >= delay as f64 {
                        elapsed -= delay as f64;
                        v.frame_idx = (v.frame_idx + 1) % v.frames.len();
                        v.frame_at = now - elapsed;
                    }
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_secs_f32(
                            (v.frames[v.frame_idx].1.max(0.02) as f64 - elapsed).max(0.0) as f32,
                        ));
                    let tex = &v.frames[v.frame_idx].0;
                    let size = tex.size_vec2();
                    let orig = egui::Vec2::new(size.x, size.y);
                    let fit = (avail.x / orig.x).min(avail.y / orig.y).min(1.0);
                    let scale = (fit * v.zoom).max(0.02);
                    let center = rect.center() + v.offset;
                    let img_rect = egui::Rect::from_center_size(center, orig * scale);
                    ui.painter().with_clip_rect(rect).image(
                        tex.id(),
                        img_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                } else if let Some((tex, size)) = &v.tex {
                    let orig = egui::Vec2::new(size[0] as f32, size[1] as f32);
                    let fit = (avail.x / orig.x).min(avail.y / orig.y).min(1.0);
                    let scale = (fit * v.zoom).max(0.02);
                    let sz = orig * scale;
                    let center = rect.center() + v.offset;
                    let img_rect = egui::Rect::from_center_size(center, sz);
                    ui.painter().with_clip_rect(rect).image(
                        tex.id(),
                        img_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                } else {
                    ui.label(tr(en, "无法解码该图片", "cannot decode image"));
                }
            });
        if zoom_delta.abs() > 0.1 {
            v.zoom = (v.zoom * (1.0 + zoom_delta * 0.0015)).clamp(0.05, 20.0);
        }
        if action_next != 0 && !v.siblings.is_empty() {
            let n = v.siblings.len() as i32;
            v.pos = ((v.pos as i32 + action_next).rem_euclid(n)) as usize;
            v.path = v.siblings[v.pos].clone();
            v.name = v
                .path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "image".into());
            v.tex = None;
            v.frames.clear();
            v.tried_anim = false;
            v.zoom = 1.0;
            v.offset = egui::Vec2::ZERO;
        }
        if save_as {
            let mut dialog = rfd::FileDialog::new().set_file_name(&v.name);
            if let Some(dir) = v.path.parent() {
                dialog = dialog.set_directory(dir);
            }
            if let Some(dest) = dialog.save_file() {
                match std::fs::copy(&v.path, &dest) {
                    Ok(_) => self.push_log(format!("已保存：{}", dest.display())),
                    Err(e) => self.push_log(format!("保存失败：{e}")),
                }
            }
        }
        if close {
            self.viewer = None;
        } else {
            self.viewer = Some(v);
        }
    }
}

/// Full-screen image viewer with zoom / pan / save / next-prev.
struct ImageViewer {
    path: std::path::PathBuf,
    name: String,
    zoom: f32,
    offset: egui::Vec2,
    tex: Option<(egui::TextureHandle, [usize; 2])>,
    /// animated frames (GIF/WebP): texture + delay seconds.
    frames: Vec<(egui::TextureHandle, f32)>,
    frame_at: f64,
    frame_idx: usize,
    tried_anim: bool,
    siblings: Vec<std::path::PathBuf>,
    pos: usize,
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if let Some(f) = dropped.first() {
            if let Some(path) = f.path.clone() {
                let target = if path.is_dir() && path.join("nt_db").is_dir() {
                    Some(path.join("nt_db"))
                } else if path.is_dir() && path.file_name().map(|n| n == "nt_db").unwrap_or(false) {
                    Some(path.clone())
                } else if path.is_file()
                    && path
                        .parent()
                        .map(|p| p.file_name().map(|n| n == "nt_db").unwrap_or(false))
                        .unwrap_or(false)
                {
                    path.parent().map(|p| p.to_path_buf())
                } else {
                    None
                };
                match target {
                    Some(dir) => {
                        self.db_dir = dir.display().to_string();
                        self.push_log(format!("拖入数据目录: {}", self.db_dir));
                    }
                    None => self.push_log("拖入的路径不是 QQ 的 nt_db 目录".into()),
                }
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.cleanup_on_exit {
            let freed = self.cleanup_temps();
            self.push_log(format!(
                "退出清理：释放 {}",
                crate::export::human_bytes(freed)
            ));
        }
        self.drain_events(ctx);
        // theme / zoom from settings
        let pref = match self.theme {
            1 => egui::ThemePreference::Light,
            2 => egui::ThemePreference::Dark,
            _ => egui::ThemePreference::System,
        };
        ctx.set_theme(pref);
        if (ctx.zoom_factor() - self.font_scale).abs() > 1e-3 {
            ctx.set_zoom_factor(self.font_scale);
        }
        // keyboard shortcuts
        let mut want_focus = false;
        let mut step = 0i32;
        let mut close = false;
        let mut reload = false;
        let mut do_export = false;
        ctx.input_mut(|i| {
            if i.consume_key(egui::Modifiers::CTRL, egui::Key::F) {
                want_focus = true;
            }
            if i.consume_key(egui::Modifiers::CTRL, egui::Key::ArrowDown) {
                step = 1;
            }
            if i.consume_key(egui::Modifiers::CTRL, egui::Key::ArrowUp) {
                step = -1;
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                close = true;
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::F5) {
                reload = true;
            }
            if i.consume_key(egui::Modifiers::CTRL, egui::Key::E) {
                do_export = true;
            }
        });
        if want_focus {
            if let Some(id) = self.search_id {
                ctx.memory_mut(|m| m.request_focus(id));
            }
        }
        if step != 0 {
            self.match_step(step);
        }
        if close {
            if self.viewer.is_some() {
                self.viewer = None;
            } else if self.selected.is_some() {
                self.selected = None;
            }
        }
        if reload && !self.busy && self.plain.is_some() && self.group_idx.is_some() {
            self.start_load();
        }
        if do_export && !self.busy && !self.messages.is_empty() {
            self.start_export();
        }
        self.settings_window(ctx);
        if self.viewer.is_none() {
            if let Ok(p) = std::env::var("QQNT_AUTO_VIEWER") {
                if !p.is_empty() {
                    self.open_viewer(std::path::PathBuf::from(p));
                }
            }
        }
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
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        self.side_panel(ui);
                    });
            });
        if self.selected.is_some() {
            egui::SidePanel::right("inspector")
                .resizable(true)
                .default_width(340.0)
                .width_range(260.0..=600.0)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            self.inspector(ui);
                        });
                });
        }
        egui::CentralPanel::default().show(ctx, |ui| self.central(ui));
        if self.busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if self.cloud_pending {
            self.cloud_pending = false;
            self.build_cloud();
            self.wordcloud_open = true;
        }
        self.viewer_ui(ctx);
        self.wordcloud_ui(ctx);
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

/// Path of a font inside the Windows font directory.
fn windir_font(name: &str) -> PathBuf {
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
    PathBuf::from(format!("{dir}\\Fonts\\{name}"))
}

/// System fonts that can render Chinese, best first.
///
/// Only fonts that really carry Han glyphs belong in this list: a Latin-only
/// family (DejaVu, Liberation, ...) silently turns every Chinese character
/// into a tofu box, so it must never end up here.
fn cjk_font_candidates() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Ok(custom) = std::env::var("QQNT_GUI_FONT") {
        let custom = custom.trim();
        if !custom.is_empty() {
            paths.push(PathBuf::from(custom));
        }
    }
    // Linux (Debian/Ubuntu, Arch, Fedora, openSUSE, ...)
    for path in [
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansSC-Regular.otf",
        "/usr/share/fonts/opentype/noto/NotoSansSC-Regular.otf",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/arphic/uming.ttc",
        "/usr/share/fonts/adobe-source-han-sans/SourceHanSansCN-Regular.otf",
    ] {
        paths.push(PathBuf::from(path));
    }
    // Windows
    for name in [
        "msyh.ttc",
        "msyhbd.ttc",
        "simhei.ttf",
        "simsun.ttc",
        "Deng.ttf",
    ] {
        paths.push(windir_font(name));
    }
    // macOS
    for path in [
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/Supplemental/Songti.ttc",
        "/Library/Fonts/Arial Unicode.ttf",
    ] {
        paths.push(PathBuf::from(path));
    }
    paths
}

/// Install a Chinese-capable font into the egui context.
///
/// Returns the path of the font that was loaded, if any.
fn install_fonts(ctx: &egui::Context) -> Option<String> {
    for path in cjk_font_candidates() {
        let Ok(data) = std::fs::read(&path) else {
            continue;
        };
        let index = pick_face_index(&data);
        // epaint panics on fonts it cannot parse, so screen them out first.
        if ab_glyph::FontRef::try_from_slice_and_index(&data, index).is_err() {
            continue;
        }
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "cjk".to_owned(),
            std::sync::Arc::new(egui::FontData {
                font: std::borrow::Cow::Owned(data),
                index,
                tweak: Default::default(),
            }),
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
        return Some(path.display().to_string());
    }
    None
}

/// Read a big-endian `u16` at `off`.
fn be_u16(data: &[u8], off: usize) -> Option<u16> {
    let b = data.get(off..off + 2)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

/// Read a big-endian `u32` at `off`.
fn be_u32(data: &[u8], off: usize) -> Option<u32> {
    let b = data.get(off..off + 4)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Number of faces inside a font file (1 for a plain `.ttf`/`.otf`).
fn face_count(data: &[u8]) -> usize {
    if data.starts_with(b"ttcf") {
        be_u32(data, 8).unwrap_or(0) as usize
    } else {
        1
    }
}

/// Table directory of one face inside a font file.
///
/// `face` selects the face of a font collection (`.ttc`/`.otc`); a plain font
/// file only has face 0.
fn face_tables(data: &[u8], face: usize) -> Option<Vec<([u8; 4], &[u8])>> {
    let base = if data.starts_with(b"ttcf") {
        if face >= face_count(data) {
            return None;
        }
        be_u32(data, 12 + face * 4)? as usize
    } else {
        if face != 0 {
            return None;
        }
        0
    };
    let num_tables = be_u16(data, base + 4)? as usize;
    if num_tables == 0 || num_tables > 512 {
        return None;
    }
    let mut tables = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let rec = base + 12 + i * 16;
        let tag = data.get(rec..rec + 4)?;
        let off = be_u32(data, rec + 8)? as usize;
        let len = be_u32(data, rec + 12)? as usize;
        let body = data.get(off..off + len)?;
        let mut tag4 = [0u8; 4];
        tag4.copy_from_slice(tag);
        tables.push((tag4, body));
    }
    Some(tables)
}

/// Family names recorded in the `name` table of one face.
fn face_names(data: &[u8], face: usize) -> Vec<String> {
    let Some(tables) = face_tables(data, face) else {
        return Vec::new();
    };
    let Some(name) = tables
        .iter()
        .find(|(tag, _)| tag == b"name")
        .map(|(_, body)| *body)
    else {
        return Vec::new();
    };
    let Some(count) = be_u16(name, 2) else {
        return Vec::new();
    };
    let Some(str_off) = be_u16(name, 4) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for i in 0..count as usize {
        let rec = 6 + i * 12;
        let (Some(platform), Some(name_id), Some(len), Some(off)) = (
            be_u16(name, rec),
            be_u16(name, rec + 6),
            be_u16(name, rec + 8),
            be_u16(name, rec + 10),
        ) else {
            continue;
        };
        if !matches!(name_id, 1 | 4 | 6 | 16) {
            continue;
        }
        let start = str_off as usize + off as usize;
        let Some(raw) = name.get(start..start + len as usize) else {
            continue;
        };
        let text = match platform {
            0 | 3 => decode_utf16(raw),
            1 => raw.iter().map(|&b| b as char).collect(),
            _ => continue,
        };
        out.push(text);
    }
    out
}

/// Decode UTF-16 (surrogate pairs included) into a `String`.
fn decode_utf16(raw: &[u8]) -> String {
    let mut units = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_be_bytes(*c));
    let mut out = String::new();
    while let Some(unit) = units.next() {
        let ch = if (0xD800..0xDC00).contains(&unit) {
            match units.next() {
                Some(low) if (0xDC00..0xE000).contains(&low) => {
                    let cp = 0x1_0000 + ((unit as u32 - 0xD800) << 10) + (low as u32 - 0xDC00);
                    char::from_u32(cp)
                }
                _ => None,
            }
        } else {
            char::from_u32(unit as u32)
        };
        out.push(ch.unwrap_or('\u{fffd}'));
    }
    out
}

/// Whether `word` appears as a standalone token in a lowercased font name.
fn has_token(lower: &str, word: &str) -> bool {
    lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|token| token == word)
}

/// How well a face fits Simplified Chinese (higher is better, 0 = no match).
fn face_score(names: &[String]) -> u8 {
    let mut score = 0u8;
    for name in names {
        let lower = name.to_lowercase();
        if lower.contains("mono") {
            continue; // monospaced faces look bad for body text
        }
        let s = if lower.contains("simplified")
            || has_token(&lower, "sc")
            || has_token(&lower, "cn")
        {
            3
        } else if has_token(&lower, "tc") || has_token(&lower, "hk") {
            2
        } else if has_token(&lower, "jp") || has_token(&lower, "kr") {
            1
        } else if lower.contains("cjk") || lower.contains("han sans") || lower.contains("hansans") {
            2
        } else {
            0
        };
        score = score.max(s);
    }
    score
}

/// Pick the face of a font file that renders Simplified Chinese.
///
/// Noto Sans CJK ships one face per region (JP/KR/SC/TC/HK) plus monospaced
/// variants; using the SC face keeps Chinese characters in their mainland
/// shapes instead of the Japanese ones.
fn pick_face_index(data: &[u8]) -> u32 {
    let mut best: Option<(u32, u8)> = None;
    for face in 0..face_count(data) {
        let score = face_score(&face_names(data, face));
        if score > 0 && best.is_none_or(|(_, best_score)| score > best_score) {
            best = Some((face as u32, score));
        }
    }
    best.map(|(index, _)| index).unwrap_or(0)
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
        text(
            t(day0, 19, 2),
            0,
            "示例群友·小明",
            "晚上好，今晚开黑吗？资料在 https://example.com/qqnt 这里 @示例群友·阿狸 记得看",
        ),
        text(t(day0, 19, 3), 1, "我", "可以，等我吃完饭"),
        image_msg(t(day0, 19, 40), 0, "示例群友·阿狸", "screenshot.png"),
        text(t(day0, 19, 41), 0, "示例群友·小明", "这图太真实了，笑死"),
        text(t(day0, 20, 5), 1, "我", "九点准时开，先睡一会儿"),
        text(t(day1, 0, 30), 0, "示例群友·小明", "人呢？都几点了"),
        text(t(day1, 0, 31), 0, "示例群友·阿狸", "来了来了，刚上线"),
        text(t(day1, 0, 32), 1, "我", "来了，开房吧"),
        text(t(day1, 21, 10), 0, "示例群友·阿狸", "今天这把打得漂亮"),
        text(t(day1, 21, 12), 1, "我", "明天继续"),
        text(
            t(day1, 21, 20),
            0,
            "示例群友·小明",
            "卫戍协议今晚终于过了，卫戍协议真好玩",
        ),
        text(
            t(day1, 21, 22),
            0,
            "示例群友·阿狸",
            "卫戍协议真的上头，明天继续卫戍协议",
        ),
        text(
            t(day1, 21, 26),
            1,
            "我",
            "卫戍协议打得我头大，卫戍协议明天再说",
        ),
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

#[cfg(unix)]
fn owner_spec() -> Result<String, String> {
    let uid = std::process::Command::new("id")
        .arg("-u")
        .output()
        .map_err(|e| e.to_string())?;
    let gid = std::process::Command::new("id")
        .arg("-g")
        .output()
        .map_err(|e| e.to_string())?;
    Ok(format!(
        "{}:{}",
        String::from_utf8_lossy(&uid.stdout).trim(),
        String::from_utf8_lossy(&gid.stdout).trim()
    ))
}

#[cfg(unix)]
fn which(cmd: &str) -> bool {
    std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {cmd} >/dev/null 2>&1"))
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(unix)]
fn write_askpass() -> Option<std::path::PathBuf> {
    let (prog, args) = if which("zenity") {
        ("zenity", "--password --title=QQNT")
    } else if which("kdialog") {
        ("kdialog", "--password QQNT")
    } else if which("yad") {
        ("yad", "--entry --hide-text --title=QQNT")
    } else {
        return None;
    };
    let path = std::env::temp_dir().join(format!("qqnt-askpass-{}.sh", std::process::id()));
    std::fs::write(&path, format!("#!/bin/sh\nexec {prog} {args}\n")).ok()?;
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
    Some(path)
}

/// Re-run ourselves as root through pkexec (polkit prompt) or sudo -A.
#[cfg(unix)]
fn elevated_extract(
    db: &std::path::Path,
    key_out: &std::path::Path,
    log: &mut dyn FnMut(String),
) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let args: Vec<String> = vec![
        "--cli".into(),
        "--extract-key".into(),
        "--db-dir".into(),
        db.display().to_string(),
        "--key-out".into(),
        key_out.display().to_string(),
        "--owner".into(),
        owner_spec()?,
    ];
    match std::process::Command::new("pkexec")
        .arg(&exe)
        .args(&args)
        .status()
    {
        Ok(st) if st.success() => {
            log("已通过 pkexec 完成内存读取".into());
            return Ok(());
        }
        Ok(st) => log(format!(
            "pkexec 未成功（退出码 {:?}），改用 sudo",
            st.code()
        )),
        Err(e) => log(format!("pkexec 不可用（{e}），改用 sudo")),
    }
    let askpass = write_askpass();
    if askpass.is_none() {
        log("未找到 zenity/kdialog，sudo 可能只能在终端里输入密码".into());
    }
    let mut cmd = std::process::Command::new("sudo");
    cmd.arg("-A").arg(&exe).args(&args);
    if let Some(ap) = &askpass {
        cmd.env("SUDO_ASKPASS", ap);
    }
    let st = cmd.status().map_err(|e| format!("sudo 启动失败: {e}"))?;
    if let Some(ap) = &askpass {
        let _ = std::fs::remove_file(ap);
    }
    if st.success() {
        log("已通过 sudo 完成内存读取".into());
        Ok(())
    } else {
        Err(format!(
            "提权读取失败（退出码 {:?}）。可在终端手动运行：\nsudo {} --cli --extract-key --db-dir {} --key-out {}",
            st.code(),
            exe.display(),
            db.display(),
            key_out.display()
        ))
    }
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
    fn face_score_prefers_simplified_chinese() {
        assert_eq!(super::face_score(&["Noto Sans CJK SC".into()]), 3);
        assert_eq!(super::face_score(&["Source Han Sans CN".into()]), 3);
        assert_eq!(super::face_score(&["Noto Sans CJK TC".into()]), 2);
        assert_eq!(super::face_score(&["Noto Sans CJK JP".into()]), 1);
        // Monospaced faces are skipped: they look bad for body text.
        assert_eq!(super::face_score(&["Noto Sans Mono CJK SC".into()]), 0);
        assert_eq!(super::face_score(&["WenQuanYi Micro Hei".into()]), 0);
    }

    #[test]
    fn candidate_fonts_cover_linux_distro_layouts() {
        let paths: Vec<String> = super::cjk_font_candidates()
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        // Arch
        assert!(paths.iter().any(|p| p.contains("noto-cjk/NotoSansCJK")));
        // Debian / Ubuntu
        assert!(paths
            .iter()
            .any(|p| p.contains("opentype/noto/NotoSansCJK")));
        assert!(paths
            .iter()
            .any(|p| p.contains("truetype/wqy/wqy-microhei")));
        // Arch's WenQuanYi layout
        assert!(paths.iter().any(|p| p.contains("wenquanyi/wqy-microhei")));
        // Windows / macOS
        assert!(paths.iter().any(|p| p.contains("msyh.ttc")));
        assert!(paths.iter().any(|p| p.contains("PingFang.ttc")));
    }

    /// The font that is actually installed must render Chinese, not tofu boxes.
    #[test]
    fn installed_font_rasterizes_chinese() {
        let ctx = egui::Context::default();
        let Some(path) = super::install_fonts(&ctx) else {
            return; // no Chinese font on this machine, nothing to check
        };
        let _ = ctx.run(Default::default(), |_| {}); // fonts need one frame first
        assert!(
            ctx.fonts(|f| f.has_glyph(&egui::FontId::proportional(14.0), '中')),
            "已安装字体无法渲染中文：{path}"
        );
    }

    /// Every candidate font that exists must be able to draw Chinese.
    ///
    /// Without this, a Latin-only family sneaking into the candidate list
    /// turns every Chinese character into a tofu box.
    #[test]
    fn candidate_fonts_render_chinese() {
        use ab_glyph::Font;
        for path in super::cjk_font_candidates() {
            let Ok(data) = std::fs::read(&path) else {
                continue; // not installed on this machine
            };
            let index = super::pick_face_index(&data);
            let Ok(font) = ab_glyph::FontRef::try_from_slice_and_index(&data, index) else {
                panic!("字体无法解析：{}", path.display());
            };
            assert_ne!(
                font.glyph_id('中').0,
                0,
                "字体缺少中文字形：{}",
                path.display()
            );
        }
    }
}
