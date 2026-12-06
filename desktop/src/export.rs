//! Exporters: TXT (day sections), JSON, self-contained HTML, stats.

use crate::model::{Msg, Part, Stats};
use std::path::Path;

pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{:.0} {}", v, UNITS[i])
    } else {
        format!("{:.1} {}", v, UNITS[i])
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

pub fn write_txt(messages: &[Msg], path: &Path) -> Result<(), String> {
    use std::io::Write;
    let f = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut w = std::io::BufWriter::new(f);
    let mut day = String::new();
    for m in messages {
        if m.day() != day {
            day = m.day();
            writeln!(w, "\n=== {} ===", day).map_err(|e| e.to_string())?;
        }
        let mut line = format!("[{}] {}: {}", m.time(), m.sender_label(), m.display_text());
        for p in &m.parts {
            if let Some(rel) = &p.rel {
                line.push_str(&format!(" [媒体: {}]", rel));
            }
        }
        writeln!(w, "{}", line).map_err(|e| e.to_string())?;
        for p in &m.parts {
            if matches!(p.kind.as_str(), "forward" | "forward_old") {
                for line in crate::model::forward_lines(p) {
                    writeln!(w, "    > {}", line).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    w.flush().map_err(|e| e.to_string())?;
    Ok(())
}

pub fn write_json(messages: &[Msg], path: &Path) -> Result<(), String> {
    let arr: Vec<serde_json::Value> = messages
        .iter()
        .map(|m| {
            serde_json::json!({
                "ts": m.ts,
                "day": m.day(),
                "time": m.time(),
                "direction": m.dir,
                "uid": m.uid,
                "qq": m.qq,
                "card": m.card,
                "nick": m.nick,
                "sender": m.sender_label(),
                "seq": m.seq,
                "reply_seq": m.reply_seq,
                "text": m.display_text(),
                "parts": m.parts,
            })
        })
        .collect();
    let data = serde_json::to_string_pretty(&arr).map_err(|e| e.to_string())?;
    std::fs::write(path, data).map_err(|e| e.to_string())
}

pub fn write_stats(stats: &Stats, path: &Path) -> Result<(), String> {
    let data = serde_json::to_string_pretty(stats).map_err(|e| e.to_string())?;
    std::fs::write(path, data).map_err(|e| e.to_string())
}

/// Render one message part: inline media when a local file was copied.
type Embedder<'a> = &'a dyn Fn(&Part) -> Option<Vec<u8>>;

fn part_html(p: &Part, embed: Option<Embedder<'_>>) -> String {
    let data_uri = |bytes: &[u8]| -> String {
        let mime = mime_of(&p.rel).unwrap_or("application/octet-stream");
        format!("data:{};base64,{}", mime, b64(bytes))
    };
    match p.kind.as_str() {
        "image" => {
            if let Some(f) = embed {
                if let Some(bytes) = f(p) {
                    return format!(
                        "<img class=\"mimg\" src=\"{}\" loading=\"lazy\" alt=\"\">",
                        data_uri(&bytes)
                    );
                }
            }
            match &p.rel {
                Some(rel) => format!(
                    "<img class=\"mimg\" src=\"{}\" loading=\"lazy\" alt=\"\">",
                    escape(rel)
                ),
                None => escape(&p.text),
            }
        }
        "voice" => match &p.rel {
            Some(rel) => format!(
                "<audio controls preload=\"none\" src=\"{}\"></audio>",
                escape(rel)
            ),
            None => escape(&p.text),
        },
        "video" => match &p.rel {
            Some(rel) => format!(
                "<video controls preload=\"metadata\" class=\"mvid\" src=\"{}\"></video>",
                escape(rel)
            ),
            None => escape(&p.text),
        },
        "forward" | "forward_old" => {
            let lines = crate::model::forward_lines(p);
            let mut out = String::from("<details class=\"mfw\"><summary>");
            out.push_str(&escape(&p.text));
            out.push_str(&format!("（{} 条）</summary><div>", lines.len()));
            for line in lines {
                out.push_str("<div class=\"mfwline\">");
                out.push_str(&escape(&line));
                out.push_str("</div>");
            }
            out.push_str("</div></details>");
            out
        }
        "file" => match &p.rel {
            Some(rel) => format!(
                "<a class=\"mfile\" href=\"{}\" download>{}</a>",
                escape(rel),
                escape(&p.text)
            ),
            None => escape(&p.text),
        },
        _ => escape(&p.text),
    }
}

fn escape_md(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('*', "\\*")
        .replace('_', "\\_")
        .replace('[', "\\[")
        .replace(']', "\\]")
        .replace('`', "\\`")
}

fn mime_of(rel: &Option<String>) -> Option<&'static str> {
    let name = rel.as_deref()?.to_lowercase();
    let ext = name.rsplit('.').next()?;
    Some(match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(T[(b[0] >> 2) as usize] as char);
        out.push(T[(((b[0] & 0x03) << 4) | (b[1] >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(T[(((b[1] & 0x0f) << 2) | (b[2] >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(T[(b[2] & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn parts_html(m: &Msg, embed: Option<Embedder<'_>>) -> String {
    let mut out = String::new();
    for (i, p) in m.parts.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(&part_html(p, embed));
    }
    out
}

pub fn write_html(
    messages: &[Msg],
    path: &Path,
    title: &str,
    stats: &Stats,
    group_id: i64,
) -> Result<(), String> {
    write_html_impl(messages, path, title, stats, group_id, None)
}

/// Self-contained HTML: images are inlined as base64 data URIs.
pub fn write_html_single(
    messages: &[Msg],
    path: &Path,
    title: &str,
    stats: &Stats,
    group_id: i64,
    embed: &dyn Fn(&Part) -> Option<Vec<u8>>,
) -> Result<(), String> {
    write_html_impl(messages, path, title, stats, group_id, Some(embed))
}

fn write_html_impl(
    messages: &[Msg],
    path: &Path,
    title: &str,
    stats: &Stats,
    group_id: i64,
    embed: Option<Embedder<'_>>,
) -> Result<(), String> {
    let mut s = String::with_capacity(messages.len() * 220 + 8192);
    s.push_str("<!DOCTYPE html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">");
    s.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">");
    s.push_str(&format!("<title>{} · {}</title>", escape(title), group_id));
    s.push_str(
        r#"<style>
:root{--bg:#f7f7f9;--card:#fff;--text:#1f2328;--muted:#6b7280;--me:#2f6fed;--line:#e5e7eb}
@media (prefers-color-scheme:dark){:root{--bg:#16181d;--card:#20232a;--text:#e6e8ee;--muted:#98a1b3;--me:#6aa2ff;--line:#2e323c}}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--text);font:15px/1.6 -apple-system,"Segoe UI","PingFang SC","Noto Sans CJK SC",sans-serif}
header{position:sticky;top:0;z-index:2;background:var(--bg);border-bottom:1px solid var(--line);padding:14px 20px}
h1{margin:0;font-size:18px}
.meta{color:var(--muted);font-size:13px;margin-top:4px}
main{max-width:960px;margin:0 auto;padding:18px 20px 80px}
.day{margin:26px 0 8px;font-weight:600;color:var(--muted);border-bottom:1px dashed var(--line);padding-bottom:6px}
.msg{display:flex;gap:10px;padding:6px 10px;border-radius:8px}
.msg:hover{background:color-mix(in srgb,var(--card) 70%,transparent)}
.msg.me{background:color-mix(in srgb,var(--me) 7%,transparent)}
.t{color:var(--muted);font-variant-numeric:tabular-nums;font-size:13px;flex:0 0 72px;padding-top:2px}
.who{flex:0 0 130px;color:var(--me);font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.who.sys{color:var(--muted);font-weight:400}
.txt{white-space:pre-wrap;word-break:break-word;flex:1}
.search{width:100%;margin-top:8px;padding:8px 12px;border-radius:8px;border:1px solid var(--line);background:var(--card);color:var(--text)}
.hide{display:none}
.mimg{max-width:420px;max-height:320px;border-radius:6px;display:block;margin:4px 0}
.mvid{max-width:480px;border-radius:6px;display:block;margin:4px 0}
.mfile{color:var(--me)}\n.mfw{margin:2px 0;color:var(--muted);font-size:14px}\n.mfwline{padding-left:14px;color:var(--text)}
</style></head><body>"#,
    );
    s.push_str("<header><h1>");
    s.push_str(&escape(title));
    s.push_str(&format!("（{}）", group_id));
    s.push_str("</h1><div class=\"meta\">");
    s.push_str(&escape(&format!(
        "{} 条消息 · {} 人 · {} 天 · 导出时间 {}",
        stats.total,
        stats.senders,
        stats.days.len(),
        chrono::Local::now().format("%Y-%m-%d %H:%M")
    )));
    s.push_str("</div><input class=\"search\" id=\"q\" placeholder=\"搜索消息内容或昵称…\"></header><main id=\"list\">");
    if stats.unknown > 0 {
        s.push_str(&format!(
            "\n    <div class=\"sub\" style=\"color:#e07b39\">其中 {} 个消息段无法解析（已保留类型编号）</div>",
            stats.unknown
        ));
    }

    let mut day = String::new();
    for m in messages {
        if m.day() != day {
            day = m.day();
            s.push_str(&format!("<div class=\"day\">{}</div>", day));
        }
        let text = m.display_text();
        let cls = if m.dir == 1 || m.dir == 2 {
            "msg me"
        } else {
            "msg"
        };
        let is_sys = m.parts.iter().all(|p| p.kind == "system");
        s.push_str(&format!(
            "<div class=\"{}\" data-text=\"{}::{}>\"><span class=\"t\">{}</span>",
            cls,
            escape(&m.sender_label()),
            escape(&text),
            escape(&m.time())
        ));
        s.push_str(&format!(
            "<span class=\"who{}\">{}</span><span class=\"txt\">{}</span></div>",
            if is_sys { " sys" } else { "" },
            escape(&m.sender_label()),
            parts_html(m, embed)
        ));
    }
    s.push_str("</main><script>");
    s.push_str(
        r#"const q=document.getElementById('q'),list=document.getElementById('list');
q.addEventListener('input',()=>{const v=q.value.trim().toLowerCase();
document.querySelectorAll('.msg').forEach(el=>{el.classList.toggle('hide',v&&!el.dataset.text.toLowerCase().includes(v));});
document.querySelectorAll('.day').forEach(el=>{let n=el.nextElementSibling;let any=false;while(n&&n.classList.contains('msg')){if(!n.classList.contains('hide'))any=true;n=n.nextElementSibling;}el.classList.toggle('hide',!any);});});
"#,
    );
    s.push_str("</script></body></html>");
    std::fs::write(path, s).map_err(|e| e.to_string())
}

/// Mask long digit runs (QQ numbers, phone numbers) for screenshots/publishing.
pub fn redact_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.chars().count() >= 6 {
            out.push_str("******");
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            run.push(ch);
        } else {
            flush(&mut run, &mut out);
            out.push(ch);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// Clone messages with digit runs masked in text-like fields.
pub fn redact_messages(messages: &[Msg]) -> Vec<Msg> {
    messages
        .iter()
        .map(|m| {
            let mut m = m.clone();
            m.nick = redact_text(&m.nick);
            m.card = redact_text(&m.card);
            for p in &mut m.parts {
                p.text = redact_text(&p.text);
            }
            m
        })
        .collect()
}

/// Markdown export: day headings with one bullet per message.
pub fn write_markdown(
    messages: &[Msg],
    path: &Path,
    title: &str,
    group_id: i64,
) -> Result<(), String> {
    let mut out = String::with_capacity(messages.len() * 120 + 512);
    out.push_str(&format!("# {}（{}）\n\n", title, group_id));
    let mut day = String::new();
    for m in messages {
        if m.day() != day {
            day = m.day();
            out.push_str(&format!("\n## {}\n\n", day));
        }
        let who = if m.parts.iter().all(|p| p.kind == "system") {
            format!("*{}*", m.sender_label())
        } else {
            format!("**{}**", m.sender_label())
        };
        out.push_str(&format!("- `{}` {}：{}\n", m.time(), who, m.display_text()));
        for p in &m.parts {
            if matches!(p.kind.as_str(), "forward" | "forward_old") {
                for line in crate::model::forward_lines(p) {
                    out.push_str(&format!("  - {}\n", escape_md(&line)));
                }
            }
        }
    }
    std::fs::write(path, out).map_err(|e| e.to_string())
}

/// Excel workbook export (one sheet, styled header, auto width approximation).
pub fn write_xlsx(messages: &[Msg], path: &Path) -> Result<(), String> {
    use rust_xlsxwriter::{Format, Workbook};
    let mut wb = Workbook::new();
    let header = Format::new().set_bold().set_background_color(0xDDEBF7);
    let ws = wb.add_worksheet();
    let cols = [
        "日期",
        "时间",
        "时间戳",
        "方向",
        "发送者",
        "QQ",
        "UID",
        "序号",
        "回复序号",
        "类型",
        "文本",
    ];
    let mut widths = [10u16, 10, 12, 6, 18, 14, 30, 8, 8, 14, 80];
    for (c, name) in cols.iter().enumerate() {
        ws.write_string_with_format(0, c as u16, *name, &header)
            .map_err(|e| e.to_string())?;
    }
    for (r, m) in messages.iter().enumerate() {
        let row = r as u32 + 1;
        let kinds: Vec<&str> = m.parts.iter().map(|p| p.kind.as_str()).collect();
        let dir = match m.dir {
            1 | 2 => "本人",
            3 => "系统",
            _ => "他人",
        };
        let vals = [
            m.day(),
            m.time(),
            m.ts.to_string(),
            dir.to_string(),
            m.sender_label(),
            m.qq.clone(),
            m.uid.clone(),
            m.seq.to_string(),
            m.reply_seq.to_string(),
            kinds.join("|"),
            m.display_text(),
        ];
        for (c, v) in vals.iter().enumerate() {
            if c == 2 || c == 7 || c == 8 {
                ws.write_number(row, c as u16, v.parse::<f64>().unwrap_or(0.0))
                    .map_err(|e| e.to_string())?;
            } else {
                ws.write_string(row, c as u16, v)
                    .map_err(|e| e.to_string())?;
            }
            let want = (v.chars().count() as u16).clamp(6, 90);
            if want > widths[c] {
                widths[c] = want;
            }
        }
    }
    for (c, w) in widths.iter().enumerate() {
        ws.set_column_width(c as u16, *w)
            .map_err(|e| e.to_string())?;
    }
    wb.save(path).map_err(|e| e.to_string())
}

/// Convert a local HTML file to PDF with a headless Chromium-family browser.
pub fn html_to_pdf(html: &Path, pdf: &Path) -> Result<(), String> {
    let browser = find_browser().ok_or_else(|| {
        "未找到 Chromium/Chrome/Edge；PDF 导出需要其中之一（或改用打印为 PDF）".to_string()
    })?;
    let status = std::process::Command::new(&browser)
        .arg("--headless=new")
        .arg("--disable-gpu")
        .arg("--no-pdf-header-footer")
        .arg(format!("--print-to-pdf={}", pdf.display()))
        .arg(format!("file://{}", html.display()))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if status.success()
        && pdf.is_file()
        && std::fs::metadata(pdf)
            .map(|m| m.len() > 1024)
            .unwrap_or(false)
    {
        Ok(())
    } else {
        Err(format!("浏览器生成 PDF 失败（{}）", browser.display()))
    }
}

fn find_browser() -> Option<std::path::PathBuf> {
    const CANDIDATES: &[&str] = &[
        "chromium",
        "chromium-browser",
        "google-chrome",
        "google-chrome-stable",
        "microsoft-edge",
        "msedge",
        "chrome",
    ];
    for name in CANDIDATES {
        if let Some(p) = which(name) {
            return Some(p);
        }
    }
    let extra = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
        "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
    ];
    extra
        .iter()
        .map(std::path::PathBuf::from)
        .find(|p| p.is_file())
}

fn which(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    let mut dirs: Vec<std::path::PathBuf> = std::env::split_paths(&path).collect();
    if cfg!(windows) {
        if let Ok(extra) = std::env::var("PATH") {
            dirs.extend(std::env::split_paths(&extra));
        }
    }
    for dir in dirs {
        for ext in ["", ".exe"] {
            let cand = dir.join(format!("{}{}", name, ext));
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// CSV export: one row per message, UTF-8 with a BOM so Excel detects it.
pub fn write_csv(messages: &[Msg], path: &Path) -> Result<(), String> {
    fn esc(s: &str) -> String {
        if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    }
    let mut out =
        String::from("\u{feff}日期,时间,时间戳,方向,发送者,QQ,UID,序号,回复序号,类型,文本\n");
    for m in messages {
        let kinds: Vec<&str> = m.parts.iter().map(|p| p.kind.as_str()).collect();
        out.push_str(&esc(&m.day()));
        out.push(',');
        out.push_str(&m.time());
        out.push(',');
        out.push_str(&m.ts.to_string());
        out.push(',');
        out.push_str(&m.dir.to_string());
        out.push(',');
        out.push_str(&esc(&m.sender_label()));
        out.push(',');
        out.push_str(&esc(&m.qq));
        out.push(',');
        out.push_str(&esc(&m.uid));
        out.push(',');
        out.push_str(&m.seq.to_string());
        out.push(',');
        out.push_str(&m.reply_seq.to_string());
        out.push(',');
        out.push_str(&esc(&kinds.join("|")));
        out.push(',');
        out.push_str(&esc(&m.display_text()));
        out.push('\n');
    }
    std::fs::write(path, out).map_err(|e| e.to_string())
}

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
        }
        *slot = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

fn put16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// Pack `<out>/media/*` into a store-only zip (no external crates).
/// Export every merged/forwarded message as a standalone HTML page in
/// `<out_dir>/forwards/`. Returns how many pages were written.
pub fn write_forwards_dir(
    messages: &[Msg],
    out_dir: &Path,
    chat_name: &str,
) -> Result<usize, String> {
    let dir = out_dir.join("forwards");
    let mut count = 0usize;
    for m in messages {
        for (idx, p) in m.parts.iter().enumerate() {
            if !matches!(p.kind.as_str(), "forward" | "forward_old") {
                continue;
            }
            let lines = crate::model::forward_lines(p);
            if lines.is_empty() {
                continue;
            }
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let mut body = String::new();
            for line in &lines {
                body.push_str("<div class=\"fwd-line\">");
                body.push_str(&escape(line));
                body.push_str("</div>\n");
            }
            let title = format!("{} · {} · 合并转发", chat_name, m.day());
            let page = format!(
                "<!DOCTYPE html><html lang=\"zh\"><head><meta charset=\"utf-8\"><title>{}</title>\
<style>body{{background:#f6f7f9;color:#1b1c1e;font:15px/1.7 system-ui,sans-serif;margin:24px auto;max-width:860px;padding:0 16px}}\
h1{{font-size:18px}} .fwd-line{{background:#fff;border:1px solid #e4e6eb;border-radius:8px;padding:6px 10px;margin:6px 0;white-space:pre-wrap}}\
.meta{{color:#666;font-size:13px}}</style></head><body>\
<h1>{}</h1><p class=\"meta\">{} · {} · 合并转发（{} 条）</p>{}</body></html>",
                escape(&title),
                escape(&m.sender_label()),
                escape(&m.day()),
                escape(&m.time()),
                lines.len(),
                body
            );
            let name = format!("{}-{}-{}.html", m.day(), m.time().replace(':', ""), idx);
            std::fs::write(dir.join(name), page).map_err(|e| e.to_string())?;
            count += 1;
        }
    }
    Ok(count)
}

pub fn zip_media(out_dir: &Path, zip_path: &Path) -> Result<usize, String> {
    let media = out_dir.join("media");
    if !media.is_dir() {
        return Ok(0);
    }
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&media)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    if files.is_empty() {
        return Ok(0);
    }
    let mut data: Vec<u8> = Vec::new();
    let mut central: Vec<(String, u32, u32, u32)> = Vec::new();
    for f in &files {
        let Some(name) = f.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        let bytes = std::fs::read(f).map_err(|e| e.to_string())?;
        let crc = crc32(&bytes);
        let offset = data.len() as u32;
        let fname = format!("media/{name}");
        put32(&mut data, 0x0403_4B50);
        put16(&mut data, 20);
        put16(&mut data, 0x0800);
        put16(&mut data, 0);
        put16(&mut data, 0);
        put16(&mut data, 0);
        put32(&mut data, crc);
        put32(&mut data, bytes.len() as u32);
        put32(&mut data, bytes.len() as u32);
        put16(&mut data, fname.len() as u16);
        put16(&mut data, 0);
        data.extend_from_slice(fname.as_bytes());
        data.extend_from_slice(&bytes);
        central.push((fname, crc, bytes.len() as u32, offset));
    }
    let cd_start = data.len() as u32;
    for (name, crc, size, offset) in &central {
        put32(&mut data, 0x0201_4B50);
        put16(&mut data, 20);
        put16(&mut data, 20);
        put16(&mut data, 0x0800);
        put16(&mut data, 0);
        put16(&mut data, 0);
        put16(&mut data, 0);
        put32(&mut data, *crc);
        put32(&mut data, *size);
        put32(&mut data, *size);
        put16(&mut data, name.len() as u16);
        put16(&mut data, 0);
        put16(&mut data, 0);
        put16(&mut data, 0);
        put16(&mut data, 0);
        put32(&mut data, 0);
        put32(&mut data, *offset);
        data.extend_from_slice(name.as_bytes());
    }
    let cd_size = data.len() as u32 - cd_start;
    put32(&mut data, 0x0605_4B50);
    put16(&mut data, 0);
    put16(&mut data, 0);
    put16(&mut data, central.len() as u16);
    put16(&mut data, central.len() as u16);
    put32(&mut data, cd_size);
    put32(&mut data, cd_start);
    put16(&mut data, 0);
    std::fs::write(zip_path, data).map_err(|e| e.to_string())?;
    Ok(central.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(ts: i64, dir: i32, who: &str, parts: Vec<Part>) -> Msg {
        Msg {
            ts,
            dir,
            uid: String::new(),
            qq: String::new(),
            card: who.into(),
            nick: String::new(),
            seq: 0,
            reply_seq: 0,
            parts,
        }
    }

    fn text(kind: &str, s: &str) -> Part {
        Part {
            kind: kind.into(),
            text: s.into(),
            ..Default::default()
        }
    }

    #[test]
    fn txt_json_html_export() {
        let dir = std::env::temp_dir().join(format!("qqnt-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut img = text("image", "cat.jpg");
        img.rel = Some("media/cat.jpg".into());
        img.name = Some("cat.jpg".into());
        let msgs = vec![
            msg(
                1_797_000_000,
                0,
                "小明",
                vec![text("text", "第一行 <script>alert(1)</script>")],
            ),
            msg(1_797_003_600, 1, "我", vec![text("text", "晚安"), img]),
            msg(
                1_797_003_660,
                3,
                "系统",
                vec![text("system", "撤回了一条消息")],
            ),
        ];
        let day = msgs[0].day();
        assert!(!day.is_empty());
        let stats = Stats::from(&msgs);

        let txt_path = dir.join("m.txt");
        write_txt(&msgs, &txt_path).unwrap();
        let txt = std::fs::read_to_string(&txt_path).unwrap();
        assert!(
            txt.trim_start().starts_with(&format!("=== {day} ===")),
            "{txt}"
        );
        assert!(txt.contains("小明: 第一行"));
        assert!(txt.contains("[媒体: media/cat.jpg]"), "{txt}");

        let json_path = dir.join("m.json");
        write_json(&msgs, &json_path).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
        let arr = v.as_array().unwrap();
        assert_eq!(arr.len(), 3);
        assert_eq!(arr[0]["card"], "小明");
        assert_eq!(
            arr[0]["parts"][0]["text"],
            "第一行 <script>alert(1)</script>"
        );

        let stats_path = dir.join("stats.json");
        write_stats(&stats, &stats_path).unwrap();
        let sv: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&stats_path).unwrap()).unwrap();
        assert_eq!(sv["total"], 3);
        assert_eq!(sv["senders"], 3);

        let html_path = dir.join("m.html");
        write_html(&msgs, &html_path, "测试 & 导出", &stats, 42).unwrap();
        let html = std::fs::read_to_string(&html_path).unwrap();
        assert!(html.contains("测试 &amp; 导出"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("media/cat.jpg"));
        assert!(html.contains(&day));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_file_html_embeds_images_and_redacts() {
        use crate::model::Part;
        let dir = std::env::temp_dir().join(format!("qqnt-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let png = b"\x89PNG\r\n\x1a\n".to_vec();
        std::fs::write(dir.join("a.png"), &png).unwrap();
        let mut m = msg(
            1_797_000_000,
            0,
            "小明",
            vec![
                Part {
                    kind: "text".into(),
                    text: "我的 QQ 是 123456789，电话 13800138000".into(),
                    ..Default::default()
                },
                Part {
                    kind: "image".into(),
                    text: "[图片] a.png".into(),
                    rel: Some("a.png".into()),
                    ..Default::default()
                },
            ],
        );
        m.nick = "小明 987654321".into();
        let redacted = redact_messages(&[m.clone()]);
        assert!(redacted[0].nick.contains("******"));
        assert!(redacted[0].parts[0].text.contains("******"));
        assert!(!redacted[0].parts[0].text.contains("123456789"));

        let stats = Stats::from(&[m.clone()]);
        let path = dir.join("single.html");
        write_html_single(&[m], &path, "测试", &stats, 1, &|p: &Part| {
            p.rel.as_ref().and_then(|r| std::fs::read(dir.join(r)).ok())
        })
        .unwrap();
        let html = std::fs::read_to_string(&path).unwrap();
        assert!(html.contains("data:image/png;base64,"), "{html}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn csv_escapes_and_zip_packs() {
        let msgs = vec![msg(
            1_797_000_000,
            0,
            "a,b",
            vec![text("text", "line1\nline2")],
        )];
        let dir = std::env::temp_dir().join(format!("qqnt-export-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("media")).unwrap();
        std::fs::write(dir.join("media/aa.jpg"), b"abc").unwrap();
        std::fs::write(dir.join("media/bb.mp4"), b"video").unwrap();

        let csv = dir.join("m.csv");
        write_csv(&msgs, &csv).unwrap();
        let text = std::fs::read_to_string(&csv).unwrap();
        assert!(text.starts_with('\u{feff}'));
        assert!(text.contains("\"a,b\""), "{text}");
        assert!(text.contains("\"line1\nline2\""), "{text}");

        let zip = dir.join("m.media.zip");
        let n = zip_media(&dir, &zip).unwrap();
        assert_eq!(n, 2);
        let bytes = std::fs::read(&zip).unwrap();
        assert_eq!(&bytes[0..4], b"PK\x03\x04");
        assert_eq!(&bytes[14..18], &0x3524_41C2u32.to_le_bytes()); // crc32("abc")
        assert!(bytes.windows(4).any(|w| w == b"PK\x05\x06"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn forwards_dir_writes_pages() {
        let dir = tempfile::tempdir().unwrap();
        let xml = r##"<msg><item><title>群聊的聊天记录</title><title>Alice: hello</title><title>Bob: world</title></item></msg>"##;
        let part = Part {
            kind: "forward_old".into(),
            text: "[合并转发] demo".into(),
            raw: Some(xml.as_bytes().to_vec()),
            ..Default::default()
        };
        let msg = Msg {
            ts: 1_797_000_000,
            nick: "A".into(),
            seq: 1,
            parts: vec![part],
            ..Default::default()
        };
        let n = write_forwards_dir(&[msg], dir.path(), "demo").unwrap();
        assert_eq!(n, 1);
        let sub = dir.path().join("forwards");
        let file = std::fs::read_dir(&sub)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let html = std::fs::read_to_string(file).unwrap();
        assert!(html.contains("Alice: hello"), "{html}");
        assert!(!html.contains("群聊的聊天记录"), "{html}");
    }

    #[test]
    fn human_bytes_formats() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5.0 MB");
    }
}
