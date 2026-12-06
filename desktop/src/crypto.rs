//! SQLCipher 4 (QQNT variant) page crypto, implemented in pure Rust.
//!
//! Verified page layout (4096-byte pages):
//!   pages > 1: [ ciphertext 0..4048 ][ iv 4048..4064 ][ hmac-sha1 4064..4084 ][ 12 unused ]
//!   page 1   : same, but ciphertext starts at 16 and the 16-byte SQLite header
//!              is stored in clear; HMAC input also starts at offset 16.
//! HMAC input = page[start..4064] || pgno.to_le_bytes();  AES-256-CBC, no padding.
//! Keys: PBKDF2-HMAC-SHA512(pass, salt, 4000) -> enc key;
//!       PBKDF2-HMAC-SHA512(enc, salt^0x3a, 2) -> hmac key.

use aes::Aes256;
use cbc::cipher::{block_padding::NoPadding, BlockDecryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use subtle::ConstantTimeEq;

pub const PAGE: usize = 4096;
pub const CIPHER_END: usize = 4048;
pub const IV_END: usize = 4064;
pub const MAC_END: usize = 4084;

#[derive(Clone, Debug)]
pub struct Keys {
    pub enc: [u8; 32],
    pub mac: [u8; 32],
}

/// Cipher parameters that may differ between QQNT versions.
#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub kdf_iter: u32,
    pub sha256_hmac: bool,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            kdf_iter: 4000,
            sha256_hmac: false,
        }
    }
}

pub fn derive_keys(pass: &[u8], salt: &[u8]) -> Keys {
    derive_keys_with(pass, salt, 4000)
}

pub fn derive_keys_with(pass: &[u8], salt: &[u8], kdf_iter: u32) -> Keys {
    let mut enc = [0u8; 32];
    pbkdf2_hmac::<Sha512>(pass, salt, kdf_iter, &mut enc);
    let mut salt2 = salt.to_vec();
    for b in salt2.iter_mut() {
        *b ^= 0x3a;
    }
    let mut mac = [0u8; 32];
    pbkdf2_hmac::<Sha512>(&enc, &salt2, 2, &mut mac);
    Keys { enc, mac }
}

/// Decrypt one 4096-byte page. `pgno` is the 1-based page number.
pub fn decrypt_page(page: &[u8], pgno: u32, keys: &Keys) -> Result<Vec<u8>, String> {
    decrypt_page_with(page, pgno, keys, Params::default())
}

pub fn decrypt_page_with(
    page: &[u8],
    pgno: u32,
    keys: &Keys,
    params: Params,
) -> Result<Vec<u8>, String> {
    if page.len() != PAGE {
        return Err(format!("page {}: bad length {}", pgno, page.len()));
    }
    let header = if pgno == 1 { 16 } else { 0 };

    let mac_end = if params.sha256_hmac { PAGE } else { MAC_END };
    let (calc, stored): (Vec<u8>, &[u8]) = if params.sha256_hmac {
        let mut mac = Hmac::<Sha256>::new_from_slice(&keys.mac).map_err(|e| e.to_string())?;
        mac.update(&page[header..IV_END]);
        mac.update(&pgno.to_le_bytes());
        (mac.finalize().into_bytes().to_vec(), &page[IV_END..mac_end])
    } else {
        let mut mac = Hmac::<Sha1>::new_from_slice(&keys.mac).map_err(|e| e.to_string())?;
        mac.update(&page[header..IV_END]);
        mac.update(&pgno.to_le_bytes());
        (mac.finalize().into_bytes().to_vec(), &page[IV_END..mac_end])
    };
    if !bool::from(calc.as_slice().ct_eq(stored)) {
        return Err(format!("page {}: hmac check failed", pgno));
    }

    let iv = &page[CIPHER_END..IV_END];
    let ct = &page[header..CIPHER_END];
    let dec = cbc::Decryptor::<Aes256>::new((&keys.enc).into(), iv.into());
    let pt = dec
        .decrypt_padded_vec_mut::<NoPadding>(ct)
        .map_err(|e| format!("page {}: decrypt failed: {}", pgno, e))?;
    if pt.len() != CIPHER_END - header {
        return Err(format!("page {}: unexpected plaintext size", pgno));
    }
    let mut out = vec![0u8; PAGE];
    if pgno == 1 {
        out[..16].copy_from_slice(b"SQLite format 3\0");
    }
    out[header..CIPHER_END].copy_from_slice(&pt);
    Ok(out)
}

/// Quick key check against the stripped `settings.db` (page 1 must contain a SQLite header).
pub fn verify_key(salt: &[u8], page1: &[u8], pass: &[u8]) -> bool {
    if page1.len() < PAGE {
        return false;
    }
    let keys = derive_keys(pass, salt);
    match decrypt_page(&page1[..PAGE], 1, &keys) {
        Ok(p) => p.starts_with(b"SQLite format 3\0"),
        Err(_) => false,
    }
}

pub fn read_salt(path: &Path) -> Result<[u8; 16], String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut salt = [0u8; 16];
    f.read_exact(&mut salt).map_err(|e| e.to_string())?;
    Ok(salt)
}

/// Probe the first page of a decrypted-header database with the known key and
/// return the parameter set that verifies (self-detection for other QQ builds).
pub fn detect_params(db_bytes: &[u8], pass: &[u8]) -> Option<Params> {
    if db_bytes.len() < PAGE {
        return None;
    }
    let salt = &db_bytes[..16];
    let page = &db_bytes[..PAGE];
    for kdf_iter in [4000u32, 64000, 256000] {
        for sha256_hmac in [false, true] {
            let params = Params {
                kdf_iter,
                sha256_hmac,
            };
            let keys = derive_keys_with(pass, salt, kdf_iter);
            if decrypt_page_with(page, 1, &keys, params).is_ok() {
                return Some(params);
            }
        }
    }
    None
}

/// Decrypt a whole stripped SQLCipher database into a plain SQLite file.
pub fn decrypt_db(
    src: &Path,
    dst: &Path,
    pass: &[u8],
    params: Params,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(u64, u64), String> {
    let total = std::fs::metadata(src).map_err(|e| e.to_string())?.len();
    if total == 0 || total % PAGE as u64 != 0 {
        return Err(format!(
            "database size {} is not a multiple of {} (is this a stripped .db?)",
            total, PAGE
        ));
    }
    let pages = total / PAGE as u64;
    let salt = read_salt(src)?;
    let keys = derive_keys_with(pass, &salt, params.kdf_iter);

    let mut input = std::io::BufReader::with_capacity(
        8 << 20,
        std::fs::File::open(src).map_err(|e| e.to_string())?,
    );
    let out_file = std::fs::File::create(dst).map_err(|e| e.to_string())?;
    let mut out = std::io::BufWriter::with_capacity(8 << 20, out_file);

    let mut buf = vec![0u8; PAGE];
    let zeros = vec![0u8; PAGE];
    let mut bad = 0u64;
    for pgno in 1..=pages as u32 {
        input.read_exact(&mut buf).map_err(|e| e.to_string())?;
        // Untouched ("never used") pages are stored as all-zero bytes by SQLcipher.
        if buf.iter().all(|&b| b == 0) {
            out.write_all(&zeros).map_err(|e| e.to_string())?;
        } else {
            match decrypt_page(&buf, pgno, &keys) {
                Ok(plain) => out.write_all(&plain).map_err(|e| e.to_string())?,
                Err(e) => {
                    // A single corrupt/unused page must not abort the whole export;
                    // SQLite itself only reads pages it actually needs.
                    bad += 1;
                    if bad <= 5 {
                        eprintln!("warning: page {}: {} (kept as zeros)", pgno, e);
                    }
                    out.write_all(&zeros).map_err(|e| e.to_string())?;
                }
            }
        }
        if pgno % 2048 == 0 || pgno as u64 == pages {
            progress(pgno as u64, pages);
        }
    }
    out.flush().map_err(|e| e.to_string())?;

    // sanity: page 1 must look like SQLite
    let mut f = std::fs::File::open(dst).map_err(|e| e.to_string())?;
    let mut hdr = [0u8; 100];
    f.read_exact(&mut hdr).map_err(|e| e.to_string())?;
    if &hdr[..16] != b"SQLite format 3\0" {
        return Err("decrypted page 1 has no SQLite header (wrong key?)".into());
    }
    Ok((pages, bad))
}

/// Parse a WAL file and return the frames of committed transactions plus the
/// database size recorded by the last commit (0 = unknown).
pub fn wal_pages(
    wal_path: &Path,
) -> Result<(std::collections::HashMap<u32, Vec<u8>>, u32), String> {
    let Ok(meta) = std::fs::metadata(wal_path) else {
        return Ok((std::collections::HashMap::new(), 0));
    };
    if meta.len() < 32 {
        return Ok((std::collections::HashMap::new(), 0));
    }
    let mut wal = std::io::BufReader::with_capacity(
        1 << 20,
        std::fs::File::open(wal_path).map_err(|e| e.to_string())?,
    );
    let mut header = [0u8; 32];
    wal.read_exact(&mut header).map_err(|e| e.to_string())?;
    if header[0] != 0x37 || header[1] != 0x7f || header[2] != 0x06 {
        return Err("wal: bad magic".into());
    }
    let big_endian = header[3] == 0x83;
    let rd = |b: &[u8], off: usize| u32::from_be_bytes(b[off..off + 4].try_into().unwrap());
    let page_size = {
        let v = rd(&header, 8) as usize;
        if v == 0 {
            PAGE
        } else {
            v
        }
    };
    let salt1 = rd(&header, 16);
    let salt2 = rd(&header, 20);
    let mut state = (rd(&header, 24), rd(&header, 28));
    let mut frames = std::collections::HashMap::new();
    let mut pending: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut db_size = 0u32;
    loop {
        let mut fh = [0u8; 24];
        if wal.read_exact(&mut fh).is_err() {
            break;
        }
        let pgno = rd(&fh, 0);
        let dbsz = rd(&fh, 4);
        let fs1 = rd(&fh, 8);
        let fs2 = rd(&fh, 12);
        let fc1 = rd(&fh, 16);
        let fc2 = rd(&fh, 20);
        let mut page = vec![0u8; page_size];
        if wal.read_exact(&mut page).is_err() {
            break;
        }
        if fs1 != salt1 || fs2 != salt2 {
            break;
        }
        let mut ck = wal_checksum(&fh[..8], state, big_endian);
        ck = wal_checksum(&page, ck, big_endian);
        if ck != (fc1, fc2) {
            break;
        }
        state = ck;
        pending.push((pgno, page));
        if dbsz != 0 {
            for (p, pd) in pending.drain(..) {
                frames.insert(p, pd);
            }
            db_size = dbsz;
        }
    }
    Ok((frames, db_size))
}

pub(crate) fn wal_checksum(data: &[u8], state: (u32, u32), big_endian: bool) -> (u32, u32) {
    let mut s0 = state.0;
    let mut s1 = state.1;
    let read = |b: &[u8]| {
        if big_endian {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        }
    };
    for chunk in data.as_chunks::<8>().0 {
        let x0 = read(&chunk[..4]);
        let x1 = read(&chunk[4..]);
        s0 = s0.wrapping_add(x0).wrapping_add(s1);
        s1 = s1.wrapping_add(x1).wrapping_add(s0);
    }
    (s0, s1)
}

/// Decrypt a live (still encrypted) database, overlaying committed WAL frames
/// while streaming, so no stripped copy nor extra 2 GB snapshot is written.
pub fn decrypt_db_with_wal(
    src: &Path,
    wal_path: &Path,
    dst: &Path,
    header_len: usize,
    pass: &[u8],
    params: Params,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(u64, u64), String> {
    let (mut frames, db_size) = wal_pages(wal_path)?;
    let file_len = std::fs::metadata(src).map_err(|e| e.to_string())?.len();
    if file_len < (header_len as u64 + PAGE as u64) {
        return Err(format!("{} is too small to be a database", src.display()));
    }
    let mut total = (file_len - header_len as u64) / PAGE as u64;
    if db_size > 0 {
        total = db_size as u64;
    }
    // Salt lives at the start of the ciphertext, after QQ's 1024-byte header.
    let mut salt = [0u8; 16];
    {
        let mut f = std::fs::File::open(src).map_err(|e| e.to_string())?;
        f.seek(SeekFrom::Start(header_len as u64))
            .map_err(|e| e.to_string())?;
        f.read_exact(&mut salt).map_err(|e| e.to_string())?;
    }
    let keys = derive_keys_with(pass, &salt, params.kdf_iter);

    let mut input = std::io::BufReader::with_capacity(
        8 << 20,
        std::fs::File::open(src).map_err(|e| e.to_string())?,
    );
    let mut skip = vec![0u8; header_len];
    input.read_exact(&mut skip).map_err(|e| e.to_string())?;
    let out_file = std::fs::File::create(dst).map_err(|e| e.to_string())?;
    let mut out = std::io::BufWriter::with_capacity(8 << 20, out_file);
    let mut buf = vec![0u8; PAGE];
    let zeros = vec![0u8; PAGE];
    let mut bad = 0u64;

    for pgno in 1..=total as u32 {
        let in_file = header_len as u64 + (pgno as u64) * PAGE as u64 <= file_len;
        if in_file {
            input.read_exact(&mut buf).map_err(|e| e.to_string())?;
        }
        let frame = frames.remove(&pgno);
        let page: &[u8] = match &frame {
            Some(f) => f,
            None if in_file => &buf,
            None => &zeros,
        };
        if page.iter().all(|&b| b == 0) {
            out.write_all(&zeros).map_err(|e| e.to_string())?;
        } else {
            match decrypt_page_with(page, pgno, &keys, params) {
                Ok(plain) => out.write_all(&plain).map_err(|e| e.to_string())?,
                Err(e) => {
                    bad += 1;
                    if bad <= 5 {
                        eprintln!("warning: page {}: {} (kept as zeros)", pgno, e);
                    }
                    out.write_all(&zeros).map_err(|e| e.to_string())?;
                }
            }
        }
        if pgno % 2048 == 0 || pgno as u64 == total {
            progress(pgno as u64, total);
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    if bad == total {
        return Err("all pages failed to decrypt (wrong key?)".into());
    }
    Ok((total, bad))
}

/// Re-encrypt is not needed; but keep a helper to test one page round-trip in tests.
#[allow(dead_code)]
pub fn read_page(path: &Path, pgno: u64) -> Result<Vec<u8>, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    f.seek(SeekFrom::Start((pgno - 1) * PAGE as u64))
        .map_err(|e| e.to_string())?;
    let mut page = vec![0u8; PAGE];
    f.read_exact(&mut page).map_err(|e| e.to_string())?;
    Ok(page)
}

/// Result of applying newly appended WAL frames to an already decrypted file.
pub struct WalApplied {
    pub frames: usize,
    /// Byte offset in the WAL just past the last committed frame.
    pub wal_offset: u64,
    pub db_size: u32,
}

/// Apply only the frames that were appended to the WAL after `from_wal_offset`.
///
/// The plaintext database passed in must be the result of a previous full
/// decryption of the same encrypted source, and `src` must not have changed.
pub fn apply_wal_incremental(
    plain: &Path,
    src: &Path,
    wal_path: &Path,
    from_wal_offset: u64,
    header_len: usize,
    pass: &[u8],
    params: Params,
) -> Result<WalApplied, String> {
    let meta = std::fs::metadata(wal_path).map_err(|e| e.to_string())?;
    if meta.len() < 32 {
        return Ok(WalApplied {
            frames: 0,
            wal_offset: 32,
            db_size: 0,
        });
    }
    let mut salt = [0u8; 16];
    {
        let mut f = std::fs::File::open(src).map_err(|e| e.to_string())?;
        f.seek(SeekFrom::Start(header_len as u64))
            .map_err(|e| e.to_string())?;
        f.read_exact(&mut salt).map_err(|e| e.to_string())?;
    }
    let keys = derive_keys_with(pass, &salt, params.kdf_iter);

    let mut wal = std::io::BufReader::with_capacity(
        4 << 20,
        std::fs::File::open(wal_path).map_err(|e| e.to_string())?,
    );
    let mut header = [0u8; 32];
    wal.read_exact(&mut header).map_err(|e| e.to_string())?;
    if header[0] != 0x37 || header[1] != 0x7f || header[2] != 0x06 {
        return Err("wal: bad magic".into());
    }
    let big_endian = header[3] == 0x83;
    let rd = |b: &[u8], off: usize| u32::from_be_bytes(b[off..off + 4].try_into().unwrap());
    let page_size = {
        let v = rd(&header, 8) as usize;
        if v == 0 {
            PAGE
        } else {
            v
        }
    };
    if page_size != PAGE {
        return Err(format!("wal: unsupported page size {page_size}"));
    }
    let salt1 = rd(&header, 16);
    let salt2 = rd(&header, 20);
    let mut state = (rd(&header, 24), rd(&header, 28));

    let mut out = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(plain)
        .map_err(|e| e.to_string())?;
    let mut pending: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut applied = 0usize;
    let mut db_size = 0u32;
    let mut last_commit_end = 32u64;
    let mut offset = 32u64;
    loop {
        let mut fh = [0u8; 24];
        if wal.read_exact(&mut fh).is_err() {
            break;
        }
        let pgno = rd(&fh, 0);
        let dbsz = rd(&fh, 4);
        let fs1 = rd(&fh, 8);
        let fs2 = rd(&fh, 12);
        let fc1 = rd(&fh, 16);
        let fc2 = rd(&fh, 20);
        let mut page = vec![0u8; page_size];
        if wal.read_exact(&mut page).is_err() {
            break;
        }
        if fs1 != salt1 || fs2 != salt2 {
            break;
        }
        let mut ck = wal_checksum(&fh[..8], state, big_endian);
        ck = wal_checksum(&page, ck, big_endian);
        if ck != (fc1, fc2) {
            break;
        }
        state = ck;
        offset += 24 + page_size as u64;
        if offset <= from_wal_offset {
            // Frame was already applied by an earlier run.
            continue;
        }
        pending.push((pgno, page));
        if dbsz != 0 {
            for (p, pd) in pending.drain(..) {
                let start = (p as u64 - 1) * PAGE as u64;
                out.seek(SeekFrom::Start(start))
                    .map_err(|e| e.to_string())?;
                std::io::Write::write_all(&mut out, &decrypt_page_with(&pd, p, &keys, params)?)
                    .map_err(|e| e.to_string())?;
                applied += 1;
            }
            db_size = dbsz;
            last_commit_end = offset;
        }
    }
    if db_size > 0 {
        let need = db_size as u64 * PAGE as u64;
        if out.metadata().map(|m| m.len()).unwrap_or(0) < need {
            out.set_len(need).map_err(|e| e.to_string())?;
        }
    }
    Ok(WalApplied {
        frames: applied,
        wal_offset: last_commit_end,
        db_size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_hmac_is_rejected() {
        let keys = derive_keys(b"0123456789abcdef", &[7u8; 16]);
        let page = vec![0xabu8; PAGE];
        assert!(decrypt_page(&page, 2, &keys).is_err());
    }

    // ---------------- synthetic database helpers (test only) ----------------

    fn encrypt_page(
        plain: &[u8],
        pgno: u32,
        keys: &Keys,
        iv: &[u8; 16],
        salt: &[u8; 16],
    ) -> Vec<u8> {
        use cbc::cipher::{BlockEncryptMut, KeyIvInit};
        let header = if pgno == 1 { 16 } else { 0 };
        let mut out = vec![0u8; PAGE];
        if pgno == 1 {
            out[..16].copy_from_slice(salt);
        }
        let enc = cbc::Encryptor::<Aes256>::new((&keys.enc).into(), iv.into());
        let ct = enc.encrypt_padded_vec_mut::<NoPadding>(&plain[header..CIPHER_END]);
        out[header..CIPHER_END].copy_from_slice(&ct);
        out[CIPHER_END..IV_END].copy_from_slice(iv);
        let mut mac = Hmac::<Sha1>::new_from_slice(&keys.mac).expect("hmac");
        mac.update(&out[header..IV_END]);
        mac.update(&pgno.to_le_bytes());
        out[IV_END..MAC_END].copy_from_slice(&mac.finalize().into_bytes());
        out
    }

    /// Build a WAL whose frames replace whole committed transactions.
    fn build_wal(frames: &[(u32, &[u8], u32)], salt: &[u8; 16]) -> Vec<u8> {
        let be = |v: u32| v.to_be_bytes();
        let salt1 = u32::from_be_bytes(salt[..4].try_into().unwrap());
        let salt2 = u32::from_be_bytes(salt[4..8].try_into().unwrap());
        let mut hdr = [0u8; 32];
        hdr[..4].copy_from_slice(&[0x37, 0x7f, 0x06, 0x83]);
        hdr[8..12].copy_from_slice(&be(PAGE as u32));
        hdr[16..20].copy_from_slice(&be(salt1));
        hdr[20..24].copy_from_slice(&be(salt2));
        let mut state = (0u32, 0u32);
        state = wal_checksum(&hdr[..24], state, true);
        hdr[24..28].copy_from_slice(&be(state.0));
        hdr[28..32].copy_from_slice(&be(state.1));
        let mut wal = hdr.to_vec();
        for (pgno, page, dbsize) in frames {
            let mut fh = [0u8; 24];
            fh[0..4].copy_from_slice(&be(*pgno));
            fh[4..8].copy_from_slice(&be(*dbsize));
            fh[8..12].copy_from_slice(&be(salt1));
            fh[12..16].copy_from_slice(&be(salt2));
            let mut ck = wal_checksum(&fh[..8], state, true);
            ck = wal_checksum(page, ck, true);
            fh[16..20].copy_from_slice(&be(ck.0));
            fh[20..24].copy_from_slice(&be(ck.1));
            state = ck;
            wal.extend_from_slice(&fh);
            wal.extend_from_slice(page);
        }
        wal
    }

    fn tmp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("qqnt-crypto-{}-{}", std::process::id(), name))
    }

    #[test]
    fn decrypt_db_with_wal_roundtrip() {
        let pass = b"abcdefgh12345678";
        let salt = [0x11u8; 16];
        let keys = derive_keys(pass, &salt);
        let iv = |p: u32| {
            let mut v = [0u8; 16];
            v[..4].copy_from_slice(&p.to_be_bytes());
            v
        };
        // Plaintext pages only carry CIPHER_END bytes; the 48-byte trailer
        // (IV + HMAC + unused padding) is not part of the plaintext.
        let mk = |fill: u8| {
            let mut p = vec![0u8; PAGE];
            p[..16].copy_from_slice(b"SQLite format 3\0");
            for b in p.iter_mut().take(CIPHER_END).skip(16) {
                *b = fill;
            }
            p
        };
        let p1 = mk(0x21);
        let p2 = mk(0x22);
        let p3 = mk(0x33);
        let mut db = vec![0u8; 1024]; // QQ's fake header, never inspected
        db.extend_from_slice(&encrypt_page(&p1, 1, &keys, &iv(1), &salt));
        db.extend_from_slice(&encrypt_page(&p2, 2, &keys, &iv(2), &salt));
        db.extend_from_slice(&encrypt_page(&p3, 3, &keys, &iv(3), &salt));
        let db_path = tmp_path("db");
        let wal_path = tmp_path("wal");
        let out_path = tmp_path("out");
        std::fs::write(&db_path, &db).unwrap();

        // WAL committed transaction replaces page 2 and grows the db to 4 pages.
        let p2b = mk(0x44);
        let p4 = mk(0x55);
        let f2 = encrypt_page(&p2b, 2, &keys, &iv(2), &salt);
        let f4 = encrypt_page(&p4, 4, &keys, &iv(4), &salt);
        let wal = build_wal(&[(2, &f2, 0), (4, &f4, 4)], &salt);
        std::fs::write(&wal_path, &wal).unwrap();

        if std::fs::metadata(&out_path).is_ok() {
            std::fs::remove_file(&out_path).unwrap();
        }
        let (pages, bad) = decrypt_db_with_wal(
            &db_path,
            &wal_path,
            &out_path,
            1024,
            pass,
            Params::default(),
            &mut |_, _| {},
        )
        .unwrap();
        assert_eq!((pages, bad), (4, 0));
        let plain = std::fs::read(&out_path).unwrap();
        assert_eq!(plain.len(), 4 * PAGE);
        assert_eq!(&plain[..16], b"SQLite format 3\0");
        assert_eq!(&plain[PAGE..PAGE + CIPHER_END], &p2b[..CIPHER_END]);
        assert_eq!(&plain[2 * PAGE..2 * PAGE + CIPHER_END], &p3[..CIPHER_END]);
        assert_eq!(&plain[3 * PAGE..3 * PAGE + CIPHER_END], &p4[..CIPHER_END]);
        for p in [&db_path, &wal_path, &out_path] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn apply_wal_incremental_updates_only_new_frames() {
        let pass = b"abcdefgh12345678";
        let salt = [0x71u8; 16];
        let keys = derive_keys(pass, &salt);
        let iv = |p: u32| {
            let mut v = [0u8; 16];
            v[..4].copy_from_slice(&p.to_be_bytes());
            v
        };
        let mk = |fill: u8| {
            let mut p = vec![0u8; PAGE];
            p[..16].copy_from_slice(b"SQLite format 3\0");
            for b in p.iter_mut().take(CIPHER_END).skip(16) {
                *b = fill;
            }
            p
        };
        let p1 = mk(0x21);
        let p2 = mk(0x22);
        let mut db = vec![0u8; 1024];
        db.extend_from_slice(&encrypt_page(&p1, 1, &keys, &iv(1), &salt));
        db.extend_from_slice(&encrypt_page(&p2, 2, &keys, &iv(2), &salt));
        let db_path = tmp_path("inc-db");
        let wal_path = tmp_path("inc-wal");
        let out_path = tmp_path("inc-out");
        std::fs::write(&db_path, &db).unwrap();
        let empty_wal = build_wal(&[], &salt);
        std::fs::write(&wal_path, &empty_wal).unwrap();
        let _ = std::fs::remove_file(&out_path);
        decrypt_db_with_wal(
            &db_path,
            &wal_path,
            &out_path,
            1024,
            pass,
            Params::default(),
            &mut |_, _| {},
        )
        .unwrap();

        // A new committed transaction replaces page 2.
        let p2b = mk(0x99);
        let f2 = encrypt_page(&p2b, 2, &keys, &iv(2), &salt);
        let wal2 = build_wal(&[(2, &f2, 2)], &salt);
        std::fs::write(&wal_path, &wal2).unwrap();
        let res = apply_wal_incremental(
            &out_path,
            &db_path,
            &wal_path,
            32,
            1024,
            pass,
            Params::default(),
        )
        .unwrap();
        assert_eq!(res.frames, 1);
        assert_eq!(res.wal_offset, 32 + 24 + PAGE as u64);
        let plain = std::fs::read(&out_path).unwrap();
        assert_eq!(&plain[PAGE..PAGE + CIPHER_END], &p2b[..CIPHER_END]);
        assert_eq!(&plain[..16], b"SQLite format 3\0");
        // Re-applying from the recorded offset is a no-op.
        let res2 = apply_wal_incremental(
            &out_path,
            &db_path,
            &wal_path,
            res.wal_offset,
            1024,
            pass,
            Params::default(),
        )
        .unwrap();
        assert_eq!(res2.frames, 0);
        for p in [&db_path, &wal_path, &out_path] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn detect_params_finds_default_layout() {
        let pass = b"abcdefgh12345678";
        let salt = [9u8; 16];
        let keys = derive_keys(pass, &salt);
        let mut plain = vec![0u8; PAGE];
        plain[..16].copy_from_slice(b"SQLite format 3\0");
        let page = encrypt_page(&plain, 1, &keys, &[1u8; 16], &salt);
        let params = detect_params(&page, pass).expect("default params detected");
        assert_eq!(params.kdf_iter, 4000);
        assert!(!params.sha256_hmac);
        assert!(detect_params(&page, b"wrong-password!!").is_none());
    }

    #[test]
    fn key_derivation_is_deterministic() {
        let a = derive_keys(b"abcdefgh12345678", &[1u8; 16]);
        let b = derive_keys(b"abcdefgh12345678", &[1u8; 16]);
        assert_eq!(a.enc, b.enc);
        assert_eq!(a.mac, b.mac);
        assert_ne!(a.enc, derive_keys(b"abcdefgh12345679", &[1u8; 16]).enc);
    }
}
