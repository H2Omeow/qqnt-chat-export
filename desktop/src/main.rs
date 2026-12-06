//! qqnt-desktop: cross-platform GUI/CLI for reading LinuxQQ / QQNT chat history
//! from the local SQLCipher databases, without modifying QQ.

mod analysis;
mod app;
mod crypto;
mod dbmod;
mod export;
mod keyfind;
mod media;
mod model;
mod repair;
mod state;
mod voice;
mod wire;

use crate::model::Stats;
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("qqnt-desktop {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return;
    }
    if args.iter().any(|a| a == "--cli") {
        if let Err(e) = run_cli(&args) {
            eprintln!("error: {}", e);
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = app::run() {
        eprintln!("failed to start GUI: {}", e);
        std::process::exit(1);
    }
}

fn print_help() {
    println!(
        "qqnt-desktop {}\n\n\
GUI:\n  qqnt-desktop\n\n\
CLI:\n  qqnt-desktop --cli [--db-dir DIR] [--key-file FILE]\n\
      [--group ID | --friend CONV | --chat ID] [--start YYYY-MM-DD]\n\
      [--out DIR] [--work DIR] [--list-chats]\n\
      [--since-last] [--like TEXT] [--regex] [--no-media]\n\
      [--end YYYY-MM-DD] [--type text|image|voice|video|file|system|other]\n\
      [--redact] [--single-html] [--pdf] [--forwards] [--repair-index]\n\
Root helper:\n  sudo qqnt-desktop --cli --extract-key [--db-dir DIR] [--key-out FILE]\n\
      [--owner UID:GID]\n\n\
Notes:\n\
  * --db-dir defaults to auto-detected QQNT nt_db directory.\n\
  * The key is read from --key-file, ~/.qqnt-key, or extracted from QQ memory.\n\
  * The QQ client is paused (SIGSTOP) for ~1s while taking the snapshot.\n",
        env!("CARGO_PKG_VERSION")
    );
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    let pos = args.iter().position(|a| a == name)?;
    args.get(pos + 1).cloned()
}

/// Root helper: extract the SQLCipher key from QQ memory and save it to a file.
/// Designed to be launched through pkexec/sudo, which is why it can also chown
/// the result back to the requesting user (`--owner UID:GID`).
fn run_extract_key(args: &[String], log: &mut dyn FnMut(String)) -> Result<(), String> {
    let db_dir = match arg_value(args, "--db-dir") {
        Some(p) => PathBuf::from(p),
        None => dbmod::detect_nt_db()
            .ok_or("could not auto-detect the QQNT nt_db directory; pass --db-dir")?,
    };
    let work = arg_value(args, "--work")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("qqnt-extract-key"));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    log(format!("database dir: {}", db_dir.display()));
    let settings = dbmod::strip_settings(&db_dir, &work)?;
    let key = keyfind::extract_key(&settings, log)?;
    let out = arg_value(args, "--key-out")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".qqnt-key")))
        .ok_or("cannot determine output path; pass --key-out")?;
    keyfind::write_key_file(&out, &key)?;
    if let Some(owner) = arg_value(args, "--owner") {
        let parts: Vec<&str> = owner.split(':').collect();
        if parts.len() == 2 {
            let (Ok(uid), Ok(gid)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) else {
                return Err(format!("bad --owner value {owner}"));
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::chown;
                chown(&out, Some(uid), Some(gid))
                    .map_err(|e| format!("chown {}: {e}", out.display()))?;
            }
            #[cfg(not(unix))]
            let _ = (uid, gid);
        }
    }
    println!("key saved to {}", out.display());
    Ok(())
}

fn run_cli(args: &[String]) -> Result<(), String> {
    let mut log = |s: String| println!("[qqnt] {}", s);

    if args.iter().any(|a| a == "--extract-key") {
        return run_extract_key(args, &mut log);
    }

    if let Some(settings) = arg_value(args, "--probe") {
        return run_probe(
            &PathBuf::from(settings),
            arg_value(args, "--key-file").map(PathBuf::from),
        );
    }

    let db_dir = match arg_value(args, "--db-dir") {
        Some(p) => PathBuf::from(p),
        None => dbmod::detect_nt_db()
            .ok_or("could not auto-detect the QQNT nt_db directory; pass --db-dir")?,
    };
    log(format!("database dir: {}", db_dir.display()));
    let work = match arg_value(args, "--work") {
        Some(p) => PathBuf::from(p),
        None => dirs::cache_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("qqnt-desktop/work"),
    };
    let key_file = arg_value(args, "--key-file").map(PathBuf::from);
    let out_dir = arg_value(args, "--out")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("qqnt-export"));

    let total = dbmod::data_size(&db_dir);
    // Streaming decryption only needs room for the decrypted databases.
    let need = total
        .saturating_add(total / 10)
        .saturating_add(256 * 1024 * 1024);
    let reused = dbmod::plain_ready(&work).is_some();
    if let Some(free) = dbmod::free_bytes(&work) {
        if !reused && free < need {
            return Err(format!(
                "磁盘剩余 {}，按数据库大小（{}）预计需要约 {} 临时空间；请清理磁盘或换一个 --work 目录",
                crate::export::human_bytes(free),
                crate::export::human_bytes(total),
                crate::export::human_bytes(need)
            ));
        }
        log(format!(
            "data dir: {} total, need about {} temp space",
            crate::export::human_bytes(total),
            crate::export::human_bytes(need)
        ));
    }

    let settings_clear = dbmod::strip_settings(&db_dir, &work)?;
    let key = keyfind::resolve_key(key_file.as_deref(), Some(&settings_clear), &mut log)?;
    let (nt_plain, gi_plain, profile_plain) =
        dbmod::decrypt_direct(&db_dir, &work, &key, &mut log)?;
    let chats = dbmod::load_chats(&nt_plain, &gi_plain, &profile_plain)?;

    if args.iter().any(|a| a == "--repair-index") {
        let dst = work.join("nt_msg_repaired.db");
        log(format!(
            "repairing {} -> {}",
            nt_plain.display(),
            dst.display()
        ));
        let (copied, skipped) = repair::repair_db(&nt_plain, &dst, &mut log)?;
        log(format!(
            "repaired: {} tables copied, {} objects skipped -> {}",
            copied,
            skipped,
            dst.display()
        ));
        return Ok(());
    }

    if args
        .iter()
        .any(|a| a == "--list-chats" || a == "--list-groups")
    {
        println!("{} chats:", chats.len());
        for c in &chats {
            println!("{:>12}  {}", c.id, c.label());
        }
        return Ok(());
    }

    let multi = args
        .iter()
        .any(|a| a == "--all-groups" || a == "--all-friends" || a == "--chats");
    if multi {
        let mut picked: Vec<(dbmod::ChatKind, i64, String)> = Vec::new();
        if args.iter().any(|a| a == "--all-groups") {
            picked.extend(
                chats
                    .iter()
                    .filter(|c| c.kind == dbmod::ChatKind::Group)
                    .map(|c| (c.kind, c.id, c.name.clone())),
            );
        }
        if args.iter().any(|a| a == "--all-friends") {
            picked.extend(
                chats
                    .iter()
                    .filter(|c| c.kind == dbmod::ChatKind::Friend)
                    .map(|c| (c.kind, c.id, c.name.clone())),
            );
        }
        if let Some(list) = arg_value(args, "--chats") {
            for part in list.split(',') {
                if let Ok(id) = part.trim().parse::<i64>() {
                    if let Some(c) = chats.iter().find(|c| c.id == id) {
                        picked.push((c.kind, c.id, c.name.clone()));
                    } else {
                        log(format!("skip unknown chat id {}", id));
                    }
                }
            }
        }
        if picked.is_empty() {
            return Err("no chats selected for the batch export".into());
        }
        // Forward every non-targeting flag to the child process.
        let mut passthrough: Vec<String> = Vec::new();
        let mut i = 0;
        let skip_value_next = |flag: &str| {
            matches!(
                flag,
                "--chats" | "--group" | "--friend" | "--chat" | "--out"
            )
        };
        while i < args.len() {
            let a = &args[i];
            if a == "--all-groups" || a == "--all-friends" {
                i += 1;
                continue;
            }
            if skip_value_next(a) {
                i += 2;
                continue;
            }
            passthrough.push(a.clone());
            i += 1;
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut ok = 0usize;
        let total_picked = picked.len();
        for (kind, id, name) in &picked {
            let dest = out_dir.join(format!(
                "{}-{}_{}",
                match kind {
                    dbmod::ChatKind::Group => "group",
                    dbmod::ChatKind::Friend => "friend",
                },
                id,
                sanitize(name)
            ));
            let mut cmd = std::process::Command::new(&exe);
            cmd.args(&passthrough);
            cmd.arg(match kind {
                dbmod::ChatKind::Group => "--group",
                dbmod::ChatKind::Friend => "--friend",
            });
            cmd.arg(id.to_string());
            cmd.arg("--out").arg(&dest);
            log(format!(
                "[batch] exporting {name} ({id}) -> {}",
                dest.display()
            ));
            match cmd.status() {
                Ok(st) if st.success() => ok += 1,
                Ok(st) => log(format!("[batch] {name} failed with {st}")),
                Err(e) => log(format!("[batch] {name} could not start: {e}")),
            }
        }
        log(format!(
            "batch done: {ok}/{total_picked} chats exported into {}",
            out_dir.display()
        ));
        return if ok == total_picked {
            Ok(())
        } else {
            Err(format!("{}/{} chats exported", ok, total_picked))
        };
    }

    let want = |flag: &str| -> Option<i64> {
        arg_value(args, flag).and_then(|v| v.parse::<i64>().ok().map(Some).unwrap_or(None))
    };
    let (chat, _kind) = if let Some(id) = want("--friend") {
        let c = chats
            .iter()
            .find(|c| c.kind == dbmod::ChatKind::Friend && c.id == id)
            .cloned()
            .ok_or_else(|| format!("no friend conversation with id {} (see --list-chats)", id))?;
        (c, "friend")
    } else if let Some(id) = want("--group") {
        let c = chats
            .iter()
            .find(|c| c.kind == dbmod::ChatKind::Group && c.id == id)
            .cloned()
            .ok_or_else(|| format!("no group with id {} (see --list-chats)", id))?;
        (c, "group")
    } else if let Some(id) = want("--chat") {
        let c = chats
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .ok_or_else(|| format!("no chat with id {} (see --list-chats)", id))?;
        (c, "chat")
    } else {
        return Err("one of --group/--friend/--chat is required (or use --list-chats)".into());
    };
    let since_last = args.iter().any(|a| a == "--since-last");
    let like = arg_value(args, "--like").map(|v| v.to_lowercase());
    let no_media = args.iter().any(|a| a == "--no-media");

    let start_str = arg_value(args, "--start").unwrap_or_else(|| {
        (chrono::Local::now().date_naive() - chrono::Duration::days(7))
            .format("%Y-%m-%d")
            .to_string()
    });
    let mut start_ts = {
        use chrono::TimeZone;
        let d = chrono::NaiveDate::parse_from_str(&start_str, "%Y-%m-%d")
            .map_err(|_| "--start must be YYYY-MM-DD".to_string())?;
        chrono::Local
            .from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap())
            .single()
            .ok_or("bad local time")?
            .timestamp()
    };
    let kind_tag = match chat.kind {
        dbmod::ChatKind::Group => "group",
        dbmod::ChatKind::Friend => "friend",
    };
    let state_key = state::key(kind_tag, chat.id);
    if since_last {
        if let Some(last) = state::load().chats.get(&state_key).copied() {
            start_ts = start_ts.max(last + 1);
            log(format!("incremental export from ts {}", start_ts));
        }
    }

    let name = chat.name.clone();
    let id = chat.id;
    let prefix = match chat.kind {
        dbmod::ChatKind::Group => "group",
        dbmod::ChatKind::Friend => "friend",
    };
    log(format!(
        "exporting {} {} ({}) from {}",
        prefix, id, name, start_str
    ));
    let mut msgs = dbmod::load_messages(&nt_plain, &chat, start_ts, &mut log)?;
    if let Some(pat) = like.as_deref() {
        if args.iter().any(|a| a == "--regex") {
            let re = regex::Regex::new(pat).map_err(|e| format!("invalid --like regex: {e}"))?;
            msgs.retain(|m| re.is_match(&m.display_text()) || re.is_match(&m.sender_label()));
        } else {
            msgs.retain(|m| m.display_text().to_lowercase().contains(pat));
        }
        log(format!(
            "filter --like {:?}: {} messages left",
            pat,
            msgs.len()
        ));
    }
    if let Some(end) = arg_value(args, "--end") {
        use chrono::TimeZone;
        let d = chrono::NaiveDate::parse_from_str(&end, "%Y-%m-%d")
            .map_err(|_| "--end must be YYYY-MM-DD".to_string())?;
        let end_ts = chrono::Local
            .from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap())
            .single()
            .ok_or("bad local time")?
            .timestamp()
            + 86400;
        msgs.retain(|m| m.ts < end_ts);
        log(format!(
            "filter --end {}: {} messages left",
            end,
            msgs.len()
        ));
    }
    if let Some(kind) = arg_value(args, "--type") {
        let kind = kind.to_lowercase();
        msgs.retain(|m| m.parts.iter().any(|p| kind_matches(&kind, &p.kind)));
        log(format!(
            "filter --type {}: {} messages left",
            kind,
            msgs.len()
        ));
    }
    let stats = Stats::from(&msgs);
    let redact = args.iter().any(|a| a == "--redact");
    let single = args.iter().any(|a| a == "--single-html");
    let pdf = args.iter().any(|a| a == "--pdf");
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;

    if !no_media && !msgs.is_empty() {
        if let Some(nt_data) = db_dir.parent().map(|p| p.join("nt_data")) {
            if nt_data.is_dir() {
                let index = media::MediaIndex::scan(&nt_data);
                let (copied, missing) = media::attach(&mut msgs, &index, &out_dir);
                log(format!(
                    "media: {} copied, {} not found locally",
                    copied, missing
                ));
            }
        }
    }

    if redact {
        msgs = export::redact_messages(&msgs);
        log("redacted digit runs".to_string());
    }
    let base = out_dir.join(format!("{}-{}_{}", prefix, id, sanitize(&name)));
    export::write_markdown(&msgs, &base.with_extension("md"), &name, id)?;
    if single {
        export::write_html_single(
            &msgs,
            &base.with_extension("single.html"),
            &name,
            &stats,
            id,
            &|p: &crate::model::Part| {
                p.rel
                    .as_ref()
                    .and_then(|r| std::fs::read(out_dir.join(r)).ok())
            },
        )?;
    }
    export::write_txt(&msgs, &base.with_extension("txt"))?;
    export::write_json(&msgs, &base.with_extension("json"))?;
    export::write_csv(&msgs, &base.with_extension("csv"))?;
    export::write_html(&msgs, &base.with_extension("html"), &name, &stats, id)?;
    export::write_xlsx(&msgs, &base.with_extension("xlsx"))?;
    if pdf {
        match export::html_to_pdf(&base.with_extension("html"), &base.with_extension("pdf")) {
            Ok(()) => log("pdf written".to_string()),
            Err(e) => log(format!("pdf failed: {e}")),
        }
    }
    export::write_stats(&stats, &base.with_extension("stats.json"))?;
    if args.iter().any(|a| a == "--forwards") {
        let n = export::write_forwards_dir(&msgs, &out_dir, &name)?;
        log(format!("wrote {} standalone forward page(s)", n));
    }
    let zipped = export::zip_media(&out_dir, &base.with_extension("media.zip")).unwrap_or(0);
    log(format!("packed {} media files into media.zip", zipped));
    if let Some(last) = msgs.iter().map(|m| m.ts).max() {
        state::mark(kind_tag, id, last);
    }
    if stats.unknown > 0 {
        println!("parsed with {} undecodable part(s)", stats.unknown);
    }
    println!(
        "done: {} messages, {} senders, {} days -> {}",
        stats.total,
        stats.senders,
        stats.days.len(),
        out_dir.display()
    );
    Ok(())
}

/// Fast crypto self-check: strip the header of settings.db, decrypt, open with SQLite.
fn kind_matches(group: &str, kind: &str) -> bool {
    match group {
        "text" => matches!(kind, "text" | "reply" | "forward" | "forward_old"),
        "image" => matches!(kind, "image" | "sticker" | "face"),
        "voice" => kind == "voice",
        "video" => kind == "video",
        "file" => kind == "file",
        "system" => kind == "system",
        "other" => matches!(kind, "other" | "card" | "gamecard" | "redpacket"),
        _ => true,
    }
}

fn run_probe(settings: &std::path::Path, key_file: Option<PathBuf>) -> Result<(), String> {
    let data =
        std::fs::read(settings).map_err(|e| format!("read {}: {}", settings.display(), e))?;
    if data.len() <= 1024 {
        return Err("file too small".into());
    }
    let tmp = std::env::temp_dir().join("qqnt-desktop-probe");
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let clear = tmp.join("settings.clear.db");
    std::fs::write(&clear, &data[1024..]).map_err(|e| e.to_string())?;
    let key = match key_file {
        Some(p) => dbmod::read_key_file(&p)?,
        None => {
            let home_key = dirs::home_dir().unwrap_or_default().join(".qqnt-key");
            dbmod::read_key_file(&home_key)?
        }
    };
    let plain = tmp.join("settings.plain.db");
    let params = std::fs::read(&clear)
        .ok()
        .and_then(|bytes| crypto::detect_params(&bytes, &key))
        .unwrap_or_default();
    let (pages, bad) = crypto::decrypt_db(&clear, &plain, &key, params, &mut |_, _| {})?;
    let conn = rusqlite::Connection::open_with_flags(
        &plain,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| e.to_string())?;
    let count: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    println!(
        "probe ok: decrypted {} pages ({} bad), sqlite_master objects={}",
        pages, bad, count
    );
    Ok(())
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
