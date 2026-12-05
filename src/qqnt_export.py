#!/usr/bin/env python3
"""QQNT chat exporter: TSV (group_msg_table dump) -> TXT / JSON / HTML.

Usage:
  python3 src/qqnt_export.py --input dump.tsv --out-dir out/ \
      --group 123456789 --group-name "My Group" --start 2026-12-03
"""
import argparse
import collections
import datetime
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import render_html  # noqa: E402
import rows as rows_mod  # noqa: E402

TZ = datetime.timezone(datetime.timedelta(hours=8))


def parse_start(value):
    if not value:
        return 0
    if value.isdigit():
        return int(value)
    day = datetime.datetime.strptime(value, "%Y-%m-%d")
    return int(day.replace(tzinfo=TZ).timestamp())


def who(msg):
    return "我" if msg["dir"] in (1, 2) else (msg["card"] or msg["nick"] or msg["uid"] or "?")


def read_messages(path, drop_before):
    messages = []
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            msg = rows_mod.parse_row(line, drop_before=drop_before)
            if msg:
                messages.append(msg)
    messages.sort(key=lambda m: (m["ts"], m["seq"]))
    return messages


def write_txt(messages, path):
    with open(path, "w", encoding="utf-8") as out:
        day = None
        for msg in messages:
            dt = datetime.datetime.fromtimestamp(msg["ts"], TZ)
            current = dt.strftime("%Y-%m-%d")
            if current != day:
                out.write(f"\n=== {current} ===\n")
                day = current
            out.write(f"[{dt:%m-%d %H:%M:%S}] {who(msg)}: {msg['text']}\n")


def write_json(messages, path):
    slim = [{k: msg[k] for k in ("ts", "dir", "uid", "qq", "card", "nick", "type",
                                 "seq", "reply", "text", "kinds")} for msg in messages]
    with open(path, "w", encoding="utf-8") as out:
        json.dump(slim, out, ensure_ascii=False, indent=0)


def stats(messages):
    per_day = collections.Counter()
    per_user = collections.Counter()
    per_kind = collections.Counter()
    per_hour = collections.Counter()
    for msg in messages:
        dt = datetime.datetime.fromtimestamp(msg["ts"], TZ)
        per_day[dt.strftime("%m-%d")] += 1
        per_user[who(msg)] += 1
        per_hour[dt.hour] += 1
        for kind in msg["kinds"]:
            per_kind[kind] += 1
    return {
        "count": len(messages),
        "days": dict(sorted(per_day.items())),
        "hours": dict(sorted(per_hour.items())),
        "kinds": dict(per_kind),
        "top_users": per_user.most_common(25),
        "first": min(m["ts"] for m in messages) if messages else 0,
        "last": max(m["ts"] for m in messages) if messages else 0,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description="Export QQNT group messages to TXT/JSON/HTML")
    parser.add_argument("--input", required=True, help="TSV produced by the SQL export")
    parser.add_argument("--out-dir", required=True)
    parser.add_argument("--group", default="", help="group number (for the title)")
    parser.add_argument("--group-name", default="")
    parser.add_argument("--start", default="", help="start date YYYY-MM-DD or unix ts")
    parser.add_argument("--title", default="")
    args = parser.parse_args(argv)

    drop_before = parse_start(args.start)
    messages = read_messages(args.input, drop_before)
    if not messages:
        print("no messages matched", file=sys.stderr)
        return 1

    os.makedirs(args.out_dir, exist_ok=True)
    title = args.title or (f"{args.group_name} ({args.group})" if args.group_name else f"群 {args.group}")
    first = datetime.datetime.fromtimestamp(messages[0]["ts"], TZ)
    last = datetime.datetime.fromtimestamp(messages[-1]["ts"], TZ)
    subtitle = f"{first:%Y-%m-%d %H:%M} ~ {last:%Y-%m-%d %H:%M} · {len(messages)} 条消息"

    write_txt(messages, os.path.join(args.out_dir, "messages.txt"))
    write_json(messages, os.path.join(args.out_dir, "messages.json"))
    with open(os.path.join(args.out_dir, "messages.html"), "w", encoding="utf-8") as out:
        out.write(render_html.render(messages, title, subtitle))

    info = stats(messages)
    with open(os.path.join(args.out_dir, "stats.json"), "w", encoding="utf-8") as out:
        json.dump(info, out, ensure_ascii=False, indent=2)

    print(f"exported {len(messages)} messages -> {args.out_dir}/messages.{{txt,json,html}}")
    print("per day:", ", ".join(f"{d}={n}" for d, n in info["days"].items()))
    print("kinds:", ", ".join(f"{k}={n}" for k, n in info["kinds"].items()))
    return 0


if __name__ == "__main__":
    sys.exit(main())
