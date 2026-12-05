#!/usr/bin/env bash
# One-command export of one QQ NT group: decrypt nt_msg.db (on the fly) and
# render TXT / JSON / HTML. Read-only: QQ files are copied, never modified.
#
# Usage:
#   ./qqnt-export.sh <group_number> <start_date> [out_dir]
#
# Examples:
#   ./qqnt-export.sh 123456789 2026-12-03
#   KEY_FILE=~/.qqnt-key ./qqnt-export.sh 123456 2026-01-01 out/
#
# Env:
#   QQ_ROOT          QQ data dir (default ~/.config/QQ)
#   KEY_FILE         SQLCipher key file (default ~/.qqnt-key)
#   SQLCIPHER_BIN    SQLCipher CLI (default ./tools/sqlite3)
#   PYTHON           python interpreter (default python3)
#
# Options:
#   --use-db PATH    use an existing stripped (header-less) SQLCipher database
#                    and skip the snapshot step (useful for testing/refresh)
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
PYTHON=${PYTHON:-python3}
QQ_ROOT=${QQ_ROOT:-$HOME/.config/QQ}
KEY_FILE=${KEY_FILE:-$HOME/.qqnt-key}
SQLCIPHER_BIN=${SQLCIPHER_BIN:-$SCRIPT_DIR/tools/sqlite3}
HEADER_SIZE=1024
PRE_KEY_PRAGMAS='PRAGMA cipher_page_size=4096;'
POST_KEY_PRAGMAS='PRAGMA kdf_iter=4000;
PRAGMA cipher_hmac_algorithm=HMAC_SHA1;
PRAGMA cipher_kdf_algorithm=PBKDF2_HMAC_SHA512;'

USE_DB=""
while [ $# -gt 0 ]; do
  case "$1" in
    --use-db) USE_DB=$2; shift 2 ;;
    -h|--help) sed -n '2,24p' "$0"; exit 0 ;;
    *) break ;;
  esac
done
GROUP=${1:?usage: qqnt-export.sh <group> <start-date> [out-dir]}
START=${2:?usage: qqnt-export.sh <group> <start-date> [out-dir]}
OUTDIR=${3:-"qq-export-${GROUP}"}
case "$GROUP" in (*[!0-9]*) echo "[qqnt] error: group number must be numeric" >&2; exit 1;; esac
START_TS=$(date -d "${START} 00:00:00" +%s)
TMP="$OUTDIR/.tmp"
mkdir -p "$TMP"

log() { printf '[qqnt] %s\n' "$*"; }
die() { printf '[qqnt] error: %s\n' "$*" >&2; exit 1; }

[ -x "$SQLCIPHER_BIN" ] || die "SQLCipher CLI not found: $SQLCIPHER_BIN (run build_sqlcipher.sh)"

# Run SQL against a *stripped* SQLCipher database, printing query rows only.
query_encrypted() {
  local db=$1
  {
    # NOTE: SQLCipher applies kdf/hmac/kdf-algorithm pragmas only when they come
    # *after* PRAGMA key (verified: setting them before key => hmac check failed).
    printf '%s\n' "$PRE_KEY_PRAGMAS"
    printf 'PRAGMA key = "%s";\n' "$KEY_ESC"
    printf '%s\n' "$POST_KEY_PRAGMAS"
    cat
  } | "$SQLCIPHER_BIN" -separator '|' "$db" | awk 'NR==1 && $0=="ok"{next} {print}'
}

# ---- 0. key ---------------------------------------------------------------
if [ ! -s "$KEY_FILE" ]; then
  log "key file missing, extracting key from QQ memory (needs QQ running) ..."
  KEY_LIB=${QQNT_LIBSQLCIPHER:-$SCRIPT_DIR/tools/libsqlite3.so}
  "$PYTHON" "$SCRIPT_DIR/src/find_key.py" --qq-root "$QQ_ROOT" --lib "$KEY_LIB" --out "$KEY_FILE"
fi
KEY=$(head -n1 "$KEY_FILE" | tr -d '\r\n')
[ -n "$KEY" ] || die "empty key file: $KEY_FILE"
KEY_ESC=${KEY//\"/\"\"}
log "using key from $KEY_FILE"

# ---- 1. snapshot + strip 1024-byte header --------------------------------
CREATED_CLEAR=0
if [ -n "$USE_DB" ]; then
  CLEAR=$USE_DB
  log "using existing stripped database: $CLEAR"
else
  NT_DB=$(find "$QQ_ROOT" -maxdepth 3 -type d -name nt_db -path '*nt_qq_*' 2>/dev/null | head -n1)
  [ -n "$NT_DB" ] || die "no nt_qq_*/nt_db under $QQ_ROOT"
  log "QQ data: $NT_DB"

  RAW="$TMP/nt_msg.raw"
  PID=$("$PYTHON" - <<'PY'
import subprocess
out = subprocess.run(["pgrep", "-af", "/opt/QQ/qq"], capture_output=True, text=True).stdout
best, best_rss = "", -1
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
print(best)
PY
)
  if [ -n "$PID" ]; then
    log "pausing QQ (pid $PID) for a consistent snapshot ..."
    kill -STOP "$PID"
    trap 'kill -CONT '"$PID"' 2>/dev/null || true' EXIT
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
  CREATED_CLEAR=1
fi

# ---- 2. export one group to TSV (query the encrypted db directly) --------
DUMP="$TMP/group_${GROUP}.tsv"
query_encrypted "$CLEAR" > "$DUMP" <<SQL
SELECT "40050","40013",
  replace(replace(replace("40020",'|','¦'),char(10),' '),char(13),' '),
  replace(replace(replace("40033",'|','¦'),char(10),' '),char(13),' '),
  replace(replace(replace("40090",'|','¦'),char(10),' '),char(13),' '),
  replace(replace(replace("40093",'|','¦'),char(10),' '),char(13),' '),
  "40011","40003","40850",hex("40800")
FROM group_msg_table
WHERE "40030"=$GROUP AND "40050">=$START_TS
ORDER BY "40050";
SQL
[ -s "$DUMP" ] || die "no rows exported (wrong group number or date?)"
log "message rows: $(( $(wc -l < "$DUMP") ))"

# ---- 3. group name (best effort, same key) -------------------------------
GROUP_NAME=""
if [ "$CREATED_CLEAR" = 1 ] && [ -f "$NT_DB/group_info.db" ]; then
  GI_CLEAR="$TMP/group_info.clear.db"
  "$PYTHON" - "$NT_DB/group_info.db" "$GI_CLEAR" <<'PY'
import sys
with open(sys.argv[1], "rb") as src, open(sys.argv[2], "wb") as dst:
    src.seek(1024)
    while True:
        chunk = src.read(1 << 20)
        if not chunk:
            break
        dst.write(chunk)
PY
  GROUP_NAME=$(printf 'SELECT "60007" FROM group_detail_info_ver1 WHERE "60001"=%s;' "$GROUP" \
    | query_encrypted "$GI_CLEAR" 2>/dev/null | head -n1 | tr -d '\r\n') || true
fi
[ -n "$GROUP_NAME" ] || GROUP_NAME="群 $GROUP"

# ---- 4. render -----------------------------------------------------------
"$PYTHON" "$SCRIPT_DIR/src/qqnt_export.py" \
  --input "$DUMP" \
  --out-dir "$OUTDIR" \
  --group "$GROUP" \
  --group-name "$GROUP_NAME" \
  --start "$START_TS"

if [ "$CREATED_CLEAR" = 1 ]; then rm -f "$CLEAR"; fi
rm -rf "$TMP"
log "done: $OUTDIR/messages.txt, messages.json, messages.html, stats.json"
