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
fn part_html(p: &Part) -> String {
    match p.kind.as_str() {
        "image" => match &p.rel {
            Some(rel) => format!(
                "<img class=\"mimg\" src=\"{}\" loading=\"lazy\" alt=\"\">",
                escape(rel)
            ),
            None => escape(&p.text),
        },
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

fn parts_html(m: &Msg) -> String {
    let mut out = String::new();
    for (i, p) in m.parts.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(&part_html(p));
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
.mfile{color:var(--me)}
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
            parts_html(m)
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
    fn human_bytes_formats() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5.0 MB");
    }
}
