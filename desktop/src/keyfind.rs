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

fn load_verify_target(settings_clear: &Path) -> Result<([u8; 16], Vec<u8>), String> {
    let data = std::fs::read(settings_clear)
        .map_err(|e| format!("read {}: {}", settings_clear.display(), e))?;
    if data.len() < 16 + crypto::PAGE {
        return Err("settings.db is too small".into());
    }
    let salt: [u8; 16] = data[..16].try_into().unwrap();
    Ok((salt, data[16..16 + crypto::PAGE].to_vec()))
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
    log(format!("verifying {} candidates...", total));
    let found = candidates
        .into_par_iter()
        .find_any(|c| crypto::verify_key(&salt, page1, c));
    if found.is_some() {
        log(format!("key found after scanning {} candidates", total));
    }
    found
}

// ------------------------------------------------------------------- Linux

#[cfg(target_os = "linux")]
pub fn scan_processes(log: &mut dyn FnMut(String)) -> HashSet<[u8; 16]> {
    let mut pids: Vec<u32> = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for e in rd.flatten() {
            if let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() {
                let comm = std::fs::read_to_string(e.path().join("comm")).unwrap_or_default();
                if comm.trim() == "qq" {
                    pids.push(pid);
                }
            }
        }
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
                        collect_candidates(&chunk[..n], &mut set);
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
pub fn scan_processes(log: &mut dyn FnMut(String)) -> HashSet<[u8; 16]> {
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
    let mut entry = windows::Win32::System::Diagnostics::ToolHelp::PROCESSENTRY32W::default();
    entry.dwSize =
        std::mem::size_of::<windows::Win32::System::Diagnostics::ToolHelp::PROCESSENTRY32W>()
            as u32;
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
                            collect_candidates(&buf, &mut set);
                        }
                    }
                }
            }
            entry.dwSize = std::mem::size_of::<
                windows::Win32::System::Diagnostics::ToolHelp::PROCESSENTRY32W,
            >() as u32;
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
    let candidates = scan_processes(log);
    log(format!("{} candidate keys", candidates.len()));
    let mut log2 = |s: String| log(s);
    verify(candidates, salt, &page1, &mut log2).ok_or_else(|| {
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
