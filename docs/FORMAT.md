# QQ NT (Linux) storage format notes

Everything here was determined empirically from `linuxqq 3.2.30` on Debian 13
(x86_64), by comparing a SQLCipher-built `sqlite3` against live databases. It
may change in other versions; the tooling re-derives nothing automatically, so
if a future QQ release changes the layout, adjust `HEADER_SIZE` and the
`PRAGMA` constants.

## 1. File layout

```
0                   1024                           EOF
|   custom header   |   SQLCipher database pages   |
```

* The payload is a **standard SQLCipher 4 database**: 4096-byte pages,
  16-byte IV + 20-byte HMAC per page (reserve size 36).
* The 1024-byte preamble is not SQLite: it contains NT metadata and a
  pseudo-SQLite header so naive tools do not immediately recognize the file.
* Sizes are exact multiples of 4096 after the header, e.g. `nt_msg.db` is
  `1024 + 519989 * 4096` bytes.

Hashes used by the client (`settings.db`, `profile_info.db`, `nt_msg.db`, …)
use the **same passphrase**, but each file has its own random 16-byte salt
stored in its first 16 payload bytes.

## 2. Header (1024 bytes)

| offset | content |
|---|---|
| 0x00 | `SQLite header 3\0` (decoy; a real SQLite header is `SQLite format 3\0`) |
| 0x20 | ASCII `QQ_NT DB` |
| 0x28 | `uint32` little-endian length of the protobuf blob that follows |
| 0x2C | protobuf message |

Protobuf fields observed:

| field | wire | value |
|---|---|---|
| 2 | bytes | 128 hex characters (account/DB identifier material, measured per DB) |
| 3 | bytes | `1.1.0.1` |
| 4 | bytes | `HMAC_SHA1` |
| 5 | varint | creation timestamp (e.g. `1786890654`) |

The 128-char hex field is **not** the passphrase and cannot be used as a key.
The passphrase must be recovered from the running client (or from a prior
`~/.qqnt-key` file).

## 3. SQLCipher settings required to open

```sql
PRAGMA cipher_page_size = 4096;
PRAGMA key = "<16-char ASCII passphrase>";
PRAGMA kdf_iter = 4000;
PRAGMA cipher_hmac_algorithm = HMAC_SHA1;
PRAGMA cipher_kdf_algorithm = PBKDF2_HMAC_SHA512;
```

Order matters: `cipher_page_size` must be set **before** `key`.

Derivation (SQLCipher 4 defaults) is PBKDF2-HMAC-SHA512(passphrase, salt,
`kdf_iter`=4000, key_size=32); HMAC key is derived from the encryption key with
salted (`salt XOR 0x3a`) PBKDF2 of 2 iterations. The passphrase lives in the QQ
process as a 16-byte string; `find_key.py` recovers it from memory and verifies
it against `settings.db` before anything else is decrypted.

## 4. WAL

QQ keeps `*.db-wal` in WAL mode. The WAL is standard SQLite:

* 32-byte header: magic `0x377f0682`/`0x377f0683`, page size (4096), salts,
  checksums;
* 24-byte frame headers + one page per frame; a frame with non-zero `db_size`
  commits everything up to it.

`strip_wal.py` copies the payload, then replays committed frames so the copy
includes messages that are still only in the WAL. Copy `db` and `db-wal`
together; pausing QQ (`SIGSTOP`) for a second makes the snapshot consistent
(without it the copy is usually still readable but may have broken indexes).

## 5. Schema (message databases)

`group_msg_table` and `c2c_msg_table` are wide tables with numeric names.
Quote column names in SQL (`"40030"`), otherwise a bare `40030` is parsed as
an integer literal.

Key `group_msg_table` columns:

| column | meaning |
|---|---|
| 40001 | message global id |
| 40003 | sequence inside the group |
| 40010 | chat type (2 = group) |
| 40013 | direction: 0 = received, 1/2 = sent by me, 3 = system |
| 40020 | sender NT uid |
| 40021 | conversation id (decimal group number as text) |
| 40030 | group number (integer) |
| 40033 | sender QQ number |
| 40050 | send time, Unix seconds |
| 40090 | sender group card |
| 40093 | nickname fallback |
| 40800 | message body (protobuf blob) |
| 40850 | replied sequence id |

## 6. Message body (`40800`)

`MsgBody` contains repeated `MsgContent` (field `40800`, wire type 2). Inside
each `MsgContent`:

| field | meaning |
|---|---|
| 45001 | segment id |
| 45002 | content type (see below) |
| 45003 | media sub-type |
| 45101 | text, UTF-8 |
| 45102 | text attributes |
| 45402 | file name |
| 45405 | file size |
| 45406 | md5 |
| 45411 / 45412 | image width / height |
| 47402 | replied sequence |
| 47421 / 47415 | replied sender nickname |
| 47423 | embedded quoted `MsgContent` |
| 47713 | system text |
| 47901 | forward metadata JSON |
| 48602 | legacy forward XML |
| 48751 / 48753 | mini-app / game card |
| 80900 | sticker name |

Content types: 1 text, 2 image, 3 file, 4 voice, 5 video, 6 face, 7 reply,
8 system, 9 red packet, 10 forward, 11 sticker, 14 card, 16 legacy forward,
17 game card.

## 7. Quick verification

```bash
# after stripping and copying the key
sqlite3 nt_msg.clear.db "PRAGMA key = \"\$KEY\"; SELECT count(*) FROM sqlite_master;"
```

If this fails with `file is not a database`, the key or the constants above do
not match the client version.
