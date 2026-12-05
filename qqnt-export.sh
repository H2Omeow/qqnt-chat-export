#!/usr/bin/env bash
# One-command export of one QQ NT group: decrypt nt_msg.db and render
# TXT / JSON / HTML. Read-only: QQ files are copied, never modified.
#
# Usage:
#   ./qqnt-export.sh <group_number> <start_date> [out_dir]
#
# Examples:
#   ./qqnt-export.sh 123456789 2026-12-03
#   QQ_ROOT=~/.config/QQ KEY_FILE=~/.qqnt-key ./qqnt-export.sh 123456 2026-01-01 out/
#
# Env:
#   QQ_ROOT          QQ data dir (default ~/.config/QQ)
#   KEY_FILE         SQLCipher key file (default ~/.qqnt-key)
#   SQLCIPHER_BIN    SQLCipher CLI (default ./tools/sqlite3)
#   PYTHON           python interpreter (default python3)
#
# Options:
#   --use-db PATH    use an already stripped+decrypted? no: a *stripped SQLCipher*
#                    database and skip the snapshot step (testing / refresh)
#   --keep-plain     keep the decrypted plaintext database in <out_dir>/.tmp
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
PYTHON=${PYTHON:-python3}
QQ_ROOT=${QQ_ROOT:-$HOME/.config/QQ}
KEY_FILE=${KEY_FILE:-$HOME/.qqnt-key}
SQLCIPHER_BIN=${SQLCIPHER_BIN:-$SCRIPT_DIR/tools/sqlite3}
HEADER_SIZE=1024

USE_DB=""
KEEP_PLAIN=0
while [ $# -gt 0 ]; do
  case "$1" in
    --use-db) USE_DB=$2; shift 2 ;;
    --keep-plain) KEEP_PLAIN=1; shift ;;
    -h|--help) sed -n '2,26p' "$0"; exit 0 ;;
    *) break ;;
  esac
done
GROUP=${1:?usage: qqnt-export.sh <group> <start-date> [out-dir]}
START=${2:?usage: qqnt-export.sh <group> <start-date> [out-dir]}
OUTDIR=${3:-"qq-export-${GROUP}"}
START_TS=$(date -d "${START} 00:00:00" +%s)
TMP="$OUTDIR/.tmp"
mkdir -p "$TMP"

log() { printf '[qqnt] %s\n' "$*"; }
die() { printf '[qqnt] error: %s\n' "$*" >&2; exit 1; }

[ -x "$SQLCIPHER_BIN" ] || die "SQLCipher CLI not found: $SQLCIPHER_BIN (run build_sqlcipher.sh)"

# ---- 0. key ----------------------------------------------------------------
if [ ! -s "$KEY_FILE" ]; then
  log "key file missing, extracting key from QQ memory (needs QQ running) ..."
  KEY_LIB=${QQNT_LIBSQLCIPHER:-$SCRIPT_DIR/tools/libsqlite3.so}
  "$PYTHON" "$SCRIPT_DIR/src/find_key.py" --qq-root "$QQ_ROOT" --lib "$KEY_LIB" --out "$KEY_FILE"
fi
KEY=$(head -n1 "$KEY_FILE" | tr -d '\r\n')
[ -n "$KEY" ] || die "empty key file: $KEY_FILE"
log "using key from $KEY_FILE"

# ---- 1. snapshot + strip 1024-byte header ---------------------------------
if [ -n "$USE_DB" ]; then
  CLEAR="$USE_DB"
  log "using existing stripped database: $CLEAR"
else
  NT_DB=$(find "$QQ_ROOT" -maxdepth 3 -type d -name nt_db -path '*nt_qq_*' 2>/dev/null | head -n1)
  [ -n "$NT_DB" ] || die "no nt_qq_*/nt_db under $QQ_ROOT"
  log "QQ data: $NT_DB"

  RAW="$TMP/nt_msg.raw"
  PID=$("$PYTHON" - <<'PY'
import os, subprocess
out = subprocess.run(["pgrep", "-af", "/opt/QQ/qq"], capture_output=True, text=True).stdout
best, best_rss = None, -1
for line in out.splitlines():
    pid, _, cmd = line.partition(" ")
    if "--type=" in cmd:
        continue
    try:
        rss = int(open(f"/proc/{pid}/statm").read().split()[1])
    except OSError:
        continue
    if rss > best_rss:
        best, best_rss = pid, rss
print(best or "")
PY
)
  if [ -n "$PID" ]; then
    log "pausing QQ (pid $PID) for a consistent snapshot ..."
    kill -STOP "$PID"
    trap 'kill -CONT '"$PID"' 2>/dev/null || true; rm -rf "$TMP"' EXIT
    cp "$NT_DB/nt_msg.db" "$RAW"
    [ -f "$NT_DB/nt_msg.db-wal" ] && cp "$NT_DB/nt_msg.db-wal" "$RAW-wal"
    kill -CONT "$PID"
    trap - EXIT
  else
    log "QQ is not running, copying files as-is (the copy may be torn)"
    cp "$NT_DB/nt_msg.db" "$RAW"
    [ -f "$NT_DB/nt_msg.db-wal" ] && cp "$NT_DB/nt_msg.db-wal" "$RAW-wal"
  fi

  CLEAR="$TMP/nt_msg.clear.db"
  "$PYTHON" "$SCRIPT_DIR/src/strip_wal.py" "$RAW" "$CLEAR" --header-size "$HEADER_SIZE"
fi

# ---- 2. decrypt to plaintext SQLite ---------------------------------------
PLAIN="$TMP/plain.db"
rm -f "$PLAIN"
KEY_ESC=${KEY//\"/\"\"}
PLAIN_ESC=${PLAIN//\'/\'\'}
{
  printf 'PRAGMA cipher_page_size=4096;\n'
  printf 'PRAGMA key = "%s";\n' "$KEY_ESC"
  printf 'PRAGMA kdf_iter=4000;\n'
  printf 'PRAGMA cipher_hmac_algorithm=HMAC_SHA1;\n'
  printf 'PRAGMA cipher_kdf_algorithm=PBKDF2_HMAC_SHA512;\n'
  printf "ATTACH DATABASE '%s' AS plaintext KEY '';\n" "$PLAIN_ESC"
  printf "SELECT sqlcipher_export('plaintext');\n"
  printf 'DETACH DATABASE plaintext;\n'
} | "$SQLCIPHER_BIN" "$CLEAR" >/dev/null
log "decrypted database: $PLAIN ($(du -h "$PLAIN" | cut -f1))"
rm -f "$CLEAR"

# ---- 3. export one group to TSV ------------------------------------------
DUMP="$TMP/group_${GROUP}.tsv"
"$SQLCIPHER_BIN" "$PLAIN" -separator '|' > "$DUMP" <<SQL
SELECT "40050","40013","40020","40033","40090","40093","40011","40003","40850",hex("40800")
FROM group_msg_table
WHERE "40030"=$GROUP AND "40050">=$START_TS
ORDER BY "40050";
SQL
log "message rows: $(( $(wc -l < "$DUMP") ))"

# ---- 4. group name (best effort) -----------------------------------------
GROUP_NAME=""
if [ -z "$USE_DB" ] && [ -f "$NT_DB/group_info.db" ]; then
  GI_CLEAR="$TMP/group_info.clear.db"
  python3 - "$NT_DB/group_info.db" "$GI_CLEAR" <<'PY'
import sys
src, dst = sys.argv[1], sys.argv[2]
with open(src, 'rb') as f, open(dst, 'wb') as o:
    f.seek(1024)
    while True:
        chunk = f.read(1 << 20)
        if not chunk:
            break
        o.write(chunk)
PY
  GI_PLAIN="$TMP/group_info.db"
  {
    printf 'PRAGMA cipher_page_size=4096;\n'
    printf 'PRAGMA key = "%s";\n' "$KEY_ESC"
    printf 'PRAGMA kdf_iter=4000;\n'
    printf 'PRAGMA cipher_hmac_algorithm=HMAC_SHA1;\n'
    printf 'PRAGMA cipher_kdf_algorithm=PBKDF2_HMAC_SHA512;\n'
    printf "ATTACH DATABASE '%s' AS g KEY '';\n" "${GI_PLAIN//\'/\'\'}"
    printf "SELECT sqlcipher_export('g');\nDETACH DATABASE g;\n"
  } | "$SQLCIPHER_BIN" "$GI_CLEAR" >/dev/null 2>&1 || true
  rm -f "$GI_CLEAR"
  if [ -f "$GI_PLAIN" ]; then
    GROUP_NAME=$("$SQLCIPHER_BIN" "$GI_PLAIN" "SELECT \"60007\" FROM group_detail_info_ver1 WHERE \"60001\"=$GROUP;" 2>/dev/null | head -n1 | tr -d '\r\n')
    rm -f "$GI_PLAIN"
  fi
fi
[ -n "$GROUP_NAME" ] || GROUP_NAME="群 $GROUP"

# ---- 5. render -----------------------------------------------------------
"$PYTHON" "$SCRIPT_DIR/src/qqnt_export.py" \
  --input "$DUMP" \
  --out-dir "$OUTDIR" \
  --group "$GROUP" \
  --group-name "$GROUP_NAME" \
  --start "$START_TS"

if [ "$KEEP_PLAIN" -eq 1 ]; then
  log "kept plaintext database: $PLAIN"
else
  rm -rf "$TMP"
fi
log "done: $OUTDIR/messages.txt, messages.json, messages.html, stats.json"
