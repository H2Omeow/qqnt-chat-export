//! Lightweight text analysis for the word-cloud view.
//!
//! Chinese has no whitespace, so the tokenizer emits CJK bigrams/trigrams
//! (with stop-word filtering) plus latin words; the layout uses a simple
//! spiral placement with a coarse occupancy grid to avoid dependencies.

use std::collections::HashMap;

const STOP: &[&str] = &[
    "的",
    "了",
    "是",
    "我",
    "你",
    "他",
    "她",
    "它",
    "们",
    "我们",
    "你们",
    "他们",
    "这",
    "那",
    "就",
    "不",
    "也",
    "都",
    "和",
    "与",
    "在",
    "有",
    "没有",
    "一个",
    "什么",
    "可以",
    "已经",
    "还是",
    "就是",
    "但是",
    "所以",
    "因为",
    "如果",
    "然后",
    "现在",
    "今天",
    "真的",
    "不是",
    "这个",
    "那个",
    "一下",
    "哈哈",
    "哈哈哈",
    "草",
    "啊",
    "吧",
    "呢",
    "吗",
    "哦",
    "嗯",
    "呀",
    "么",
    "着",
    "把",
    "被",
    "让",
    "给",
    "对",
    "会",
    "能",
    "要",
    "上",
    "下",
    "去",
    "来",
    "说",
    "看",
    "还",
    "又",
    "很",
    "太",
    "过",
    "得",
    "地",
    "到",
    "里",
    "中",
    "大",
    "小",
    "人",
    "好",
];

fn is_cjk(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c)
}

fn stop(s: &str) -> bool {
    STOP.contains(&s)
}

/// Count interesting tokens: CJK bigrams/trigrams and latin words.
#[allow(dead_code)]
pub fn tokenize(texts: impl Iterator<Item = String>) -> Vec<(String, u64)> {
    tokenize_min(texts, 3)
}

pub fn tokenize_min(texts: impl Iterator<Item = String>, min_count: u64) -> Vec<(String, u64)> {
    let mut counts: HashMap<String, u64> = HashMap::new();
    for text in texts {
        let chars: Vec<char> = text.chars().collect();
        // CJK runs -> all bigrams and trigrams that are not pure stop-words.
        let mut i = 0;
        while i < chars.len() {
            if !is_cjk(chars[i]) {
                i += 1;
                continue;
            }
            let mut j = i;
            while j < chars.len() && is_cjk(chars[j]) {
                j += 1;
            }
            let run: Vec<char> = chars[i..j].to_vec();
            for n in 2..=3usize {
                if run.len() < n {
                    continue;
                }
                for w in run.windows(n) {
                    let s: String = w.iter().collect();
                    if stop(&s) {
                        continue;
                    }
                    *counts.entry(s).or_insert(0) += 1;
                }
            }
            i = j;
        }
        // Latin words.
        let mut word = String::new();
        for c in text.chars() {
            if c.is_ascii_alphabetic() || c == '\'' {
                word.push(c.to_ascii_lowercase());
            } else {
                if word.len() >= 2 {
                    *counts.entry(word.clone()).or_insert(0) += 1;
                }
                word.clear();
            }
        }
        if word.len() >= 2 {
            *counts.entry(word).or_insert(0) += 1;
        }
    }
    let mut v: Vec<(String, u64)> = counts
        .into_iter()
        .filter(|(_, n)| *n >= min_count.max(1))
        .collect();
    v.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    v.truncate(120);
    v
}

#[derive(Clone, Debug)]
pub struct Placed {
    pub text: String,
    pub size: f32,
    pub x: f32,
    pub y: f32,
    pub color: [u8; 3],
}

const PALETTE: [[u8; 3]; 8] = [
    [230, 120, 120],
    [240, 170, 90],
    [220, 210, 110],
    [140, 200, 130],
    [120, 190, 210],
    [130, 160, 220],
    [180, 150, 220],
    [220, 140, 190],
];

/// Spiral placement with a coarse occupancy grid.
pub fn layout(words: &[(String, u64)], width: f32, height: f32) -> Vec<Placed> {
    let cell = 8.0;
    let mut grid = vec![false; ((width / cell) as usize + 1) * ((height / cell) as usize + 1)];
    let gw = (width / cell) as usize + 1;
    let max = words.first().map(|w| w.1).unwrap_or(1) as f32;
    let mut out = Vec::new();
    for (i, (text, count)) in words.iter().enumerate() {
        let size = 12.0 + 44.0 * (((*count as f32) / max).powf(0.45));
        let w = text.chars().count() as f32 * size * 0.72;
        let h = size * 1.15;
        let mut placed = false;
        let turns = 900;
        for t in 0..turns {
            let ang = 0.35 * t as f32;
            let r = 3.0 + 1.6 * t as f32;
            let cx = width / 2.0 + r * ang.cos();
            let cy = height / 2.0 + r * ang.sin() * 0.7;
            if cx - w / 2.0 < 2.0
                || cy - h / 2.0 < 2.0
                || cx + w / 2.0 > width - 2.0
                || cy + h / 2.0 > height - 2.0
            {
                continue;
            }
            let gx0 = ((cx - w / 2.0) / cell) as usize;
            let gy0 = ((cy - h / 2.0) / cell) as usize;
            let gx1 = ((cx + w / 2.0) / cell) as usize;
            let gy1 = ((cy + h / 2.0) / cell) as usize;
            let mut hit = false;
            for gy in gy0..=gy1.min(grid.len() / gw) {
                for gx in gx0..=gx1.min(gw - 1) {
                    if grid[gy * gw + gx] {
                        hit = true;
                        break;
                    }
                }
                if hit {
                    break;
                }
            }
            if hit {
                continue;
            }
            for gy in gy0..=gy1.min(grid.len() / gw) {
                for gx in gx0..=gx1.min(gw - 1) {
                    grid[gy * gw + gx] = true;
                }
            }
            out.push(Placed {
                text: text.clone(),
                size,
                x: cx,
                y: cy,
                color: PALETTE[i % PALETTE.len()],
            });
            placed = true;
            break;
        }
        if !placed {
            continue;
        }
    }
    out
}

/// Render the cloud to a standalone SVG document.
pub fn to_svg(placed: &[Placed], width: f32, height: f32) -> String {
    let w = width as u32;
    let h = height as u32;
    let mut s = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\"><rect width=\"100%\" height=\"100%\" fill=\"#1b1b1b\"/>"    );
    for p in placed {
        let (r, g, b) = (p.color[0], p.color[1], p.color[2]);
        s.push_str(&format!(
            r#"<text x="{x:.1}" y="{y:.1}" font-family="Noto Sans CJK SC, Source Han Sans, sans-serif" font-size="{size:.1}" fill="rgb({r},{g},{b})" text-anchor="middle">{}</text>"#,
            xml_escape(&p.text),
            x = p.x,
            y = p.y,
            size = p.size
        ));
    }
    s.push_str("</svg>");
    s
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_keeps_repeated_chinese_bigrams() {
        let texts = vec![
            "卫戍协议真好玩".to_string(),
            "卫戍协议又来了".to_string(),
            "卫戍协议还要玩".to_string(),
        ];
        let words = tokenize(texts.into_iter());
        assert!(words.iter().any(|(w, n)| w == "卫戍" && *n >= 3));
        assert!(!words.iter().any(|(w, _)| w == "的"));
    }

    #[test]
    fn layout_places_words_inside_bounds() {
        let words = vec![
            ("卫戍协议".to_string(), 40),
            ("明日方舟".to_string(), 20),
            ("exactly".to_string(), 5),
        ];
        let placed = layout(&words, 600.0, 400.0);
        assert!(!placed.is_empty());
        for p in &placed {
            assert!(p.x > 0.0 && p.x < 600.0 && p.y > 0.0 && p.y < 400.0);
        }
        let svg = to_svg(&placed, 600.0, 400.0);
        assert!(svg.contains("<svg") && svg.contains("卫戍协议"));
    }
}
