# QQNT Chat Export (Linux / Windows · read-only)

[中文说明](README.md)

Export your own QQ NT (Linux QQ or Windows QQ) chat history to **TXT / JSON / HTML** without
logging in again, without modifying the QQ client, and without implementing any
QQ protocol. QQ is only *read*: the tool copies its local database files,
decrypts them with the passphrase recovered from the running client's memory,
and replays the WAL.

This project exists because clients and bot frameworks that talk to QQ servers
keep disappearing: in November 2026 several of them received legal notices and
were taken offline. This tool has no protocol implementation and no upstream
service — it only depends on [SQLCipher](https://github.com/sqlcipher/sqlcipher)
and on data that already sits on your own disk.

> ⚠️ Personal use only. Only export data you own. Do not redistribute other
> people's messages, and check your local laws and QQ's terms of service.

## Features

- **One command** per group: snapshot → strip header → replay WAL → decrypt →
  export (`./qqnt-export.sh <group> <start-date>`).
- **Read-only**: QQ files are copied while the client is briefly paused; nothing
  in `~/.config/QQ` is modified.
- **No re-login, no injection, offline**. Works with the account you are already
  using on this machine.
- Outputs a self-contained **searchable HTML**, plain **TXT** transcript,
  machine-readable **JSON**, and **stats**.
- Handles text, images, files, voice, video, faces, replies, forwards, cards,
  stickers, game cards, system messages.
- Key recovery included (`find_key.py`) with a fast parallel verifier.

## Requirements

- Linux (x86_64 / aarch64) or Windows 10/11 (x86_64 / arm64); QQ NT installed
  and **running + logged in**, same user as this tool.
- Python 3.8+ (standard library only), `gcc`, `make`, OpenSSL dev headers
  (`libssl-dev` / `openssl-devel`), `git`.
- Disk usage scales with your actual database size: the Rust build decrypts in a
  streaming pass (reads the encrypted DB, overlays committed WAL frames, writes
  only the plaintext copy), so the peak is roughly 1× the database size; the
  plaintext cache is reused on later runs and the GUI can clear it with one click.

## Quick start

```bash
git clone https://github.com/H2Omeow/qqnt-chat-export.git
cd qqnt-chat-export

# 1. build SQLCipher (once) -> tools/sqlite3 + tools/libsqlite3.so
./build_sqlcipher.sh

# 2. export one group from a given day (QQ must be running)
./qqnt-export.sh 123456789 2026-12-03
#   -> qq-export-123456789/messages.{txt,json,html}, stats.json
```

The first run extracts the database key from QQ's memory (a few minutes,
it scans ~20 GB of heap with 8 workers) and saves it to `~/.qqnt-key`
(mode `600`). Later runs reuse it. Re-run extraction only if QQ rotates
its key (normally it does not between restarts).

If you want a specific account/data directory:

```bash
QQ_ROOT=~/.config/QQ ./qqnt-export.sh 123456789 2026-12-03
```

## Desktop GUI (Rust, cross-platform)

`desktop/` is a self-contained Rust + `egui` app that implements the same
pipeline natively — no Python, no system SQLCipher, no external `sqlite3`:

- pure-Rust SQLCipher page decryption (AES-256-CBC, HMAC-SHA1, PBKDF2-HMAC-SHA512);
- a short pause of QQ (SIGSTOP / SuspendThread) so the read is consistent,
  with committed WAL frames overlaid during decryption;
- key recovery by scanning QQ process memory (Linux `/proc`, Windows `ReadProcessMemory`);
- group **and friend (C2C)** chat list, date range, search box, per-day/per-kind/
  per-sender stats, one-click **TXT / JSON / HTML** export;
- after decryption only the plaintext copies (roughly the size of your databases)
  are kept in the temp dir — the encrypted snapshot copies are removed, and a
  “清理临时文件” button drops everything with one click.

```bash
cd desktop
cargo build --release

./target/release/qqnt-desktop                    # GUI
./target/release/qqnt-desktop --cli --list-chats
./target/release/qqnt-desktop --cli --group 123456789 --start 2026-12-03
./target/release/qqnt-desktop --cli --friend 42 --start 2026-12-03   # conv id from --list-chats
```

**Windows / multi-arch**: every tag/release publishes native packages from
GitHub Actions — `linux-x86_64` + `linux-aarch64` (tar.gz, plus .deb/AppImage),
`windows-x86_64` + `windows-aarch64` (zip; x86_64 also gets a setup.exe
installer) and `SHA256SUMS`. Or build it yourself with `cargo build --release`.
The tool auto-detects `Documents\Tencent Files\...\nt_db`, or you can pick the
folder in the GUI.

Quick crypto self-check (no full export needed):

```bash
./target/release/qqnt-desktop --cli --probe ~/.config/QQ/nt_qq_*/nt_db/settings.db --key-file ~/.qqnt-key
# probe ok: decrypted 4 pages, sqlite_master objects=3
```

## What the outputs look like

`messages.txt`

```
=== 2026-12-03 ===
[12-03 00:24:11] 群友: 谁有空？差一个组队
[12-03 01:48:02] 我: 晚安
```

`messages.html` — one standalone file: day anchors, message counts per day, a
search box (client-side filter), light/dark theme, sender highlighting.

`messages.json` — `[{ts, dir, uid, qq, card, nick, type, seq, reply, text, kinds}]`.

## Manual pipeline (if you want control)

```bash
# 1) key (writes ~/.qqnt-key)
python3 src/find_key.py --qq-root ~/.config/QQ

# 2) consistent snapshot (optional but recommended)
kill -STOP $(pgrep -f '^/opt/QQ/qq$' | head -1)
cp ~/.config/QQ/nt_qq_*/nt_db/nt_msg.db{,-wal} /tmp/
kill -CONT $(pgrep -f '^/opt/QQ/qq$' | head -1)

# 3) strip the 1024-byte header and replay WAL
python3 src/strip_wal.py /tmp/nt_msg.db /tmp/nt_msg.clear.db

# 4) decrypt (SQLCipher CLI built by build_sqlcipher.sh)
tools/sqlite3 /tmp/nt_msg.clear.db <<'SQL'
PRAGMA cipher_page_size=4096;
PRAGMA key = "YOUR-16-CHAR-KEY";
PRAGMA kdf_iter=4000;
PRAGMA cipher_hmac_algorithm=HMAC_SHA1;
PRAGMA cipher_kdf_algorithm=PBKDF2_HMAC_SHA512;
ATTACH DATABASE '/tmp/plain.db' AS plaintext KEY '';
SELECT sqlcipher_export('plaintext');
DETACH DATABASE plaintext;
SQL
# NOTE: the pragma order matters — kdf_iter / hmac / kdf_algorithm must come
# *after* PRAGMA key, otherwise the page-1 HMAC check fails.
# NOTE: if the source DB has one corrupt index, sqlcipher_export may abort with
# "database disk image is malformed". In that case skip this step and query the
# encrypted DB directly (step 5 works unchanged, just point tools/sqlite3 at
# /tmp/nt_msg.clear.db and keep the key pragmas at the top).

# 5) dump one group to TSV and render
#    (text columns are separator/newline-sanitized so a nickname can never
#     break the TSV; the stray "ok" line printed by PRAGMA key is dropped)
tools/sqlite3 /tmp/plain.db -separator '|' > /tmp/dump.tsv <<'SQL'
SELECT "40050","40013",
  replace(replace(replace("40020",'|',char(166)),char(10),' '),char(13),' '),
  replace(replace(replace("40033",'|',char(166)),char(10),' '),char(13),' '),
  replace(replace(replace("40090",'|',char(166)),char(10),' '),char(13),' '),
  replace(replace(replace("40093",'|',char(166)),char(10),' '),char(13),' '),
  "40011","40003","40850",hex("40800")
FROM group_msg_table
WHERE "40030"=123456789 AND "40050">=1764691200
ORDER BY "40050";
SQL
awk 'NR==1 && $0=="ok"{next} {print}' /tmp/dump.tsv > /tmp/dump2.tsv && mv /tmp/dump2.tsv /tmp/dump.tsv

python3 src/qqnt_export.py --input /tmp/dump.tsv --out-dir out --group 123456789 \
    --group-name "My group" --start 2026-12-03
```

`nt_msg.db` columns, the 1024-byte header and the message protobuf are documented
in [`docs/FORMAT.md`](docs/FORMAT.md).

## How it works

1. **Key recovery** — Linux QQ creates a 16-character ASCII passphrase once and
   keeps it in memory while it runs (`sqlite3_key_v2`). `find_key.py` reads the
   readable anonymous heap of the QQ main process, extracts printable 16-byte
   strings, and tests each against a 17 KB copy of `settings.db` through a real
   SQLCipher build — a wrong key simply fails the page-1 HMAC, so verification
   is exact, not heuristic.
2. **Snapshot** — the main database is large (typically 1–2 GB) and constantly
   written. Pausing QQ briefly (Linux `SIGSTOP` / Windows `SuspendThread`) makes
   the `db` + `db-wal` pair consistent.
3. **Header strip + WAL replay** — the 1024-byte preamble is removed and
   committed WAL frames are re-applied (`src/strip_wal.py`), so no recent
   message is lost and no torn page is read.
4. **Decrypt + export** — decrypted pages are written to a plaintext copy
   (native Rust implementation or a SQLCipher build); one SQL query selects the
   rows of the chosen group/friend chat; the renderer decodes the protobuf body
   and writes TXT/JSON/HTML.

Everything runs locally. No network access, no login, no third-party service.

## FAQ

**Does QQ need to be running?**
For key recovery, yes (the key only exists in memory). For exporting with an
existing `~/.qqnt-key`, QQ can be closed — the script then copies the files
without pausing.

**The key file is stale.**
Delete `~/.qqnt-key` and re-run; `find_key.py` will scan again. The key changes
if you reset the client data or switch accounts.

**Can it export private (one-to-one) chats?**
Yes — the desktop GUI/CLI lists both groups and friends (`c2c_msg_table`,
conversation id in column `40027`). The Python script still targets groups;
switch the table and filter to export C2C chats with it.

**Why is the first key scan slow?**
It reads every readable anonymous page of a running Electron app (~20 GB). The
verifier itself is ~3–4 ms/key; use `--jobs` to match your CPU.

**I see `file is not a database`.**
The key or the SQLCipher settings do not match the client. Re-extract the key
and check the constants in `docs/FORMAT.md`.

**Is this legal?**
It only reads data that already belongs to you, on your machine, without
touching QQ or its servers. Still: personal backup use, no redistribution, and
local law/ToS apply. This is not affiliated with Tencent.

## Credits

- Format documentation was cross-checked against
  [QQBackup/nt_msg_db_util](https://github.com/QQBackup/nt_msg_db_util) and the
  community notes on the NTQQ SQLCipher layout.
- Key verification relies on [SQLCipher](https://github.com/sqlcipher/sqlcipher)
  (BSD-style, OpenSSL crypto provider).

## License

MIT — see [LICENSE](LICENSE).
