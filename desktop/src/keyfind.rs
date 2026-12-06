//! Key extraction: scan QQ process memory for the 16-byte SQLCipher passphrase.
//!
//! Strategy (portable): collect printable 16-byte windows from readable
//! anonymous memory of QQ processes, filter to "password-like" strings, then
//! verify each candidate by decrypting page 1 of the stripped settings.db.

use crate::crypto;
use crate::dbmod;
use rayon::prelude::*;
use std::collections::HashSet;
use std::path::Path;

const MIN_LEN: usize = 16;
const MAX_CANDIDATES: usize = 3_000_000;

fn class_count(w: &[u8]) -> usize {
    let mut lower = false;
    let mut upper = false;
    let mut digit = false;
    let mut other = false;
    for &b in w {
        if b.is_ascii_lowercase() {
            lower = true;
        } else if b.is_ascii_uppercase() {
            upper = true;
        } else if b.is_ascii_digit() {
            digit = true;
        } else {
            other = true;
        }
    }
    [lower, upper, digit, other].iter().filter(|x| **x).count()
}

pub fn collect_candidates(buf: &[u8], out: &mut HashSet<[u8; 16]>) {
    let mut i = 0usize;
    while i < buf.len() {
        if buf[i] >= 0x21 && buf[i] <= 0x7e {
            let start = i;
            while i < buf.len() && buf[i] >= 0x21 && buf[i] <= 0x7e {
                i += 1;
            }
            if i - start >= MIN_LEN {
                for j in start..=(i - MIN_LEN) {
                    let w = &buf[j..j + MIN_LEN];
                    if class_count(w) >= 3 {
                        out.insert(w.try_into().unwrap());
                    }
                    if out.len() >= MAX_CANDIDATES {
                        return;
                    }
                }
            }
        } else {
            i += 1;
        }
    }
}

/// Runs that are exactly 16 printable chars (the real key shape); far fewer
/// candidates than sliding windows, and enough on most clients.
pub fn collect_candidates_exact(buf: &[u8], out: &mut HashSet<[u8; 16]>) {
    let mut i = 0usize;
    while i < buf.len() {
        if (0x21..=0x7e).contains(&buf[i]) {
            let start = i;
            while i < buf.len() && (0x21..=0x7e).contains(&buf[i]) {
                i += 1;
            }
            if i - start == MIN_LEN {
                let w = &buf[start..i];
                if class_count(w) >= 3 {
                    out.insert(w.try_into().unwrap());
                }
            }
        } else {
            i += 1;
        }
    }
}

/// Persist a recovered key as `0600` (16 bytes + newline).
pub fn write_key_file(path: &Path, key: &[u8; 16]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut f =
        std::fs::File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
    use std::io::Write;
    f.write_all(key).map_err(|e| e.to_string())?;
    f.write_all(b"\n").map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn load_verify_target(settings_clear: &Path) -> Result<([u8; 16], Vec<u8>), String> {
    let data = std::fs::read(settings_clear)
        .map_err(|e| format!("read {}: {}", settings_clear.display(), e))?;
    if data.len() < 16 + crypto::PAGE {
        return Err("settings.db is too small".into());
    }
    let salt: [u8; 16] = data[..16].try_into().unwrap();
    // Page 1 starts at offset 0 of the stripped file (the 16-byte salt is
    // part of page 1); pass the whole first page, not a shifted window.
    Ok((salt, data[..crypto::PAGE].to_vec()))
}

fn verify(
    candidates: HashSet<[u8; 16]>,
    salt: [u8; 16],
    page1: &[u8],
    log: &mut dyn FnMut(String),
) -> Option<[u8; 16]> {
    if candidates.is_empty() {
        return None;
    }
    let total = candidates.len();
    let cands: Vec<[u8; 16]> = candidates.into_iter().collect();
    let chunk = 200_000usize;
    let mut done = 0usize;
    while done < total {
        let end = (done + chunk).min(total);
        log(format!(
            "verifying {}/{} candidates ({} left)",
            done,
            total,
            total - done
        ));
        if let Some(k) = cands[done..end]
            .par_iter()
            .find_any(|c| crypto::verify_key(&salt, page1, &c[..]))
        {
            log("key found!".into());
            return Some(*k);
        }
        done = end;
    }
    log(format!("checked {} candidates, none matched", total));
    None
}

// ------------------------------------------------------------------- Linux

#[cfg(target_os = "linux")]
pub fn scan_processes(log: &mut dyn FnMut(String), exact: bool) -> HashSet<[u8; 16]> {
    let mut pids: Vec<u32> = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for e in rd.flatten() {
            if let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() {
                let comm = std::fs::read_to_string(e.path().join("comm")).unwrap_or_default();
                if comm.trim() != "qq" {
                    continue;
                }
                let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
                let cmd = String::from_utf8_lossy(&cmd);
                if cmd.contains("--type=") || cmd.contains("crashpad") || cmd.contains("zygote") {
                    continue;
                }
                pids.push(pid);
            }
        }
    }
    let mut main: Vec<u32> = Vec::new();
    let mut others: Vec<u32> = Vec::new();
    for pid in pids {
        let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap_or_default();
        if maps.contains("nt_qq") || maps.contains("nt_db") {
            main.push(pid);
        } else {
            others.push(pid);
        }
    }
    let mut pids = main;
    if pids.is_empty() {
        log("no qq process with nt_db mapped; falling back to all qq processes".into());
        pids = others;
    } else {
        log(format!(
            "main QQ pid(s) with database mapped: {pids:?} (skipped {} helper(s))",
            others.len()
        ));
    }
    log(format!(
        "scanning memory of {} qq process(es) {:?}",
        pids.len(),
        pids
    ));
    let mut regions: Vec<(u32, u64, u64)> = Vec::new();
    for pid in &pids {
        let maps = match std::fs::read_to_string(format!("/proc/{}/maps", pid)) {
            Ok(m) => m,
            Err(_) => continue,
        };
        for line in maps.lines() {
            let mut it = line.split_whitespace();
            let (Some(range), Some(perms)) = (it.next(), it.next()) else {
                continue;
            };
            if !perms.starts_with('r') {
                continue;
            }
            let path = line.split_whitespace().nth(5).unwrap_or("");
            // anonymous, heap, and java/zygote regions; skip file mappings
            let keep = path.is_empty() || path.starts_with('[');
            if !keep {
                continue;
            }
            let Some((a, b)) = range.split_once('-') else {
                continue;
            };
            let (Ok(a), Ok(b)) = (u64::from_str_radix(a, 16), u64::from_str_radix(b, 16)) else {
                continue;
            };
            if b > a {
                regions.push((*pid, a, b));
            }
        }
    }
    let total: u64 = regions.iter().map(|(_, a, b)| b - a).sum();
    log(format!(
        "{} readable regions, {} total",
        regions.len(),
        crate::export::human_bytes(total)
    ));

    regions
        .par_iter()
        .map(|(pid, start, end)| {
            let mut set = HashSet::new();
            let mut f = match std::fs::File::open(format!("/proc/{}/mem", pid)) {
                Ok(f) => f,
                Err(_) => return set,
            };
            let mut offset = *start;
            let mut chunk = vec![0u8; 4 << 20];
            while offset < *end {
                let want = ((*end - offset) as usize).min(chunk.len());
                use std::io::{Read, Seek, SeekFrom};
                if f.seek(SeekFrom::Start(offset)).is_err() {
                    break;
                }
                match f.read(&mut chunk[..want]) {
                    Ok(0) => break,
                    Ok(n) => {
                        if exact {
                            collect_candidates_exact(&chunk[..n], &mut set);
                        } else {
                            collect_candidates(&chunk[..n], &mut set);
                        }
                        offset += n as u64;
                    }
                    Err(_) => {
                        // skip unreadable area
                        offset += (4 << 20) as u64;
                    }
                }
                if set.len() >= MAX_CANDIDATES {
                    break;
                }
            }
            set
        })
        .reduce(HashSet::new, |mut a, b| {
            if a.len() < MAX_CANDIDATES {
                a.extend(b);
            }
            a
        })
}

// ----------------------------------------------------------------- Windows

#[cfg(windows)]
pub fn scan_processes(log: &mut dyn FnMut(String), exact: bool) -> HashSet<[u8; 16]> {
    let mut set = HashSet::new();
    let Ok(snap) = (unsafe {
        windows::Win32::System::Diagnostics::ToolHelp::CreateToolhelp32Snapshot(
            windows::Win32::System::Diagnostics::ToolHelp::TH32CS_SNAPPROCESS,
            0,
        )
    }) else {
        log("CreateToolhelp32Snapshot failed".into());
        return set;
    };
    let mut entry = windows::Win32::System::Diagnostics::ToolHelp::PROCESSENTRY32W {
        dwSize: std::mem::size_of::<windows::Win32::System::Diagnostics::ToolHelp::PROCESSENTRY32W>(
        ) as u32,
        ..Default::default()
    };
    if unsafe { windows::Win32::System::Diagnostics::ToolHelp::Process32FirstW(snap, &mut entry) }
        .is_ok()
    {
        loop {
            let name = String::from_utf16_lossy(&entry.szExeFile);
            let name = name.trim_end_matches('\0').to_ascii_lowercase();
            if name == "qq.exe" || name.starts_with("qq") {
                if let Some(regions) = windows_regions(entry.th32ProcessID) {
                    log(format!("scanning pid {} ({})", entry.th32ProcessID, name));
                    for (addr, size) in regions {
                        if set.len() >= MAX_CANDIDATES {
                            break;
                        }
                        if let Some(buf) = windows_read(entry.th32ProcessID, addr, size) {
                            if exact {
                                collect_candidates_exact(&buf, &mut set);
                            } else {
                                collect_candidates(&buf, &mut set);
                            }
                        }
                    }
                }
            }
            if unsafe {
                windows::Win32::System::Diagnostics::ToolHelp::Process32NextW(snap, &mut entry)
            }
            .is_err()
            {
                break;
            }
        }
    }
    let _ = unsafe { windows::Win32::Foundation::CloseHandle(snap) };
    set
}

#[cfg(windows)]
fn windows_regions(pid: u32) -> Option<Vec<(usize, usize)>> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Memory::{
        VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_GUARD, PAGE_NOACCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };
    let handle =
        unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid) }.ok()?;
    let mut out = Vec::new();
    let mut addr = 0usize;
    let mut mbi = MEMORY_BASIC_INFORMATION::default();
    loop {
        let res = unsafe {
            VirtualQueryEx(
                handle,
                Some(addr as *const _),
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if res == 0 {
            break;
        }
        let base = mbi.BaseAddress as usize;
        let size = mbi.RegionSize;
        if size == 0 {
            break;
        }
        if mbi.State == MEM_COMMIT
            && (mbi.Protect & (PAGE_GUARD | PAGE_NOACCESS))
                == windows::Win32::System::Memory::PAGE_PROTECTION_FLAGS(0)
        {
            out.push((base, size));
        }
        addr = base.saturating_add(size);
    }
    let _ = unsafe { CloseHandle(handle) };
    Some(out)
}

#[cfg(windows)]
fn windows_read(pid: u32, addr: usize, size: usize) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };
    let handle =
        unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid) }.ok()?;
    let mut out = Vec::new();
    let mut buf = vec![0u8; 4 << 20];
    let mut off = 0usize;
    while off < size {
        let want = (size - off).min(buf.len());
        let mut read = 0usize;
        let ok = unsafe {
            windows::Win32::System::Diagnostics::Debug::ReadProcessMemory(
                handle,
                (addr + off) as *const _,
                buf.as_mut_ptr() as *mut _,
                want,
                Some(&mut read),
            )
            .is_ok()
        };
        if !ok || read == 0 {
            break;
        }
        out.extend_from_slice(&buf[..read]);
        off += read;
    }
    let _ = unsafe { CloseHandle(handle) };
    Some(out)
}

// ------------------------------------------------------------------- entry

pub fn extract_key(settings_clear: &Path, log: &mut dyn FnMut(String)) -> Result<[u8; 16], String> {
    let (salt, page1) = load_verify_target(settings_clear)?;
    log("pass 1/2: exact 16-character strings in main QQ process".into());
    let exact = scan_processes(log, true);
    log(format!("{} exact-length candidate(s)", exact.len()));
    if let Some(k) = verify(exact, salt, &page1, log) {
        return Ok(k);
    }
    log("pass 2/2: sliding 16-char windows (slower, for unusual builds)".into());
    let all = scan_processes(log, false);
    log(format!("{} candidate(s)", all.len()));
    verify(all, salt, &page1, log).ok_or_else(|| {
        "could not find the 16-byte key in QQ memory (is QQ running? try --key-file)".to_string()
    })
}

/// Load a key from a file if it exists, else extract from memory.
pub fn resolve_key(
    key_file: Option<&Path>,
    settings_clear: Option<&Path>,
    log: &mut dyn FnMut(String),
) -> Result<[u8; 16], String> {
    if let Some(p) = key_file {
        if p.exists() {
            let k = dbmod::read_key_file(p)?;
            log(format!("using key from {}", p.display()));
            return Ok(k);
        }
    }
    if let Some(home) = dirs::home_dir() {
        let p = home.join(".qqnt-key");
        if p.exists() {
            let k = dbmod::read_key_file(&p)?;
            log(format!("using key from {}", p.display()));
            return Ok(k);
        }
    }
    let settings = settings_clear.ok_or("no settings.db, pass --key-file")?;
    extract_key(settings, log)
}

#[cfg(test)]
mod tests {
    use crate::crypto;
    use aes::cipher::{block_padding::NoPadding, BlockEncryptMut, KeyIvInit};
    use hmac::{Hmac, Mac};
    use sha1::Sha1;

    fn ciphertext(page: &mut [u8], pgno: u32, pass: &[u8], salt: &[u8; 16]) {
        let keys = crypto::derive_keys(pass, salt);
        // plaintext body (header bytes 0..16 are overwritten on decrypt)
        let plain = page[16..].to_vec();
        let iv = [7u8; 16];
        let ct = cbc::Encryptor::<aes::Aes256>::new((&keys.enc).into(), (&iv).into())
            .encrypt_padded_vec_mut::<NoPadding>(&plain[..crypto::CIPHER_END - 16]);
        page[16..crypto::CIPHER_END].copy_from_slice(&ct);
        page[crypto::CIPHER_END..crypto::IV_END].copy_from_slice(&iv);
        let mut mac = Hmac::<Sha1>::new_from_slice(&keys.mac).unwrap();
        mac.update(&page[16..crypto::IV_END]);
        mac.update(&pgno.to_le_bytes());
        let tag = mac.finalize().into_bytes();
        page[crypto::IV_END..crypto::MAC_END].copy_from_slice(&tag);
    }

    #[test]
    fn verify_key_accepts_real_page1_layout() {
        let salt = [3u8; 16];
        let pass = b"0123456789abcdef";
        let mut page = vec![0u8; crypto::PAGE];
        page[16..32].copy_from_slice(b"SQLite format 3\0");
        ciphertext(&mut page, 1, pass, &salt);
        assert!(crypto::verify_key(&salt, &page, pass));
        assert!(!crypto::verify_key(&salt, &page, b"wrong-password1"));
    }
}
