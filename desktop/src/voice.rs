//! Voice message playback.
//!
//! QQNT stores voice messages as Tencent's SILK v3 ("`\x02#!SILK_V3`"), which
//! needs a dedicated decoder. Playable formats are handed to the system player;
//! SILK is converted to WAV with `silk_v3_decoder` when it is installed.

use std::path::{Path, PathBuf};

const PLAYABLE: &[&str] = &["wav", "mp3", "ogg", "flac", "m4a", "aac"];

/// Convert (if needed) and hand the voice message to the system player.
pub fn play(src: &Path, cache: &Path, log: &mut dyn FnMut(String)) -> Result<(), String> {
    let ext = src
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if PLAYABLE.contains(&ext.as_str()) {
        log(format!("playing {}", src.display()));
        return crate::app::open_path(src);
    }
    let wav = silk_to_wav(src, cache, log)?;
    log(format!("converted voice to {}", wav.display()));
    crate::app::open_path(&wav)
}

/// Convert a SILK/AMR (Tencent SILK) file to a 24 kHz mono 16-bit WAV.
pub fn silk_to_wav(
    src: &Path,
    cache: &Path,
    log: &mut dyn FnMut(String),
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(cache).map_err(|e| e.to_string())?;
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let wav = cache.join(format!("{stem}.wav"));
    if wav.is_file() {
        return Ok(wav);
    }
    let decoder = find_decoder().ok_or_else(|| {
        "未找到 silk_v3_decoder（SILK 解码器）。安装方法见 README「语音」一节：\
         从 github.com/kn007/silk-v3-decoder 编译后把 silk_v3_decoder 放进 PATH。"
            .to_string()
    })?;
    log(format!("decoding SILK with {}", decoder.display()));
    let pcm = cache.join(format!("{stem}.pcm"));
    let _ = std::fs::remove_file(&pcm);
    let attempts: [&[&str]; 2] = [&["-Fs_API", "24000"], &[]];
    let mut last_err = String::new();
    for extra in attempts {
        let out = std::process::Command::new(&decoder)
            .arg(src)
            .arg(&pcm)
            .args(extra)
            .output()
            .map_err(|e| format!("无法运行解码器: {e}"))?;
        if out.status.success()
            && pcm.is_file()
            && std::fs::metadata(&pcm)
                .map(|m| m.len() > 0)
                .unwrap_or(false)
        {
            let data = std::fs::read(&pcm).map_err(|e| e.to_string())?;
            let _ = std::fs::remove_file(&pcm);
            write_wav(&wav, &data, 24_000, 1)?;
            return Ok(wav);
        }
        last_err = format!(
            "silk_v3_decoder 退出码 {:?}: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Err(last_err)
}

fn find_decoder() -> Option<PathBuf> {
    for name in ["silk_v3_decoder", "silk-v3-decoder"] {
        if let Ok(out) = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("command -v {name}"))
            .output()
        {
            if out.status.success() {
                let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !p.is_empty() {
                    return Some(PathBuf::from(p));
                }
            }
        }
    }
    None
}

/// Write a minimal PCM WAV (16-bit little endian).
pub fn write_wav(path: &Path, pcm: &[u8], sample_rate: u32, channels: u16) -> Result<(), String> {
    let bits = 16u16;
    let block_align = channels * bits / 8;
    let byte_rate = sample_rate * block_align as u32;
    let data_len = pcm.len() as u32;
    let mut v = Vec::with_capacity(44 + pcm.len());
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes()); // PCM
    v.extend_from_slice(&channels.to_le_bytes());
    v.extend_from_slice(&sample_rate.to_le_bytes());
    v.extend_from_slice(&byte_rate.to_le_bytes());
    v.extend_from_slice(&block_align.to_le_bytes());
    v.extend_from_slice(&bits.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    v.extend_from_slice(pcm);
    std::fs::write(path, v).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_is_well_formed() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.wav");
        write_wav(&p, &[1u8, 2, 3, 4], 24_000, 1).unwrap();
        let bytes = std::fs::read(&p).unwrap();
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            24_000
        );
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 4);
        assert_eq!(bytes.len(), 48);
    }
}
