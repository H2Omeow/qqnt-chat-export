//! Message model: parse one `group_msg_table` row (fixed 10-column TSV order)
//! and decode the 40800 protobuf body into displayable parts.

use crate::wire::{self, WireVal};
use chrono::TimeZone;
use serde::Serialize;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Part {
    pub kind: String,
    pub text: String,
    /// md5 of the media payload (16 raw bytes or 32 hex chars in the message).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub md5: Option<String>,
    /// Original file name carried in the message (e.g. `E4659E7E.jpg`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Local absolute path for self-sent files (`::NTOSFull::/home/...`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local: Option<String>,
    /// Relative path under the export directory once the file has been copied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rel: Option<String>,
    /// Raw protobuf segment bytes, kept for the "raw data" viewer.
    #[serde(skip)]
    pub raw: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Msg {
    pub ts: i64,
    pub dir: i32,
    pub uid: String,
    pub qq: String,
    pub card: String,
    pub nick: String,
    pub seq: i64,
    pub reply_seq: i64,
    #[serde(skip)]
    pub parts: Vec<Part>,
}

impl Msg {
    pub fn sender_label(&self) -> String {
        if self.dir == 1 {
            "我".to_string()
        } else {
            self.sender().to_string()
        }
    }

    pub fn sender(&self) -> &str {
        if !self.card.trim().is_empty() {
            &self.card
        } else if !self.nick.trim().is_empty() {
            &self.nick
        } else if !self.qq.is_empty() {
            &self.qq
        } else {
            &self.uid
        }
    }

    pub fn display_text(&self) -> String {
        let mut s = String::new();
        for p in &self.parts {
            if !p.text.is_empty() {
                if !s.is_empty() {
                    s.push(' ');
                }
                s.push_str(&p.text);
            }
        }
        s
    }

    pub fn day(&self) -> String {
        chrono::Local
            .timestamp_opt(self.ts, 0)
            .single()
            .map(|t| t.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "?".into())
    }

    pub fn time(&self) -> String {
        chrono::Local
            .timestamp_opt(self.ts, 0)
            .single()
            .map(|t| t.format("%H:%M:%S").to_string())
            .unwrap_or_else(|| "?".into())
    }
}

fn text_of(f: &[(u64, u8, WireVal)], no: u64) -> Option<String> {
    wire::text_of(f, no)
}

/// Extract the media md5 (16 raw bytes, or 32 ASCII hex chars) from a content.
fn media_md5(f: &[(u64, u8, WireVal)]) -> Option<String> {
    let b = wire::bytes_of(f, 45406)?;
    if b.len() == 16 {
        let mut out = String::with_capacity(32);
        for x in b {
            out.push_str(&format!("{:02x}", x));
        }
        return Some(out);
    }
    let s = String::from_utf8_lossy(b).trim().to_ascii_lowercase();
    if s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()) {
        Some(s)
    } else {
        None
    }
}

/// Decode one MsgContent protobuf blob into a Part.
pub fn decode_content(blob: &[u8]) -> Part {
    let f = wire::parse_fields(blob);
    let ctype = wire::varint_of(&f, 45002).unwrap_or(0);
    let text = text_of(&f, 45101);
    let filename = wire::bytes_of(&f, 45402).and_then(wire::as_text);

    let mut p = match ctype {
        1 => Part {
            kind: "text".into(),
            text: text.unwrap_or_default(),
            ..Default::default()
        },
        2 => Part {
            kind: "image".into(),
            text: match filename.clone() {
                Some(f) => format!("[图片] {}", f),
                None => "[图片]".into(),
            },
            ..Default::default()
        },
        3 => Part {
            kind: "file".into(),
            text: format!("[文件] {}", filename.clone().unwrap_or_default()),
            ..Default::default()
        },
        4 => {
            let dur = wire::varint_of(&f, 45906).unwrap_or(0);
            Part {
                kind: "voice".into(),
                text: if dur > 0 {
                    format!("[语音 {}s]", dur)
                } else {
                    "[语音]".into()
                },
                ..Default::default()
            }
        }
        5 => Part {
            kind: "video".into(),
            text: match filename.clone() {
                Some(f) => format!("[视频] {}", f),
                None => "[视频]".into(),
            },
            ..Default::default()
        },
        6 => {
            let face = wire::bytes_of(&f, 47602)
                .and_then(wire::as_text)
                .unwrap_or_default();
            Part {
                kind: "face".into(),
                text: format!("[表情]{}", face),
                ..Default::default()
            }
        }
        7 => {
            let quoted = wire::bytes_of(&f, 47423)
                .and_then(|b| {
                    let q = wire::parse_fields(b);
                    text_of(&q, 45101)
                })
                .unwrap_or_else(|| "媒体消息".to_string());
            let nick = wire::bytes_of(&f, 47421)
                .and_then(wire::as_text)
                .or_else(|| wire::bytes_of(&f, 47415).and_then(wire::as_text))
                .unwrap_or_default();
            let short: String = quoted.chars().take(80).collect();
            Part {
                kind: "reply".into(),
                text: if nick.is_empty() {
                    format!("「回复：{}」", short)
                } else {
                    format!("「回复 {}：{}」", nick, short)
                },
                ..Default::default()
            }
        }
        8 => Part {
            kind: "system".into(),
            text: text_of(&f, 47713).unwrap_or_default(),
            ..Default::default()
        },
        9 => Part {
            kind: "redpacket".into(),
            text: "[红包/钱包]".into(),
            ..Default::default()
        },
        10 => {
            let brief = wire::bytes_of(&f, 47901)
                .and_then(wire::as_text)
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .map(|v| {
                    v.get("prompt")
                        .and_then(|x| x.as_str())
                        .or_else(|| v.get("title").and_then(|x| x.as_str()))
                        .unwrap_or("")
                        .to_string()
                })
                .unwrap_or_default();
            Part {
                kind: "forward".into(),
                text: format!("[合并转发] {}", brief),
                ..Default::default()
            }
        }
        11 => {
            let name = wire::bytes_of(&f, 80900)
                .and_then(wire::as_text)
                .unwrap_or_default();
            Part {
                kind: "sticker".into(),
                text: format!("[表情包]{}", name),
                ..Default::default()
            }
        }
        14 => Part {
            kind: "card".into(),
            text: "[卡片消息]".into(),
            ..Default::default()
        },
        16 => {
            let xml = wire::bytes_of(&f, 48602)
                .and_then(wire::as_text)
                .unwrap_or_default();
            let brief = xml
                .split("brief=\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .unwrap_or("");
            Part {
                kind: "forward_old".into(),
                text: format!("[聊天记录] {}", brief),
                ..Default::default()
            }
        }
        17 => {
            let mut names: Vec<String> = Vec::new();
            if let Some(card) = wire::bytes_of(&f, 48751) {
                let cf = wire::parse_fields(card);
                for (no, w, v) in &cf {
                    if *no == 48753 && *w == 2 {
                        if let WireVal::Bytes(item) = v {
                            let itf = wire::parse_fields(item);
                            if let Some(n) = wire::bytes_of(&itf, 48755).and_then(wire::as_text) {
                                names.push(n);
                            } else if let Some(n) =
                                wire::bytes_of(&itf, 48756).and_then(wire::as_text)
                            {
                                names.push(n);
                            }
                        }
                    }
                }
            }
            Part {
                kind: "gamecard".into(),
                text: format!(
                    "[卡片] {}",
                    names.iter().take(5).cloned().collect::<Vec<_>>().join("/")
                ),
                ..Default::default()
            }
        }
        _ => Part {
            kind: "other".into(),
            text: format!("[未知消息 {}]", ctype),
            ..Default::default()
        },
    };

    if matches!(ctype, 2..=5) {
        p.md5 = media_md5(&f);
        p.name = filename;
        p.local = wire::bytes_of(&f, 45954)
            .and_then(wire::as_text)
            .filter(|s| s.starts_with("::NTOSFull::"));
    }
    p.raw = Some(blob.to_vec());
    p
}

pub fn decode_body(body: &[u8]) -> Vec<Part> {
    let mut parts = Vec::new();
    for (no, w, v) in wire::parse_fields(body) {
        if no == 40800 && w == 2 {
            if let WireVal::Bytes(b) = v {
                parts.push(decode_content(&b));
            }
        }
    }
    parts
}

/// Build a Msg from query columns:
/// 0 ts, 1 dir, 2 uid, 3 qq, 4 card, 5 nick, 6 outer_type, 7 seq, 8 replied_seq, 9 body blob
pub fn parse_row(cols: &[String], body: Vec<u8>, drop_before: Option<i64>) -> Option<Msg> {
    if cols.len() < 9 {
        return None;
    }
    let ts: i64 = cols[0].parse().ok()?;
    if let Some(min) = drop_before {
        if ts < min {
            return None;
        }
    }
    let dir: i32 = cols[1].parse().unwrap_or(0);
    let seq: i64 = cols[7].parse().unwrap_or(0);
    let reply_seq: i64 = cols[8].parse().unwrap_or(0);
    let parts = decode_body(&body);
    Some(Msg {
        ts,
        dir,
        uid: cols[2].clone(),
        qq: cols[3].clone(),
        card: cols[4].clone(),
        nick: cols[5].clone(),
        seq,
        reply_seq,
        parts,
    })
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Stats {
    pub total: usize,
    pub senders: usize,
    pub days: Vec<(String, usize)>,
    pub kinds: Vec<(String, usize)>,
    pub top: Vec<(String, usize)>,
    /// message parts whose type could not be decoded (kind == "other")
    pub unknown: usize,
}

impl Stats {
    pub fn from(messages: &[Msg]) -> Stats {
        use std::collections::BTreeMap;
        let mut days: BTreeMap<String, usize> = BTreeMap::new();
        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        let mut top: BTreeMap<String, usize> = BTreeMap::new();
        for m in messages {
            *days.entry(m.day()).or_default() += 1;
            for p in &m.parts {
                *kinds.entry(p.kind.clone()).or_default() += 1;
            }
            *top.entry(m.sender_label()).or_default() += 1;
        }
        let mut topv: Vec<(String, usize)> = top.into_iter().collect();
        topv.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        Stats {
            total: messages.len(),
            senders: topv.len(),
            days: days.into_iter().collect(),
            kinds: kinds.into_iter().collect(),
            top: topv.into_iter().take(15).collect(),
            unknown: messages
                .iter()
                .map(|m| m.parts.iter().filter(|p| p.kind == "other").count())
                .sum(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(n: u64) -> Vec<u8> {
        let mut out = Vec::new();
        let mut n = n;
        while n >= 0x80 {
            out.push(((n & 0x7f) as u8) | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
        out
    }

    fn content_bytes(ctype: u64, text: &str) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend(varint(45002 << 3));
        b.extend(varint(ctype));
        if !text.is_empty() {
            b.extend(varint((45101 << 3) | 2));
            b.extend(varint(text.len() as u64));
            b.extend_from_slice(text.as_bytes());
        }
        b
    }

    #[test]
    fn text_and_image_parts() {
        let p = decode_content(&content_bytes(1, "你好"));
        assert_eq!(p.kind, "text");
        assert_eq!(p.text, "你好");

        let mut img = Vec::new();
        img.extend(varint(45002 << 3));
        img.extend(varint(2));
        img.extend(varint((45402 << 3) | 2));
        img.extend(varint(5));
        img.extend_from_slice(b"a.png");
        let p = decode_content(&img);
        assert_eq!(p.kind, "image");
        assert!(p.text.contains("a.png"), "got {:?}", p.text);
    }

    #[test]
    fn parse_row_ts_and_sender() {
        let cols = vec![
            "1796227201".to_string(), // ts
            "0".into(),
            "u_test".into(),
            "12345".into(),
            "群名片".into(),
            "昵称".into(),
            "2".into(),
            "7".into(),
            "0".into(),
        ];
        let body = {
            let c = content_bytes(1, "hello");
            let mut b = Vec::new();
            b.extend(varint((40800 << 3) | 2));
            b.extend(varint(c.len() as u64));
            b.extend(c);
            b
        };
        let m = parse_row(&cols, body, None).unwrap();
        assert_eq!(m.ts, 1796227201);
        assert_eq!(m.sender(), "群名片");
        assert_eq!(m.display_text(), "hello");
    }

    #[test]
    fn stats_counts_days_and_senders() {
        let mk = |ts: i64, sender: &str, text: &str| Msg {
            ts,
            card: sender.to_string(),
            parts: vec![Part {
                kind: "text".into(),
                text: text.into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let msgs = vec![
            mk(1796227200, "a", "x"),
            mk(1796227200, "b", "y"),
            mk(1796313600, "a", "z"),
        ];
        let s = Stats::from(&msgs);
        assert_eq!(s.total, 3);
        assert_eq!(s.senders, 2);
        assert_eq!(s.days.len(), 2);
        assert_eq!(s.top[0], ("a".to_string(), 2));
    }
}

/// Human-readable lines for forwarded-message parts: old template XML
/// (`<title>name: text</title>`) or the JSON prompt format.
pub fn forward_lines(p: &Part) -> Vec<String> {
    let mut out = Vec::new();
    match p.kind.as_str() {
        "forward" => {
            if let Some(raw) = &p.raw {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(raw) {
                    if let Some(t) = v["prompt"].as_str() {
                        out.push(t.to_string());
                    }
                    if let Some(msgs) = v["messages"].as_array() {
                        for m in msgs {
                            let who = m["40090"]
                                .as_str()
                                .or_else(|| m["40093"].as_str())
                                .unwrap_or("?");
                            let mut body = String::new();
                            match &m["40800"] {
                                serde_json::Value::Array(items) => {
                                    for it in items {
                                        if let Some(t) = it["45101"].as_str() {
                                            body.push_str(t);
                                        }
                                    }
                                }
                                serde_json::Value::String(s) => body.push_str(s),
                                _ => {}
                            }
                            if !body.is_empty() {
                                out.push(format!("{who}: {body}"));
                            }
                        }
                    }
                }
            }
        }
        "forward_old" => {
            let text = String::from_utf8_lossy(&p.raw.clone().unwrap_or_default()).to_string();
            let mut rest = text.as_str();
            while let Some(start) = rest.find("<title") {
                let after = &rest[start..];
                let Some(gt) = after.find('>') else { break };
                let body = &after[gt + 1..];
                let Some(end) = body.find("</title>") else {
                    break;
                };
                let line = html_unescape(&body[..end]);
                rest = &body[end + 8..];
                let t = line.trim();
                if t.is_empty()
                    || t.ends_with("聊天记录")
                    || (t.contains("条转发消息") && t.starts_with("查看"))
                {
                    continue;
                }
                out.push(t.to_string());
            }
        }
        _ => {}
    }
    out
}

fn html_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod forward_tests {
    use super::*;

    #[test]
    fn parses_old_forward_xml_titles() {
        let xml = r##"<?xml version='1.0'?><msg serviceID="35"><item><title color="#000" size="34">群聊的聊天记录</title><title color="#777" size="26">安芷: 你们说</title><title color="#777" size="26">安芷: A &amp; B</title><summary color="#808">查看8条转发消息</summary></item></msg>"##;
        let p = Part {
            kind: "forward_old".into(),
            text: "[转发]".into(),
            md5: None,
            name: None,
            local: None,
            rel: None,
            raw: Some(xml.as_bytes().to_vec()),
        };
        let lines = forward_lines(&p);
        assert_eq!(lines, vec!["安芷: 你们说", "安芷: A & B"]);
    }
}
