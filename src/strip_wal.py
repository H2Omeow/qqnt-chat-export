#!/usr/bin/env python3
"""Convert a QQ NT `nt_msg.db` (1024-byte custom header) into a standard
SQLCipher database, replaying the WAL so the copy reflects the latest state.

The NT layout is:

    0                    1024                     end
    | custom header      | SQLCipher database ... |
    ^ stripped by this   ^ pages, 4096 bytes each
      tool

Usage:
  python3 src/strip_wal.py nt_msg.db out.db [--header-size 1024]

Notes:
  * Copy `nt_msg.db` and `nt_msg.db-wal` together, ideally while QQ is paused,
    otherwise the copy can be torn (normally still readable).
  * If the WAL is present it is replayed frame by frame; only committed frames
    (frame header db_size != 0) are applied, older ones are superseded.
"""
import argparse
import os
import struct
import sys

DEFAULT_HEADER = 1024


def _checksum(data, init, big_endian):
    s0, s1 = init
    fmt = ">II" if big_endian else "<II"
    for offset in range(0, len(data) - 7, 8):
        x0, x1 = struct.unpack_from(fmt, data, offset)
        s0 = (s0 + x0 + s1) & 0xFFFFFFFF
        s1 = (s1 + x1 + s0) & 0xFFFFFFFF
    return s0, s1


def replay_wal(main_path, wal_path):
    """Apply committed WAL frames to main_path. Returns applied frame count."""
    if not os.path.exists(wal_path) or os.path.getsize(wal_path) < 32:
        return 0, 0
    with open(wal_path, "rb") as wal:
        header = wal.read(32)
        magic = header[:4]
        if magic[0] != 0x37 or magic[1] != 0x7F or magic[2] != 0x06:
            print("wal: bad magic", magic.hex(), file=sys.stderr)
            return 0, 0
        big_endian = magic[3] == 0x83
        _version, page_size, _ckpt, salt1, salt2, ck1, ck2 = struct.unpack(">7I", header[4:32])
        page_size = page_size or 4096
        state = (ck1, ck2)
        committed = []
        frames = 0
        while True:
            frame_header = wal.read(24)
            if len(frame_header) < 24:
                break
            pgno, db_size, fs1, fs2, fc1, fc2 = struct.unpack(">6I", frame_header)
            page = wal.read(page_size)
            if len(page) < page_size:
                break
            if fs1 != salt1 or fs2 != salt2:
                break
            checksum = _checksum(frame_header[:8], state, big_endian)
            checksum = _checksum(page, checksum, big_endian)
            if checksum != (fc1, fc2):
                print("wal: checksum mismatch at frame", frames + 1, file=sys.stderr)
                break
            state = checksum
            frames += 1
            if db_size:
                committed.append((pgno, page))

    max_pg = max((pgno for pgno, _ in committed), default=0)
    with open(main_path, "r+b") as db:
        size = db.seek(0, os.SEEK_END)
        if max_pg * page_size > size:
            db.truncate(max_pg * page_size)
        for pgno, page in committed:
            db.seek((pgno - 1) * page_size)
            db.write(page)
    print(f"wal: page_size={page_size} frames={frames} applied={len(committed)} max_page={max_pg}")
    return len(committed), max_pg


def strip(src, dst, header_size=DEFAULT_HEADER):
    total = os.path.getsize(src)
    if total <= header_size:
        raise SystemExit(f"input too small: {total} bytes")
    with open(src, "rb") as source, open(dst, "wb") as out:
        source.seek(header_size)
        while True:
            chunk = source.read(4 << 20)
            if not chunk:
                break
            out.write(chunk)
    applied, max_pg = replay_wal(dst, src + "-wal")
    print(f"stripped {total} -> {os.path.getsize(dst)} bytes ({os.path.getsize(dst)//4096} pages), "
          f"wal applied={applied} max_page={max_pg}")
    return dst


def main(argv=None):
    parser = argparse.ArgumentParser(description="Strip QQNT header and replay WAL")
    parser.add_argument("src", help="nt_msg.db (with 1024-byte header)")
    parser.add_argument("dst", help="output SQLCipher database")
    parser.add_argument("--header-size", type=int, default=DEFAULT_HEADER)
    args = parser.parse_args(argv)
    strip(args.src, args.dst, args.header_size)
    return 0


if __name__ == "__main__":
    sys.exit(main())
