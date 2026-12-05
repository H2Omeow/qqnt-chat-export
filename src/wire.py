"""Minimal protobuf wire-format reader (no protobuf dependency).

QQ NT stores message bodies as protobuf messages inside BLOB columns.
We only need *decode* support: length-delimited, varint, fixed32/64.
"""
import struct

__all__ = ["read_varint", "parse_wire", "fields", "first", "as_text"]


def read_varint(buf, i=0):
    """Decode a base-128 varint. Returns (value, next_index) or (None, i)."""
    value = 0
    shift = 0
    while i < len(buf):
        byte = buf[i]
        i += 1
        value |= (byte & 0x7F) << shift
        if byte < 0x80:
            return value, i
        shift += 7
        if shift > 63:
            return None, i
    return None, i


def parse_wire(buf):
    """Yield (field_number, wire_type, value) tuples for a protobuf message.

    wire_type 0 -> int, 2 -> bytes, 5 -> uint32, 1 -> uint64.
    Parsing stops silently on malformed input (partial data is common in QQ).
    """
    out = []
    i = 0
    n = len(buf)
    while i < n:
        key, i = read_varint(buf, i)
        if key is None:
            break
        field_no, wire_type = key >> 3, key & 7
        if wire_type == 0:
            value, i = read_varint(buf, i)
            if value is None:
                break
            out.append((field_no, 0, value))
        elif wire_type == 2:
            length, i = read_varint(buf, i)
            if length is None or i + length > n:
                break
            out.append((field_no, 2, buf[i:i + length]))
            i += length
        elif wire_type == 5:
            if i + 4 > n:
                break
            out.append((field_no, 5, struct.unpack_from("<I", buf, i)[0]))
            i += 4
        elif wire_type == 1:
            if i + 8 > n:
                break
            out.append((field_no, 1, struct.unpack_from("<Q", buf, i)[0]))
            i += 8
        else:
            break
    return out


def fields(buf):
    """Return {field_number: [values...]} for all wire types."""
    result = {}
    for field_no, _wire_type, value in parse_wire(buf):
        result.setdefault(field_no, []).append(value)
    return result


def first(field_map, number):
    """First value of a field or None."""
    values = field_map.get(number)
    return values[0] if values else None


def as_text(value):
    """Decode bytes as UTF-8, rejecting control-character garbage."""
    if not isinstance(value, (bytes, bytearray)):
        return None
    try:
        text = bytes(value).decode("utf-8")
    except UnicodeDecodeError:
        return None
    if any(ord(ch) < 9 for ch in text):
        return None
    return text
