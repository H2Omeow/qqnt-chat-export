//! Database side: locate QQNT data, take a frozen snapshot, strip the 1024-byte
//! QQ header, replay the WAL, decrypt pages, then query with rusqlite.

use crate::crypto;
use crate::model::{self, Msg};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const NT_HEADER: u64 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatKind {
    Group,
    Friend,
}

#[derive(Clone, Debug)]
pub struct Chat {
    /// group number for groups, conversation id (40027) for friends
    pub id: i64,
    pub kind: ChatKind,
    pub name: String,
    pub count: i64,
    pub last_ts: i64,
    /// short preview of the newest message body
    pub last_text: String,
}

impl Chat {
    pub fn kind_tag(&self) -> &'static str {
        match self.kind {
            ChatKind::Group => "群",
            ChatKind::Friend => "好友",
        }
    }

    pub fn label(&self) -> String {
        format!("[{}] {}（{} 条）", self.kind_tag(), self.name, self.count)
    }
}

fn looks_like_nt_db(p: &Path) -> bool {
    p.join("nt_msg.db").exists() || p.join("group_info.db").exists()
}

/// Candidate QQNT `nt_db` directories, most likely first.
pub fn candidate_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push_if = |p: PathBuf| {
        if looks_like_nt_db(&p) && !out.contains(&p) {
            out.push(p);
        }
    };
    if let Some(home) = dirs::home_dir() {
        let qq = home.join(".config/QQ");
        if let Ok(rd) = std::fs::read_dir(&qq) {
            for e in rd.flatten() {
                let p = e.path().join("nt_db");
                push_if(p.clone());
                // some builds nest one more level
                if let Ok(rd2) = std::fs::read_dir(&p) {
                    for e2 in rd2.flatten() {
                        if e2.path().is_dir() {
                            push_if(e2.path().join("nt_db"));
                        }
                    }
                }
            }
        }
    }
    // Windows-ish locations (also harmless on Linux)
    if let Some(app) = dirs::data_dir() {
        for base in [
            app.join("Tencent/QQ"),
            app.join("Tencent/QQNT"),
            app.join("QQ"),
        ] {
            if let Ok(rd) = std::fs::read_dir(&base) {
                for e in rd.flatten() {
                    push_if(e.path().join("nt_db"));
                }
            }
        }
    }
    if let Some(docs) = dirs::document_dir() {
        let tf = docs.join("Tencent Files");
        if tf.is_dir() {
            let mut found = Vec::new();
            scan_for_nt_db(&tf, 5, &mut found);
            for p in found {
                push_if(p);
            }
        }
    }
    out
}

/// Depth-limited search for a directory named `nt_db` that holds `nt_msg.db`.
fn scan_for_nt_db(root: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if name == "nt_db" {
            if looks_like_nt_db(&p) && !out.contains(&p) {
                out.push(p);
            }
            continue;
        }
        if matches!(
            name.as_str(),
            "cache" | "temp" | "tmp" | "node_modules" | "crashpad" | "log" | "logs"
        ) {
            continue;
        }
        scan_for_nt_db(&p, depth - 1, out);
    }
}

pub fn detect_nt_db() -> Option<PathBuf> {
    candidate_dirs().into_iter().next()
}

/// Pause QQ processes (Linux) while copying; resumes on drop.
struct QqPause {
    #[cfg_attr(windows, allow(dead_code))]
    pids: Vec<u32>,
}

impl QqPause {
    fn new() -> QqPause {
        #[allow(unused_mut)]
        let mut pids = Vec::new();
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            let my_uid = std::fs::metadata("/proc/self").map(|m| m.uid()).ok();
            if let Ok(rd) = std::fs::read_dir("/proc") {
                for e in rd.flatten() {
                    let name = e.file_name();
                    let name = name.to_string_lossy();
                    if let Ok(pid) = name.parse::<u32>() {
                        let comm =
                            std::fs::read_to_string(e.path().join("comm")).unwrap_or_default();
                        // Only pause our own QQ processes (root's NapCat QQ can't be signalled anyway).
                        let mine = std::fs::metadata(e.path())
                            .map(|m| Some(m.uid()) == my_uid)
                            .unwrap_or(false);
                        if comm.trim() == "qq" && mine {
                            pids.push(pid);
                        }
                    }
                }
            }
            for pid in &pids {
                let _ = std::process::Command::new("kill")
                    .args(["-STOP", &pid.to_string()])
                    .stderr(std::process::Stdio::null())
                    .status();
            }
        }
        QqPause { pids }
    }
}

impl Drop for QqPause {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        for pid in &self.pids {
            let _ = std::process::Command::new("kill")
                .args(["-CONT", &pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
}

// ---------------------------------------------------------------- snapshot

/// Strip the 1024-byte QQ header and replay committed WAL frames into `dst`.
/// Used only for the small `settings.db` (key probing), never for nt_msg.
pub fn strip_db(src: &Path, wal_path: &Path, dst: &Path) -> Result<u64, String> {
    let total = std::fs::metadata(src).map_err(|e| e.to_string())?.len();
    if total <= NT_HEADER {
        return Err(format!("{} is too small", src.display()));
    }
    let pages = (total - NT_HEADER) / crypto::PAGE as u64;
    let (mut frames, _) = crypto::wal_pages(wal_path)?;
    let mut input = std::io::BufReader::with_capacity(
        1 << 20,
        std::fs::File::open(src).map_err(|e| e.to_string())?,
    );
    let mut skip = [0u8; NT_HEADER as usize];
    input.read_exact(&mut skip).map_err(|e| e.to_string())?;
    let mut out = std::io::BufWriter::with_capacity(
        1 << 20,
        std::fs::File::create(dst).map_err(|e| e.to_string())?,
    );
    let mut buf = vec![0u8; crypto::PAGE];
    for pgno in 1..=pages as u32 {
        input.read_exact(&mut buf).map_err(|e| e.to_string())?;
        match frames.remove(&pgno) {
            Some(frame) => out.write_all(&frame).map_err(|e| e.to_string())?,
            None => out.write_all(&buf).map_err(|e| e.to_string())?,
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    Ok(pages * crypto::PAGE as u64)
}

/// Strip `settings.db` into `work` so a key file can be verified against it.
pub fn strip_settings(db_dir: &Path, work: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    let src = db_dir.join("settings.db");
    if !src.exists() {
        return Err(format!("missing {}", src.display()));
    }
    let dst = work.join("settings.clear.db");
    strip_db(&src, &db_dir.join("settings.db-wal"), &dst)?;
    Ok(dst)
}

// ---------------------------------------------------------------- decrypt

/// Bookkeeping for incremental decryption: how far the WAL was applied.
#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
struct DecState {
    entries: std::collections::HashMap<String, DecEntry>,
}

#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
struct DecEntry {
    src_len: u64,
    wal_offset: u64,
}

fn state_path(work: &Path) -> PathBuf {
    work.join("decrypt_state.json")
}

fn load_state(work: &Path) -> DecState {
    std::fs::read_to_string(state_path(work))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_state(work: &Path, st: &DecState) {
    if let Ok(s) = serde_json::to_string_pretty(st) {
        let _ = std::fs::write(state_path(work), s);
    }
}

/// Stream-decrypt `db_dir` into `work`, overlaying committed WAL frames on the fly.
/// Peak disk is one decrypted database set: no stripped copies and no 2 GB snapshot.
pub fn decrypt_direct(
    db_dir: &Path,
    work: &Path,
    pass: &[u8],
    log: &mut dyn FnMut(String),
) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    decrypt_direct_with(db_dir, work, pass, log, true)
}

/// Incremental decryption that never suspends QQ (used by watch mode).
pub fn decrypt_direct_live(
    db_dir: &Path,
    work: &Path,
    pass: &[u8],
    log: &mut dyn FnMut(String),
) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    decrypt_direct_with(db_dir, work, pass, log, false)
}

fn decrypt_direct_with(
    db_dir: &Path,
    work: &Path,
    pass: &[u8],
    log: &mut dyn FnMut(String),
    pause_qq: bool,
) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    // Detect the page-crypto parameters (kdf_iter / HMAC algorithm) on the
    // settings database, so other QQ builds still decrypt.
    let mut params = crypto::Params::default();
    if let Ok(settings) = std::fs::read(work.join("settings.clear.db")) {
        if let Some(p) = crypto::detect_params(&settings, pass) {
            params = p;
            if p.kdf_iter != 4000 || p.sha256_hmac {
                log(format!(
                    "detected cipher params: kdf_iter={} hmac={}",
                    p.kdf_iter,
                    if p.sha256_hmac { "sha256" } else { "sha1" }
                ));
            }
        }
    }
    let guard = if pause_qq {
        std::thread::sleep(std::time::Duration::from_millis(120));
        Some(QqPause::new())
    } else {
        None
    };
    let mut outs: Vec<PathBuf> = Vec::new();
    for (name, label) in [
        ("nt_msg.db", "nt_msg"),
        ("group_info.db", "group_info"),
        ("profile_info.db", "profile_info"),
    ] {
        let src = db_dir.join(name);
        let wal = db_dir.join(format!("{}-wal", name));
        if !src.exists() {
            if label == "nt_msg" {
                return Err(format!("missing {}", src.display()));
            }
            log(format!("skip {} (missing)", label));
            outs.push(PathBuf::new());
            continue;
        }
        let dst = work.join(format!("{}.plain.db", label));
        let mut state = load_state(work);
        let src_len = std::fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
        let wal_len = std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0);
        if dst.exists() {
            if let Some(e) = state.entries.get(label).cloned() {
                if e.src_len == src_len && e.wal_offset == wal_len {
                    log(format!("reuse decrypted {}", label));
                    outs.push(dst);
                    continue;
                }
                if e.src_len == src_len && wal_len > e.wal_offset && wal_len >= 32 {
                    match crypto::apply_wal_incremental(
                        &dst,
                        &src,
                        &wal,
                        e.wal_offset,
                        NT_HEADER as usize,
                        pass,
                        params,
                    ) {
                        Ok(res) => {
                            log(format!(
                                "applied {} new WAL frame(s) to {} (db now {} pages)",
                                res.frames, label, res.db_size
                            ));
                            state.entries.insert(
                                label.to_string(),
                                DecEntry {
                                    src_len,
                                    wal_offset: res.wal_offset,
                                },
                            );
                            save_state(work, &state);
                            outs.push(dst);
                            continue;
                        }
                        Err(err) => log(format!(
                            "incremental WAL apply failed for {}: {}; doing a full decrypt",
                            label, err
                        )),
                    }
                }
            }
        }
        // Legacy fallback: reuse a plaintext copy that looks up to date.
        if let (Ok(m), Ok(md), Ok(mw)) = (
            std::fs::metadata(&dst),
            std::fs::metadata(&src),
            std::fs::metadata(&wal),
        ) {
            let dst_newer = m.modified().ok()
                >= md
                    .modified()
                    .ok()
                    .zip(mw.modified().ok())
                    .map(|(a, b)| a.max(b));
            if dst_newer
                && m.len()
                    >= (md.len().saturating_sub(NT_HEADER) / crypto::PAGE as u64)
                        * crypto::PAGE as u64
            {
                log(format!("reuse decrypted {}", label));
                outs.push(dst);
                continue;
            }
        }
        let t0 = std::time::Instant::now();
        let mut last = 0u64;
        let mut cb = |done: u64, all: u64| {
            if done == all || done - last >= 50_000 {
                last = done;
                log(format!("decrypting {}: {}/{} pages", label, done, all));
            }
        };
        let (pages, bad) = crypto::decrypt_db_with_wal(
            &src,
            &wal,
            &dst,
            NT_HEADER as usize,
            pass,
            params,
            &mut cb,
        )?;
        let bytes = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
        log(format!(
            "decrypted {} ({} pages, {} bad, {} in {:.1}s)",
            label,
            pages,
            bad,
            crate::export::human_bytes(bytes),
            t0.elapsed().as_secs_f64()
        ));
        state.entries.insert(
            label.to_string(),
            DecEntry {
                src_len,
                wal_offset: wal_len,
            },
        );
        save_state(work, &state);
        outs.push(dst);
    }
    drop(guard);
    Ok((outs[0].clone(), outs[1].clone(), outs[2].clone()))
}

/// New messages after `after_ts` for a group (or every group when `None`),
/// ordered by timestamp; used by `--watch` to tail the live database.
pub fn watch_new(
    nt_plain: &Path,
    group_id: Option<i64>,
    after_ts: i64,
) -> Result<Vec<(i64, crate::model::Msg)>, String> {
    let conn = open_ro(nt_plain)?;
    let cols = "\"40030\",\"40050\",\"40013\",\"40020\",\"40033\",\"40090\",\"40093\",\"40011\",\"40003\",\"40850\",\"40800\"";
    let (sql, param): (String, Option<i64>) = match group_id {
        Some(g) => (
            format!(
                "SELECT {cols} FROM group_msg_table WHERE \"40030\"=?1 AND \"40050\">?2 ORDER BY \"40050\", \"40003\" LIMIT 500"
            ),
            Some(g),
        ),
        None => (
            format!(
                "SELECT {cols} FROM group_msg_table WHERE \"40050\">?1 ORDER BY \"40050\", \"40003\" LIMIT 500"
            ),
            None,
        ),
    };
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("watch query: {e}"))?;
    let mut out = Vec::new();
    let mut rows = match (param, group_id) {
        (Some(g), _) => stmt.query(rusqlite::params![g, after_ts]),
        (None, _) => stmt.query(rusqlite::params![after_ts]),
    }
    .map_err(|e| format!("watch run: {e}"))?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let gid: i64 = row.get(0).map_err(|e| e.to_string())?;
        let body: Vec<u8> = row.get(10).map_err(|e| e.to_string())?;
        let cols: Vec<String> = (1..=9)
            .map(|i| match row.get_ref(i) {
                Ok(rusqlite::types::ValueRef::Text(t)) => String::from_utf8_lossy(t).to_string(),
                Ok(v) => match v {
                    rusqlite::types::ValueRef::Integer(n) => n.to_string(),
                    rusqlite::types::ValueRef::Real(f) => f.to_string(),
                    _ => String::new(),
                },
                Err(_) => String::new(),
            })
            .collect();
        if let Some(m) = crate::model::parse_row(&cols, body, None) {
            out.push((gid, m));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- queries

fn open_ro(path: &Path) -> Result<rusqlite::Connection, String> {
    rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("open {}: {}", path.display(), e))
}

/// List all known chats: groups (from group_info.db) and friends with history
/// (from profile_info.db + c2c_msg_table).
/// Turn a raw 40800 body into a short one-line preview.
fn preview_of(body: &[u8]) -> String {
    let parts = crate::model::decode_body(body);
    let mut text = String::new();
    for p in parts {
        let t = p.text.trim();
        if t.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(t);
        if text.chars().count() > 60 {
            break;
        }
    }
    let text: String = text.chars().take(60).collect();
    text.replace('\n', " ")
}

/// Return the three plaintext databases if all of them already exist.
pub fn plain_ready(work: &Path) -> Option<(PathBuf, PathBuf, PathBuf)> {
    let nt = work.join("nt_msg.plain.db");
    let gi = work.join("group_info.plain.db");
    let pf = work.join("profile_info.plain.db");
    if nt.is_file() && gi.is_file() && pf.is_file() {
        Some((nt, gi, pf))
    } else {
        None
    }
}

/// One global-search hit.
#[derive(Clone, Debug)]
pub struct SearchHit {
    pub chat: Chat,
    pub ts: i64,
    pub seq: i64,
    pub who: String,
    pub text: String,
}

/// Search message bodies across all chats using a byte-level prefilter on the
/// message-body column, then decode only the matching rows. Scans each table
/// once instead of once per chat.
pub fn search_messages(
    nt_plain: &Path,
    chats: &[Chat],
    needle: &str,
    limit: usize,
    log: &mut dyn FnMut(String),
) -> Result<Vec<SearchHit>, String> {
    if needle.trim().is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let conn = open_ro(nt_plain)?;
    let lowered = needle.to_lowercase();
    let mut lookup: std::collections::HashMap<(i64, u8), &Chat> = Default::default();
    for c in chats {
        let k = match c.kind {
            ChatKind::Group => 0u8,
            ChatKind::Friend => 1u8,
        };
        lookup.entry((c.id, k)).or_insert(c);
    }
    let mut out: Vec<SearchHit> = Vec::new();
    let mut per_chat: std::collections::HashMap<(i64, u8), usize> = Default::default();
    for (table, key_col, kind) in [
        ("group_msg_table", "`40030`", 0u8),
        ("c2c_msg_table", "`40027`", 1u8),
    ] {
        let sql = format!(
            "SELECT {key_col},`40050`,`40013`,`40020`,`40033`,`40090`,`40093`,\
             `40011`,`40003`,`40850`,`40800` FROM {table} \
             WHERE instr(`40800`, CAST(?1 AS BLOB)) > 0 \
             ORDER BY `40050` DESC LIMIT 20000"
        );
        let Ok(mut stmt) = conn.prepare(&sql) else {
            continue;
        };
        let Ok(mut rows) = stmt.query([needle.as_bytes()]) else {
            continue;
        };
        let mut scanned = 0usize;
        while let Ok(Some(row)) = rows.next() {
            scanned += 1;
            let chat_id: i64 = row
                .get::<_, Option<i64>>(0)
                .ok()
                .flatten()
                .or_else(|| {
                    row.get::<_, Option<String>>(0)
                        .ok()
                        .flatten()
                        .and_then(|v| v.parse().ok())
                })
                .unwrap_or(0);
            let Some(chat) = lookup.get(&(chat_id, kind)) else {
                continue;
            };
            let cols: Vec<String> = (1..10)
                .map(|i| {
                    row.get::<_, Option<String>>(i)
                        .ok()
                        .flatten()
                        .or_else(|| {
                            row.get::<_, Option<i64>>(i)
                                .ok()
                                .flatten()
                                .map(|v| v.to_string())
                        })
                        .unwrap_or_default()
                })
                .collect();
            let body: Vec<u8> = row.get::<_, Vec<u8>>(10).unwrap_or_default();
            let Some(m) = model::parse_row(&cols, body, None) else {
                continue;
            };
            let text = m.display_text();
            if !text.to_lowercase().contains(&lowered) {
                continue;
            }
            let key = (chat_id, kind);
            let n = per_chat.entry(key).or_insert(0);
            if *n >= 40 {
                continue;
            }
            *n += 1;
            out.push(SearchHit {
                chat: (*chat).clone(),
                ts: m.ts,
                seq: m.seq,
                who: m.sender_label(),
                text,
            });
            if out.len() >= limit {
                break;
            }
        }
        log(format!(
            "扫描 {}：{} 行匹配字节过滤，累计命中 {} 条",
            table,
            scanned,
            out.len()
        ));
        if out.len() >= limit {
            break;
        }
    }
    out.sort_by_key(|h| std::cmp::Reverse(h.ts));
    log(format!("搜索完成：命中 {} 条", out.len()));
    Ok(out)
}

pub fn load_chats(
    nt_plain: &Path,
    gi_plain: &Path,
    profile_plain: &Path,
) -> Result<Vec<Chat>, String> {
    let mut out: Vec<Chat> = Vec::new();

    // group counts + last message time
    let mut group_stats: std::collections::HashMap<i64, (i64, i64)> = Default::default();
    if let Ok(conn) = open_ro(nt_plain) {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT \"40030\", count(*), max(\"40050\") FROM group_msg_table GROUP BY \"40030\"",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                ))
            }) {
                for (id, c, ts) in rows.flatten() {
                    group_stats.insert(id, (c, ts.unwrap_or(0)));
                }
            }
        }
    }

    // newest message preview per chat
    let mut group_last: std::collections::HashMap<i64, String> = Default::default();
    let mut friend_last: std::collections::HashMap<i64, String> = Default::default();
    if let Ok(conn) = open_ro(nt_plain) {
        for (sql, map) in [
            (
                "SELECT g.\"40030\", g.\"40800\" FROM group_msg_table g JOIN (\
                 SELECT \"40030\" AS id, MAX(\"40050\") AS ts FROM group_msg_table GROUP BY \"40030\"\
                 ) m ON g.\"40030\"=m.id AND g.\"40050\"=m.ts",
                &mut group_last,
            ),
            (
                "SELECT c.\"40027\", c.\"40800\" FROM c2c_msg_table c JOIN (\
                 SELECT \"40027\" AS id, MAX(\"40050\") AS ts FROM c2c_msg_table GROUP BY \"40027\"\
                 ) m ON c.\"40027\"=m.id AND c.\"40050\"=m.ts",
                &mut friend_last,
            ),
        ] {
            if let Ok(mut stmt) = conn.prepare(sql) {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, Option<Vec<u8>>>(1)?))
                }) {
                    for (id, body) in rows.flatten() {
                        if let Some(body) = body {
                            map.entry(id).or_insert_with(|| preview_of(&body));
                        }
                    }
                }
            }
        }
    }

    if gi_plain.exists() {
        let conn = open_ro(gi_plain)?;
        let mut groups: Vec<(i64, String)> = Vec::new();
        // group_detail_info_ver1 is the table used by linuxqq 3.2.x
        for sql in [
            "SELECT \"60001\",\"60007\" FROM group_detail_info_ver1",
            "SELECT \"60001\",\"60007\" FROM group_list",
        ] {
            match conn.prepare(sql) {
                Ok(mut stmt) => {
                    let rows = stmt.query_map([], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1).unwrap_or_default(),
                        ))
                    });
                    if let Ok(rows) = rows {
                        for r in rows.flatten() {
                            if r.0 != 0 && !groups.iter().any(|g| g.0 == r.0) {
                                groups.push(r);
                            }
                        }
                    }
                    if !groups.is_empty() {
                        break;
                    }
                }
                Err(_) => continue,
            }
        }
        for (id, name) in groups {
            let (count, last_ts) = group_stats.get(&id).copied().unwrap_or((0, 0));
            out.push(Chat {
                id,
                kind: ChatKind::Group,
                name,
                count,
                last_ts,
                last_text: group_last.get(&id).cloned().unwrap_or_default(),
            });
        }
    }

    // friend names: uid -> remark / nick / qq
    let mut names: std::collections::HashMap<String, String> = Default::default();
    if profile_plain.exists() {
        if let Ok(conn) = open_ro(profile_plain) {
            if let Ok(mut stmt) =
                conn.prepare("SELECT \"1000\", \"1001\", \"1002\", \"20002\" FROM profile_info_v6")
            {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<i64>>(2)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    ))
                }) {
                    for (uid, remark, qq, nick) in rows.flatten() {
                        let label = if !remark.trim().is_empty() {
                            remark
                        } else if !nick.trim().is_empty() {
                            nick
                        } else if qq != 0 {
                            qq.to_string()
                        } else {
                            uid.clone()
                        };
                        names.insert(uid, label);
                    }
                }
            }
        }
    }

    if let Ok(conn) = open_ro(nt_plain) {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT \"40027\", MAX(NULLIF(\"40021\",'')), count(*), max(\"40050\") \
             FROM c2c_msg_table GROUP BY \"40027\"",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<i64>>(3)?.unwrap_or_default(),
                ))
            }) {
                for (conv, uid, count, last_ts) in rows.flatten() {
                    let name = names.get(&uid).cloned().unwrap_or_else(|| {
                        if uid.is_empty() {
                            format!("会话 {}", conv)
                        } else {
                            uid.clone()
                        }
                    });
                    out.push(Chat {
                        id: conv,
                        kind: ChatKind::Friend,
                        name,
                        count,
                        last_ts,
                        last_text: friend_last.get(&conv).cloned().unwrap_or_default(),
                    });
                }
            }
        }
    }

    // groups alphabetically, then friends by recency
    out.sort_by(|a, b| match (a.kind, b.kind) {
        (ChatKind::Group, ChatKind::Group) => a.name.cmp(&b.name),
        (ChatKind::Friend, ChatKind::Friend) => b.last_ts.cmp(&a.last_ts),
        (ChatKind::Group, ChatKind::Friend) => std::cmp::Ordering::Less,
        (ChatKind::Friend, ChatKind::Group) => std::cmp::Ordering::Greater,
    });
    Ok(out)
}

pub fn load_messages(
    nt_plain: &Path,
    chat: &Chat,
    start_ts: i64,
    log: &mut dyn FnMut(String),
) -> Result<Vec<Msg>, String> {
    let conn = open_ro(nt_plain)?;
    let (table, filter) = match chat.kind {
        ChatKind::Group => ("group_msg_table", "\"40030\""),
        ChatKind::Friend => ("c2c_msg_table", "\"40027\""),
    };
    let sql = format!(
        "SELECT \"40050\",\"40013\",\"40020\",\"40033\",\"40090\",\"40093\",\
         \"40011\",\"40003\",\"40850\",\"40800\" FROM {} \
         WHERE {}=?1 AND \"40050\">=?2 ORDER BY \"40050\",\"40003\"",
        table, filter
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("prepare: {}", e))?;
    let mut rows = stmt
        .query(rusqlite::params![chat.id, start_ts])
        .map_err(|e| format!("query: {}", e))?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let cols: Vec<String> = (0..9)
            .map(|i| {
                row.get::<_, Option<String>>(i)
                    .ok()
                    .flatten()
                    .or_else(|| {
                        row.get::<_, Option<i64>>(i)
                            .ok()
                            .flatten()
                            .map(|v| v.to_string())
                    })
                    .unwrap_or_default()
            })
            .collect();
        let body: Vec<u8> = row.get::<_, Vec<u8>>(9).unwrap_or_default();
        if let Some(m) = model::parse_row(&cols, body, Some(start_ts)) {
            out.push(m);
        }
        if out.len() % 5000 == 0 && !out.is_empty() {
            log(format!("loaded {} rows...", out.len()));
        }
    }
    Ok(out)
}

/// Load the raw 16-byte key from a file: either 16 raw bytes or 32 hex chars.
/// Total size of the QQ databases we are going to copy (db + WAL files).
pub fn data_size(db_dir: &Path) -> u64 {
    let mut total = 0u64;
    for name in [
        "nt_msg.db",
        "nt_msg.db-wal",
        "group_info.db",
        "profile_info.db",
        "settings.db",
    ] {
        if let Ok(m) = std::fs::metadata(db_dir.join(name)) {
            total += m.len();
        }
    }
    total
}

/// Free bytes on the filesystem holding `path` (Linux; None elsewhere).
pub fn free_bytes(path: &Path) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let p = if path.exists() {
            path.to_path_buf()
        } else {
            path.parent()?.to_path_buf()
        };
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

pub fn read_key_file(path: &Path) -> Result<[u8; 16], String> {
    let data = std::fs::read(path).map_err(|e| format!("read {}: {}", path.display(), e))?;
    parse_key_bytes(&data)
}

pub fn parse_key_bytes(data: &[u8]) -> Result<[u8; 16], String> {
    let s = String::from_utf8_lossy(data);
    let t = s.trim();
    if t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut key = [0u8; 16];
        for i in 0..16 {
            key[i] = u8::from_str_radix(&t[i * 2..i * 2 + 2], 16).map_err(|e| e.to_string())?;
        }
        return Ok(key);
    }
    let raw = data;
    if raw.len() >= 16 {
        let mut key = [0u8; 16];
        key.copy_from_slice(&raw[..16]);
        return Ok(key);
    }
    Err("key must be 16 raw bytes or 32 hex characters".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::wal_checksum;

    fn be(v: u32) -> [u8; 4] {
        v.to_be_bytes()
    }

    #[test]
    fn strip_db_replays_committed_wal_frames() {
        let dir = std::env::temp_dir().join(format!("qqnt-strip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("nt_msg.db");
        let wal_path = dir.join("nt_msg.db-wal");
        let dst = dir.join("out.db");

        let page = |fill: u8| vec![fill; 4096];
        let mut db = vec![0u8; 1024]; // QQ pseudo header
        db.extend_from_slice(&page(0x11));
        db.extend_from_slice(&page(0x22));
        std::fs::write(&src, &db).unwrap();

        let salt = [7u32, 9u32];
        let mut hdr = [0u8; 32];
        hdr[..4].copy_from_slice(&[0x37, 0x7f, 0x06, 0x83]);
        hdr[8..12].copy_from_slice(&be(4096));
        hdr[16..20].copy_from_slice(&be(salt[0]));
        hdr[20..24].copy_from_slice(&be(salt[1]));
        let state = wal_checksum(&hdr[..24], (0, 0), true);
        hdr[24..28].copy_from_slice(&be(state.0));
        hdr[28..32].copy_from_slice(&be(state.1));

        let newpage = page(0x33);
        let mut fh = [0u8; 24];
        fh[0..4].copy_from_slice(&be(2)); // page number
        fh[4..8].copy_from_slice(&be(2)); // database size after commit
        fh[8..12].copy_from_slice(&be(salt[0]));
        fh[12..16].copy_from_slice(&be(salt[1]));
        let ck = wal_checksum(&fh[..8], state, true);
        let ck = wal_checksum(&newpage, ck, true);
        fh[16..20].copy_from_slice(&be(ck.0));
        fh[20..24].copy_from_slice(&be(ck.1));

        let mut wal = hdr.to_vec();
        wal.extend_from_slice(&fh);
        wal.extend_from_slice(&newpage);
        std::fs::write(&wal_path, &wal).unwrap();

        let written = strip_db(&src, &wal_path, &dst).unwrap();
        assert_eq!(written, 2 * 4096);
        let out = std::fs::read(&dst).unwrap();
        assert_eq!(out.len(), 2 * 4096);
        assert_eq!(&out[..4096], &page(0x11)[..]);
        assert_eq!(&out[4096..], &page(0x33)[..]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// One row of `group_member3` for the member panel.
#[derive(Clone, Debug, Default)]
pub struct Member {
    pub uid: String,
    pub qq: String,
    pub card: String,
    pub role: i64,
    pub join_ts: i64,
    pub last_ts: i64,
}

impl Member {
    pub fn card_or_uid(&self) -> String {
        if !self.card.is_empty() {
            self.card.clone()
        } else if !self.qq.is_empty() {
            self.qq.clone()
        } else {
            self.uid.clone()
        }
    }
}

/// Load group members (uid, qq, card, role, join/last-speak timestamps).
pub fn load_members(group_info: &Path, group_id: i64) -> Vec<Member> {
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        group_info,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) else {
        return Vec::new();
    };
    let sql = "SELECT \"1000\",\"1002\",\"20002\",\"64002\",\"64007\",\"64008\" \
               FROM group_member3 WHERE \"60001\"=?1 ORDER BY CAST(\"64008\" AS INTEGER) DESC";
    let Ok(mut stmt) = conn.prepare(sql) else {
        return Vec::new();
    };
    let Ok(mut rows) = stmt.query([group_id]) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    while let Ok(Some(r)) = rows.next() {
        let uid = r
            .get::<_, Option<String>>(0)
            .ok()
            .flatten()
            .unwrap_or_default();
        if uid.is_empty() {
            continue;
        }
        out.push(Member {
            uid,
            qq: r
                .get::<_, Option<String>>(1)
                .ok()
                .flatten()
                .unwrap_or_default(),
            card: r
                .get::<_, Option<String>>(2)
                .ok()
                .flatten()
                .unwrap_or_default(),
            role: r
                .get::<_, Option<String>>(3)
                .ok()
                .flatten()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            join_ts: r.get::<_, Option<i64>>(4).ok().flatten().unwrap_or(0),
            last_ts: r.get::<_, Option<i64>>(5).ok().flatten().unwrap_or(0),
        });
    }
    out
}
