"""Parse group_msg_table TSV rows and render individual MsgContent parts.

TSV format expected (fixed column order, produced by qqnt-export.sh):

    40050 | 40013 | 40020 | 40033 | 40090 | 40093 | 40011 | 40003 | 40850 | hex(40800)

i.e. send_ts, direction, sender_uid, sender_qq, group_card, nick,
outer_type, seq, replied_seq, hex of the MsgBody protobuf.
"""
import json
import re

import wire

# MsgContent.content_type -> human readable kind
KIND_BY_TYPE = {
    1: "text", 2: "image", 3: "file", 4: "voice", 5: "video", 6: "face",
    7: "reply", 8: "system", 9: "redpacket", 10: "forward", 11: "sticker",
    14: "card", 16: "forward_old", 17: "gamecard",
}

MEDIA_MARKERS = {
    "image": "[图片]", "file": "[文件]", "voice": "[语音]", "video": "[视频]",
    "face": "[表情]", "sticker": "[表情包]", "forward": "[合并转发]",
    "forward_old": "[聊天记录]", "gamecard": "[卡片]", "card": "[卡片消息]",
    "redpacket": "[红包/钱包]",
}


def _text_of(field_map, number):
    parts = []
    for value in field_map.get(number, []):
        text = wire.as_text(value)
        if text is not None:
            parts.append(text)
    return "".join(parts) if parts else None


def content(cb):
    """Render one MsgContent protobuf. Returns dict(kind, text, extra)."""
    if not isinstance(cb, (bytes, bytearray)):
        return {"kind": "other", "text": "", "extra": {}}
    f = wire.fields(bytes(cb))
    ctype = wire.first(f, 45002)
    sub = wire.first(f, 45003)
    text = _text_of(f, 45101)
    filename = wire.as_text(wire.first(f, 45402)) if wire.first(f, 45402) else None

    if ctype == 1:
        return {"kind": "text", "text": text or "", "extra": {"sub": sub}}
    if ctype == 2:
        shown = "[图片]" + (f" {filename}" if filename else "")
        return {"kind": "image", "text": shown, "extra": {"sub": sub, "file": filename}}
    if ctype == 3:
        return {"kind": "file", "text": "[文件] " + (filename or ""),
                "extra": {"file": filename, "size": wire.first(f, 45405)}}
    if ctype == 4:
        duration = wire.first(f, 45906) or 0
        shown = f"[语音 {duration}s]" if duration else "[语音]"
        return {"kind": "voice", "text": shown, "extra": {"dur": duration, "file": filename}}
    if ctype == 5:
        return {"kind": "video", "text": "[视频]" + (f" {filename}" if filename else ""),
                "extra": {"file": filename}}
    if ctype == 6:
        face = wire.as_text(wire.first(f, 47602)) or "" if wire.first(f, 47602) else ""
        return {"kind": "face", "text": "[表情]" + face, "extra": {"face": face}}
    if ctype == 7:
        quoted = None
        quoted_blob = wire.first(f, 47423)
        if quoted_blob:
            quoted = _text_of(wire.fields(quoted_blob), 45101)
        quoted_nick = wire.as_text(wire.first(f, 47421)) or wire.as_text(wire.first(f, 47415)) or ""
        quoted = quoted or "媒体消息"
        shown = f"「回复{f' {quoted_nick}' if quoted_nick else ''}: {quoted[:80]}」"
        return {"kind": "reply", "text": shown, "extra": {"seq": wire.first(f, 47402), "quoted": quoted}}
    if ctype == 8:
        return {"kind": "system", "text": _text_of(f, 47713) or "", "extra": {}}
    if ctype == 9:
        return {"kind": "redpacket", "text": "[红包/钱包]", "extra": {}}
    if ctype == 10:
        brief = ""
        meta = wire.first(f, 47901)
        if meta:
            try:
                blob = json.loads(wire.as_text(meta) or "{}")
                brief = blob.get("prompt") or blob.get("title") or ""
            except (ValueError, TypeError):
                brief = ""
        return {"kind": "forward", "text": "[合并转发] " + brief, "extra": {}}
    if ctype == 11:
        name = wire.as_text(wire.first(f, 80900)) or "" if wire.first(f, 80900) else ""
        return {"kind": "sticker", "text": "[表情包]" + name, "extra": {}}
    if ctype == 14:
        return {"kind": "card", "text": "[卡片消息]", "extra": {}}
    if ctype == 16:
        xml = wire.as_text(wire.first(f, 48602)) or ""
        match = re.search(r'brief="([^"]*)"', xml)
        return {"kind": "forward_old", "text": "[聊天记录] " + (match.group(1) if match else ""), "extra": {}}
    if ctype == 17:
        names = []
        card = wire.first(f, 48751)
        if card:
            card_fields = wire.fields(card)
            for item in card_fields.get(48753, []):
                item_fields = wire.fields(item)
                name = wire.as_text(wire.first(item_fields, 48755)) or wire.as_text(wire.first(item_fields, 48756))
                if name:
                    names.append(name)
        return {"kind": "gamecard", "text": "[卡片] " + "/".join(names[:5]), "extra": {}}
    return {"kind": "other", "text": f"[未知消息 {ctype}]", "extra": {}}


def parse_row(line, drop_before=None):
    """Parse one TSV line into a message dict (or None if unusable)."""
    parts = line.rstrip("\n").split("|")
    if len(parts) != 10:
        return None
    ts, direction, uid, qq, card, nick, outer_type, seq, reply_seq, hex_blob = parts
    try:
        ts = int(ts or 0)
        direction = int(direction or 0)
        seq = int(seq or 0)
        reply_seq = int(reply_seq or 0)
    except ValueError:
        return None
    if drop_before is not None and ts < drop_before:
        return None

    contents = []
    if hex_blob:
        try:
            body = bytes.fromhex(hex_blob)
        except ValueError:
            body = b""
        contents = [value for field_no, wire_type, value in wire.parse_wire(body)
                    if field_no == 40800 and wire_type == 2]

    parts = [content(c) for c in contents]
    text = " ".join(p["text"] for p in parts if p["text"]).strip()
    return {
        "ts": ts,
        "dir": direction,
        "uid": uid,
        "qq": qq,
        "card": card or nick,
        "nick": nick,
        "type": outer_type,
        "seq": seq,
        "reply": reply_seq,
        "text": text,
        "kinds": [p["kind"] for p in parts],
        "parts": parts,
    }
