//! Media (image / voice / video / file) resolution.
//!
//! QQNT stores downloaded media under `<account>/nt_data/` with md5-based file
//! names, e.g. `Pic/2026-12/Ori/<md5>.jpg`, `Ptt/2026-12/Ori/<md5>.amr`,
//! `Video/2026-12/Ori/<md5>.mp4`; thumbnails use `<md5>_0.jpg` / `<md5>_720.jpg`.
//! Messages carry the md5 in field 45406 and the original name in 45402, which
//! lets us find the local file without any protocol call.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct MediaIndex {
    /// lowercase file name -> (preference score, path); Ori beats Thumb/Temp.
    files: HashMap<String, (u8, PathBuf)>,
    /// system emoji id ("283") -> local png/apng path.
    emoji: HashMap<String, PathBuf>,
    /// emoji name ("/宕机") -> emoji id, loaded from emoji-related/emoji.zip.
    emoji_names: HashMap<String, String>,
}

impl MediaIndex {
    pub fn scan(nt_data: &Path) -> Self {
        let mut files = HashMap::new();
        for sub in ["Pic", "Ptt", "Video", "File"] {
            let base = nt_data.join(sub);
            if base.is_dir() {
                walk(&base, 0, &mut files);
            }
        }
        let mut emoji = HashMap::new();
        let resource = nt_data.join("Emoji/BaseEmojiSyastems/EmojiSystermResource");
        if resource.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&resource) {
                for e in rd.flatten() {
                    if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                        continue;
                    }
                    let id = e.file_name().to_string_lossy().to_string();
                    if !id.chars().all(|c| c.is_ascii_digit()) {
                        continue;
                    }
                    for sub in ["png", "apng"] {
                        for ext in ["png", "webp", "gif"] {
                            let p = e.path().join(sub).join(format!("{id}.{ext}"));
                            if p.is_file() {
                                emoji.entry(id.clone()).or_insert(p);
                            }
                        }
                    }
                }
            }
        }
        let emoji_names = load_emoji_names(nt_data);
        MediaIndex {
            files,
            emoji,
            emoji_names,
        }
    }

    /// Resolve a face message name (e.g. `[表情]/宕机` or `/宕机`) to a local image.
    pub fn resolve_face(&self, text: &str) -> Option<PathBuf> {
        let name = text.rsplit_once(']').map(|(_, r)| r.trim()).unwrap_or(text);
        let name = if name.starts_with('/') {
            name.to_string()
        } else {
            format!("/{name}")
        };
        let id = self.emoji_names.get(&name)?;
        self.emoji.get(id).cloned()
    }

    /// Resolve a marketface/sticker part: QQ's "sticker" messages carry the
    /// same `[name]` namespace as system emoji, only rendered larger.
    pub fn resolve_sticker(&self, text: &str) -> Option<PathBuf> {
        let inner = text.strip_prefix("[表情包]").unwrap_or(text);
        let name = inner
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim();
        let name = if name.starts_with('/') {
            name.to_string()
        } else {
            format!("/{name}")
        };
        if let Some(id) = self.emoji_names.get(&name) {
            if let Some(p) = self.emoji.get(id) {
                return Some(p.clone());
            }
        }
        self.resolve_face(text)
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Find the on-disk file for a message md5 (32 lowercase hex chars).
    pub fn resolve(&self, md5: &str) -> Option<PathBuf> {
        let m = md5.to_ascii_lowercase();
        for ext in [
            "jpg", "jpeg", "png", "gif", "webp", "amr", "silk", "slk", "mp4", "mov", "m4a", "mp3",
            "ogg", "wav", "flac",
        ] {
            if let Some((_, p)) = self.files.get(&format!("{m}.{ext}")) {
                return Some(p.clone());
            }
        }
        // Thumbnails: <md5>_0.jpg, <md5>_720.jpg, <md5>_750.jpg, ...
        let mut best: Option<(u8, PathBuf)> = None;
        for (name, (score, path)) in &self.files {
            if let Some(rest) = name.strip_prefix(&m) {
                if rest.starts_with('_') {
                    let s = *score;
                    if best.as_ref().map(|(b, _)| s > *b).unwrap_or(true) {
                        best = Some((s, path.clone()));
                    }
                }
            }
        }
        best.map(|(_, p)| p)
    }
}

fn walk(dir: &Path, depth: usize, out: &mut HashMap<String, (u8, PathBuf)>) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if !name.ends_with("Temp") {
                walk(&p, depth + 1, out);
            }
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let lower_path = p.to_string_lossy().to_ascii_lowercase();
        let score: u8 = if lower_path.contains("/ori/") {
            3
        } else if lower_path.contains("/thumb/") {
            2
        } else {
            1
        };
        match out.get(&lower) {
            Some((old, _)) if *old >= score => {}
            _ => {
                out.insert(lower, (score, p));
            }
        }
    }
}

fn copy_once(media_dir: &Path, src: &Path, md5: &str) -> Result<String, String> {
    let ext = src
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_else(|| "bin".into());
    let name = format!("{}.{}", md5, ext);
    std::fs::create_dir_all(media_dir).map_err(|e| e.to_string())?;
    let dst = media_dir.join(&name);
    if !dst.exists() {
        std::fs::copy(src, &dst).map_err(|e| format!("copy {}: {}", src.display(), e))?;
    }
    Ok(format!("media/{}", name))
}

/// Resolve and copy the media files of every message into `<out>/media/`,
/// setting `Part::rel`. Returns `(copied, missing)`.
pub fn attach(
    messages: &mut [crate::model::Msg],
    index: &MediaIndex,
    out_dir: &Path,
) -> (usize, usize) {
    let media_dir = out_dir.join("media");
    let mut copied = 0;
    let mut missing = 0;
    for m in messages.iter_mut() {
        for p in m.parts.iter_mut() {
            if p.rel.is_some() {
                continue;
            }
            let Some(md5) = p.md5.clone() else { continue };
            if let Some(src) = index.resolve(&md5) {
                match copy_once(&media_dir, &src, &md5) {
                    Ok(rel) => {
                        p.rel = Some(rel);
                        copied += 1;
                    }
                    Err(_) => missing += 1,
                }
                continue;
            }
            // Self-sent files carry their absolute path in the message.
            let local = p
                .local
                .as_deref()
                .and_then(|s| s.strip_prefix("::NTOSFull::"))
                .map(PathBuf::from);
            if let Some(lp) = local {
                if lp.is_file() {
                    match copy_once(&media_dir, &lp, &md5) {
                        Ok(rel) => {
                            p.rel = Some(rel);
                            copied += 1;
                        }
                        Err(_) => missing += 1,
                    }
                    continue;
                }
            }
            missing += 1;
        }
    }
    (copied, missing)
}

/// Load the emoji name -> id table from `Emoji/emoji-related/emoji.zip`
/// (`words.json`; the index in that list is the emoji id).
fn load_emoji_names(nt_data: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let zip_path = nt_data.join("Emoji/emoji-related/emoji.zip");
    let plain = nt_data.join("Emoji/emoji-related/words.json");
    let data: Option<Vec<u8>> = if plain.is_file() {
        std::fs::read(&plain).ok()
    } else if zip_path.is_file() {
        std::fs::File::open(&zip_path)
            .ok()
            .and_then(|f| zip::ZipArchive::new(f).ok())
            .and_then(|mut z| {
                let mut buf = Vec::new();
                use std::io::Read;
                z.by_name("words.json").ok()?.read_to_end(&mut buf).ok()?;
                Some(buf)
            })
    } else {
        None
    };
    let Some(data) = data else { return out };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&data) else {
        return out;
    };
    let Some(words) = v.get("words").and_then(|w| w.as_array()) else {
        return out;
    };
    for (i, w) in words.iter().enumerate() {
        if let Some(name) = w.as_str() {
            out.entry(name.to_string()).or_insert_with(|| i.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_prefers_ori_and_thumb_fallback() {
        let base = std::env::temp_dir().join(format!("qqnt-media-test-{}", std::process::id()));
        let ori = base.join("Pic/2026-12/Ori");
        let thumb = base.join("Pic/2026-12/Thumb");
        std::fs::create_dir_all(&ori).unwrap();
        std::fs::create_dir_all(&thumb).unwrap();
        std::fs::write(ori.join("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.jpg"), b"x").unwrap();
        std::fs::write(thumb.join("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb_720.jpg"), b"y").unwrap();

        let idx = MediaIndex::scan(&base);
        let norm = |m: &str| idx.resolve(m).unwrap().to_string_lossy().replace('\\', "/");
        assert!(norm("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").contains("/Ori/"));
        assert!(norm("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").contains("_720.jpg"));
        assert!(idx.resolve("cccccccccccccccccccccccccccccccc").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn emoji_resolution_works() {
        let root = std::env::temp_dir().join(format!("qqnt-emoji-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let res = root.join("Emoji/BaseEmojiSyastems/EmojiSystermResource/2/png");
        std::fs::create_dir_all(&res).unwrap();
        std::fs::write(res.join("2.png"), b"fake").unwrap();
        let related = root.join("Emoji/emoji-related");
        std::fs::create_dir_all(&related).unwrap();
        std::fs::write(
            related.join("words.json"),
            r#"{"words":["/aaa","/bbb","/宕机"]}"#.as_bytes(),
        )
        .unwrap();
        let index = MediaIndex::scan(&root);
        let got = index.resolve_face("[表情]/宕机").unwrap();
        assert!(got.ends_with("2/png/2.png"), "got {got:?}");
        assert!(index.resolve_face("/nope").is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
