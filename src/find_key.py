#!/usr/bin/env python3
"""Recover the SQLCipher key of a running QQ NT client from process memory.

How QQ NT stores its data on Linux:

  * the SQLCipher passphrase is a 16-character ASCII string, generated once
    per account and kept in memory while QQ runs (the client passes it to
    `sqlite3_key_v2()` on every connection open);
  * the database file is a normal SQLCipher database preceded by a 1024-byte
    custom header (see docs/FORMAT.md), using page_size=4096, kdf_iter=4000,
    HMAC_SHA1 and PBKDF2_HMAC_SHA512.

This tool scans the *readable memory* of the QQ main process (same user, so
`/proc/<pid>/mem` is accessible without root), extracts 16-byte printable
candidates, and tests each one against a copy of `settings.db` (the smallest
encrypted database, ~17 KB) using a real SQLCipher build.

Usage:
  python3 src/find_key.py                    # auto-detect QQ dir and process
  python3 src/find_key.py --out ~/.qqnt-key
  python3 src/find_key.py --candidates keys.txt   # verify a key list only

Requirements:
  * a SQLCipher build: `tools/sqlite3` + `tools/libsqlite3.so`
    (see build_sqlcipher.sh; set QQNT_LIBSQLCIPHER or --lib)
  * QQ running and logged in, same user as this script.
"""
import argparse
import ctypes
import glob
import os
import re
import subprocess
import sys
import tempfile
import multiprocessing as mp

HEADER_SIZE = 1024
PRINTABLE = re.compile(rb"[\x20-\x7e]{16,}")

DEFAULT_LIB_CANDIDATES = [
    os.environ.get("QQNT_LIBSQLCIPHER", ""),
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "tools", "libsqlite3.so"),
    "/tmp/sqlcipher/libsqlite3.so",
]


def find_qq_data(qq_root):
    for path in sorted(glob.glob(os.path.join(qq_root, "nt_qq_*", "nt_db"))):
        if os.path.exists(os.path.join(path, "settings.db")):
            return path
    raise SystemExit(f"no nt_qq_*/nt_db under {qq_root}")


def find_qq_pid():
    """The QQ main process is /opt/QQ/qq without a --type= renderer flag."""
    out = subprocess.run(["pgrep", "-af", "/opt/QQ/qq"], capture_output=True, text=True).stdout
    best = None
    for line in out.splitlines():
        pid, _, cmd = line.partition(" ")
        if "--type=" in cmd:
            continue
        try:
            rss = int(open(f"/proc/{pid}/statm").read().split()[1]) * 4096
        except OSError:
            continue
        if best is None or rss > best[1]:
            best = (int(pid), rss)
    if not best:
        raise SystemExit("QQ is not running (or not /opt/QQ/qq); start QQ first")
    return best[0]


def find_lib(explicit):
    for path in ([explicit] if explicit else []) + DEFAULT_LIB_CANDIDATES:
        if path and os.path.exists(path):
            return path
    raise SystemExit("libsqlite3.so (SQLCipher) not found; build it with build_sqlcipher.sh "
                     "or pass --lib")


def strip_header(src):
    fd, path = tempfile.mkstemp(prefix="qqnt-settings-", suffix=".db")
    with open(src, "rb") as inp, os.fdopen(fd, "wb") as out:
        inp.seek(HEADER_SIZE)
        while True:
            chunk = inp.read(1 << 20)
            if not chunk:
                break
            out.write(chunk)
    os.chmod(path, 0o600)
    return path


def candidate_filter(candidate, mode):
    if mode == "all":
        return True
    if any(ch in candidate for ch in " \t\f\v"):
        return False
    classes = 0
    for pred in (str.islower, str.isupper, str.isdigit):
        if any(pred(ch) for ch in candidate):
            classes += 1
    if any(not (ch.isalnum()) for ch in candidate):
        classes += 1
    return classes >= 3


def collect_candidates(pid, mode, max_candidates):
    """Yield printable 16-byte candidates from readable anon memory."""
    mem_fd = os.open(f"/proc/{pid}/mem", os.O_RDONLY)
    seen = set()
    try:
        with open(f"/proc/{pid}/maps") as maps:
            for line in maps:
                fields = line.split()
                if len(fields) < 2:
                    continue
                low, high = (int(x, 16) for x in fields[0].split("-"))
                perms = fields[1]
                path = fields[5] if len(fields) > 5 else ""
                if not perms.startswith("r"):
                    continue
                if path not in ("", "[heap]"):
                    continue  # anonymous + heap only: the key lives in dynamic memory
                region = high - low
                if region <= 0:
                    continue
                carry = b""
                pos = low
                while pos < high:
                    try:
                        data = os.pread(mem_fd, min(8 << 20, high - pos), pos)
                    except OSError:
                        break
                    if not data:
                        break
                    pos += len(data)
                    buf = carry + data
                    carry = buf[-40:]
                    for match in PRINTABLE.finditer(buf):
                        run = match.group(0)
                        length = len(run)
                        if length < 16:
                            continue
                        ubound = length if length <= 64 else min(40, length)
                        for i in range(0, max(1, ubound - 15)):
                            cand = run[i:i + 16].decode("ascii")
                            if cand in seen:
                                continue
                            if not candidate_filter(cand, mode):
                                continue
                            seen.add(cand)
                            yield cand
                            if len(seen) >= max_candidates:
                                return
    finally:
        os.close(mem_fd)


_worker = {}

# SQLCipher logs every wrong key ("hmac check failed") through sqlite3_log;
# a no-op callback keeps the key search output readable.
_SQLITE_CONFIG_LOG = 18
_LOGGER = ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_int, ctypes.c_char_p)


@_LOGGER
def _discard_log(_user, _code, _message):
    pass


def silence_sqlcipher_log(lib):
    try:
        lib.sqlite3_config.argtypes = [ctypes.c_int]
        lib.sqlite3_config.restype = ctypes.c_int
        lib.sqlite3_config(_SQLITE_CONFIG_LOG, ctypes.cast(_discard_log, ctypes.c_void_p))
    except Exception:  # noqa: BLE001 - logging suppression is best effort
        pass


def _init_worker(lib_path, db_path):
    lib = ctypes.CDLL(lib_path)
    lib.sqlite3_open_v2.argtypes = [ctypes.c_char_p, ctypes.POINTER(ctypes.c_void_p),
                                    ctypes.c_int, ctypes.c_char_p]
    lib.sqlite3_key.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
    lib.sqlite3_exec.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_void_p,
                                 ctypes.c_void_p, ctypes.c_void_p]
    lib.sqlite3_close.argtypes = [ctypes.c_void_p]
    silence_sqlcipher_log(lib)
    _worker["lib"] = lib
    _worker["db"] = db_path.encode()


def check_key(lib, db_path, key):
    db = ctypes.c_void_p()
    if lib.sqlite3_open_v2(db_path, ctypes.byref(db), 1, None) != 0:  # READONLY
        return False
    try:
        if lib.sqlite3_exec(db, b"PRAGMA cipher_page_size=4096;", None, None, None) != 0:
            return False
        raw = key.encode("ascii", "ignore")
        if lib.sqlite3_key(db, raw, len(raw)) != 0:
            return False
        for pragma in (b"PRAGMA kdf_iter=4000;",
                       b"PRAGMA cipher_hmac_algorithm=HMAC_SHA1;",
                       b"PRAGMA cipher_kdf_algorithm=PBKDF2_HMAC_SHA512;"):
            lib.sqlite3_exec(db, pragma, None, None, None)
        return lib.sqlite3_exec(db, b"SELECT count(*) FROM sqlite_master;", None, None, None) == 0
    finally:
        lib.sqlite3_close(db)


def check_batch(keys):
    lib = _worker["lib"]
    db = _worker["db"]
    for key in keys:
        try:
            if check_key(lib, db, key):
                return key
        except Exception:  # noqa: BLE001 - a bad candidate must never abort the scan
            continue
    return None


def main(argv=None):
    parser = argparse.ArgumentParser(description="Recover the QQ NT SQLCipher key from memory")
    parser.add_argument("--qq-root", default=os.path.expanduser("~/.config/QQ"))
    parser.add_argument("--pid", type=int, default=0)
    parser.add_argument("--lib", default="", help="path to libsqlite3.so (SQLCipher)")
    parser.add_argument("--out", default=os.path.expanduser("~/.qqnt-key"),
                        help="file the key is written to (chmod 600)")
    parser.add_argument("--mode", choices=["quick", "all"], default="quick",
                        help="quick: 16-byte printable strings without spaces, >=3 char classes")
    parser.add_argument("--jobs", type=int, default=min(8, os.cpu_count() or 4))
    parser.add_argument("--candidates", default="", help="skip memory scan, verify this key list")
    parser.add_argument("--max-candidates", type=int, default=2_000_000)
    parser.add_argument("--quiet", action="store_true")
    args = parser.parse_args(argv)

    lib_path = find_lib(args.lib)
    nt_db = find_qq_data(args.qq_root)
    settings = strip_header(os.path.join(nt_db, "settings.db"))
    try:
        if args.candidates:
            keys = [line.strip("\n") for line in open(args.candidates, encoding="latin-1")
                    if line.strip()]
            print(f"verifying {len(keys)} keys from {args.candidates}")
        else:
            pid = args.pid or find_qq_pid()
            print(f"QQ pid {pid}, scanning readable heap memory ...")
            keys = list(collect_candidates(pid, args.mode, args.max_candidates))
            print(f"{len(keys)} candidates, testing with {args.jobs} workers ...")

        found = None
        batch = max(256, len(keys) // (args.jobs * 8) or 256)
        batches = (keys[i:i + batch] for i in range(0, len(keys), batch))
        pool = mp.Pool(args.jobs, initializer=_init_worker, initargs=(lib_path, settings))
        try:
            tested = 0
            for result in pool.imap_unordered(check_batch, batches):
                tested += batch
                if result:
                    found = result
                    pool.terminate()
                    break
                if not args.quiet and tested % (batch * 20) == 0:
                    print(f"  progress ~{min(tested, len(keys))}/{len(keys)}", flush=True)
        finally:
            pool.join()
        if not found:
            raise SystemExit("key not found; try --mode all or check that QQ is running")
        with open(args.out, "w", encoding="ascii") as handle:
            handle.write(found + "\n")
        os.chmod(args.out, 0o600)
        print(f"FOUND KEY: {found}")
        print(f"saved to {args.out} (mode 600)")
        return 0
    finally:
        try:
            os.unlink(settings)
        except OSError:
            pass


if __name__ == "__main__":
    sys.exit(main())
