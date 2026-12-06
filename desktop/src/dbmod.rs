//! Database side: locate QQNT data, take a frozen snapshot, strip the 1024-byte
//! QQ header, replay the WAL, decrypt pages, then query with rusqlite.

use crate::crypto;
use crate::model::{self, Msg};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub const NT_HEADER: u64 = 1024;

pub struct Snapshot {
    pub nt_msg: PathBuf, // stripped, encrypted
    pub group_info: PathBuf,
    pub profile: PathBuf,
    pub settings: PathBuf,
}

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

// ---------------------------------------------------------------- path detect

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

// ---------------------------------------------------------------- snapshot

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

fn copy_stripped(src: &Path, dst: &Path) -> Result<u64, String> {
    let mut input = std::io::BufReader::with_capacity(
        4 << 20,
        std::fs::File::open(src).map_err(|e| format!("open {}: {}", src.display(), e))?,
    );
    let total = std::fs::metadata(src).map_err(|e| e.to_string())?.len();
    if total <= NT_HEADER {
        return Err(format!("{} is too small", src.display()));
    }
    let mut skip = NT_HEADER as usize;
    let mut out = std::io::BufWriter::with_capacity(
        4 << 20,
        std::fs::File::create(dst).map_err(|e| e.to_string())?,
    );
    let mut buf = vec![0u8; 4 << 20];
    loop {
        let n = input.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let data = if skip > 0 {
            let take = skip.min(n);
            skip -= take;
            &buf[take..n]
        } else {
            &buf[..n]
        };
        out.write_all(data).map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())?;
    Ok(total - NT_HEADER)
}

fn checksum(data: &[u8], init: (u32, u32), big_endian: bool) -> (u32, u32) {
    let mut s0 = init.0;
    let mut s1 = init.1;
    let mut off = 0usize;
    while off + 8 <= data.len() {
        let (x0, x1) = if big_endian {
            (
                u32::from_be_bytes(data[off..off + 4].try_into().unwrap()),
                u32::from_be_bytes(data[off + 4..off + 8].try_into().unwrap()),
            )
        } else {
            (
                u32::from_le_bytes(data[off..off + 4].try_into().unwrap()),
                u32::from_le_bytes(data[off + 4..off + 8].try_into().unwrap()),
            )
        };
        s0 = s0.wrapping_add(x0).wrapping_add(s1);
        s1 = s1.wrapping_add(x1).wrapping_add(s0);
        off += 8;
    }
    (s0, s1)
}

/// Apply committed WAL frames to the stripped database. Returns (applied, max_page).
fn replay_wal(db: &Path, wal_path: &Path) -> Result<(usize, u64), String> {
    let meta = std::fs::metadata(wal_path);
    let Ok(meta) = meta else {
        return Ok((0, 0));
    };
    if meta.len() < 32 {
        return Ok((0, 0));
    }
    let mut wal = std::io::BufReader::with_capacity(
        4 << 20,
        std::fs::File::open(wal_path).map_err(|e| e.to_string())?,
    );
    let mut header = [0u8; 32];
    wal.read_exact(&mut header).map_err(|e| e.to_string())?;
    if header[0] != 0x37 || header[1] != 0x7f || header[2] != 0x06 {
        return Err(format!("wal: bad magic {}", hex(&header[..4])));
    }
    let big_endian = header[3] == 0x83;
    let rd_u32 = |b: &[u8], off: usize| u32::from_be_bytes(b[off..off + 4].try_into().unwrap());
    let page_size = {
        let v = rd_u32(&header, 8) as usize;
        if v == 0 {
            4096
        } else {
            v
        }
    };
    let salt1 = rd_u32(&header, 16);
    let salt2 = rd_u32(&header, 20);
    let mut state = (rd_u32(&header, 24), rd_u32(&header, 28));

    let mut committed: Vec<(u32, Vec<u8>)> = Vec::new();

    let mut fh = [0u8; 24];
    loop {
        if wal.read_exact(&mut fh).is_err() {
            break;
        }
        let pgno = rd_u32(&fh, 0);
        let db_size = rd_u32(&fh, 4);
        let fs1 = rd_u32(&fh, 8);
        let fs2 = rd_u32(&fh, 12);
        let fc1 = rd_u32(&fh, 16);
        let fc2 = rd_u32(&fh, 20);
        let mut page = vec![0u8; page_size];
        if wal.read_exact(&mut page).is_err() {
            break;
        }
        if fs1 != salt1 || fs2 != salt2 {
            break;
        }
        let mut ck = checksum(&fh[..8], state, big_endian);
        ck = checksum(&page, ck, big_endian);
        if ck != (fc1, fc2) {
            break;
        }
        state = ck;
        if db_size != 0 {
            committed.push((pgno, page));
        }
    }

    let max_pg = committed.iter().map(|(p, _)| *p as u64).max().unwrap_or(0);
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(db)
        .map_err(|e| e.to_string())?;
    let size = file.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    if max_pg * page_size as u64 > size {
        file.set_len(max_pg * page_size as u64)
            .map_err(|e| e.to_string())?;
    }
    for (pgno, page) in &committed {
        file.seek(SeekFrom::Start((*pgno as u64 - 1) * page_size as u64))
            .map_err(|e| e.to_string())?;
        file.write_all(page).map_err(|e| e.to_string())?;
    }
    file.flush().ok();
    Ok((committed.len(), max_pg))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

/// Take a frozen snapshot of `db_dir` into `work`, stripping headers and replaying WAL.
pub fn snapshot(
    db_dir: &Path,
    work: &Path,
    log: &mut dyn FnMut(String),
) -> Result<Snapshot, String> {
    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    let guard = QqPause::new();
    std::thread::sleep(std::time::Duration::from_millis(120));

    let names = [
        "nt_msg.db",
        "group_info.db",
        "profile_info.db",
        "settings.db",
    ];
    let mut outs: Vec<PathBuf> = Vec::new();
    for name in names {
        let src = db_dir.join(name);
        if !src.exists() {
            if name == "nt_msg.db" {
                return Err(format!("missing {}", src.display()));
            }
            outs.push(PathBuf::new());
            continue;
        }
        let dst = work.join(format!("{}.clear.db", name.trim_end_matches(".db")));
        let bytes = copy_stripped(&src, &dst)?;
        let (applied, max_pg) = replay_wal(
            &dst,
            &db_dir.join(format!("{}.db-wal", name.trim_end_matches(".db"))),
        )?;
        log(format!(
            "{}: {} bytes stripped, wal applied={} max_page={}",
            name, bytes, applied, max_pg
        ));
        outs.push(dst);
    }
    drop(guard);

    Ok(Snapshot {
        nt_msg: outs[0].clone(),
        group_info: outs[1].clone(),
        profile: outs[2].clone(),
        settings: outs[3].clone(),
    })
}

// ---------------------------------------------------------------- decrypt

pub fn decrypt_all(
    snap: &Snapshot,
    work: &Path,
    pass: &[u8],
    log: &mut dyn FnMut(String),
) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let nt_plain = work.join("nt_msg.plain.db");
    let gi_plain = work.join("group_info.plain.db");
    let profile_plain = work.join("profile_info.plain.db");
    for (src, dst, label) in [
        (&snap.nt_msg, &nt_plain, "nt_msg"),
        (&snap.group_info, &gi_plain, "group_info"),
        (&snap.profile, &profile_plain, "profile_info"),
    ] {
        if !src.exists() {
            log(format!("skip {} (missing)", label));
            continue;
        }
        if dst.exists() {
            let same = std::fs::metadata(dst).map(|m| m.len()).ok()
                == std::fs::metadata(src).map(|m| m.len()).ok();
            if same {
                log(format!("reuse decrypted {}", label));
                continue;
            }
            log(format!("removing incomplete {}", label));
            let _ = std::fs::remove_file(dst);
        }
        let t0 = std::time::Instant::now();
        let total = std::fs::metadata(src).map_err(|e| e.to_string())?.len() / crypto::PAGE as u64;
        let mut last = 0u64;
        let (pages, bad) = crypto::decrypt_db(src, dst, pass, &mut |done, all| {
            if done == all || done - last >= 20_000 {
                last = done;
                log(format!("decrypting {}: {}/{} pages", label, done, all));
            }
        })?;
        log(format!(
            "decrypted {} ({} pages, {} bad, {} in {:.1}s)",
            label,
            pages,
            bad,
            crate::export::human_bytes(total * crypto::PAGE as u64),
            t0.elapsed().as_secs_f64()
        ));
        // The stripped-but-still-encrypted copy is no longer needed: dropping it
        // keeps the cache at ~half the size (2 GB per large database instead of 4).
        if dst.exists() {
            let _ = std::fs::remove_file(src);
        }
    }
    Ok((nt_plain, gi_plain, profile_plain))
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
