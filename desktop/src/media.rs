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
        MediaIndex { files }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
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
        assert!(idx
            .resolve("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
            .unwrap()
            .to_string_lossy()
            .contains("/Ori/"));
        assert!(idx
            .resolve("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
            .unwrap()
            .to_string_lossy()
            .contains("_720.jpg"));
        assert!(idx.resolve("cccccccccccccccccccccccccccccccc").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
