"""Unit tests for the protobuf helpers and message rendering.

Run: python3 -m unittest discover -s tests -v
"""
import os
import sys
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "src"))

import rows  # noqa: E402
import wire  # noqa: E402


def encode_varint(value):
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def field_varint(number, value):
    return encode_varint(number << 3) + encode_varint(value)


def field_bytes(number, payload):
    return encode_varint((number << 3) | 2) + encode_varint(len(payload)) + payload


def text_content(text, ctype=1):
    return field_varint(45002, ctype) + field_bytes(45101, text.encode())


class WireTests(unittest.TestCase):
    def test_varint_roundtrip(self):
        for value in (0, 1, 127, 128, 300, 2 ** 32, 2 ** 63 - 1):
            data = encode_varint(value)
            decoded, index = wire.read_varint(data, 0)
            self.assertEqual(decoded, value)
            self.assertEqual(index, len(data))

    def test_parse_wire_text_message(self):
        body = field_bytes(40800, text_content("你好"))
        parsed = wire.parse_wire(body)
        self.assertEqual(parsed[0][0], 40800)
        self.assertEqual(parsed[0][1], 2)
        self.assertEqual(wire.fields(parsed[0][2])[45101][0].decode(), "你好")

    def test_as_text_rejects_binary(self):
        self.assertIsNone(wire.as_text(b"\xff\xfe"))
        self.assertEqual(wire.as_text("ok".encode()), "ok")


class RowsTests(unittest.TestCase):
    def test_text_content_concatenates_segments(self):
        cb = (field_varint(45002, 1)
              + field_bytes(45101, b"hello ")
              + field_bytes(45101, b"world"))
        rendered = rows.content(cb)
        self.assertEqual(rendered["kind"], "text")
        self.assertEqual(rendered["text"], "hello world")

    def test_image_content(self):
        cb = field_varint(45002, 2) + field_bytes(45402, b"a.jpg")
        rendered = rows.content(cb)
        self.assertEqual(rendered["kind"], "image")
        self.assertIn("a.jpg", rendered["text"])

    def test_reply_content(self):
        quoted = field_varint(45002, 1) + field_bytes(45101, b"quoted text")
        cb = (field_varint(45002, 7)
              + field_bytes(47423, quoted)
              + field_bytes(47421, b"Alice")
              + field_varint(47402, 42))
        rendered = rows.content(cb)
        self.assertEqual(rendered["kind"], "reply")
        self.assertIn("quoted text", rendered["text"])
        self.assertIn("Alice", rendered["text"])
        self.assertEqual(rendered["extra"]["seq"], 42)

    def test_parse_row(self):
        body = field_bytes(40800, text_content("hi"))
        line = "100|0|u_x|1|Alice|alice|2|5|0|" + body.hex() + "\n"
        msg = rows.parse_row(line)
        self.assertEqual(msg["ts"], 100)
        self.assertEqual(msg["card"], "Alice")
        self.assertEqual(msg["text"], "hi")
        self.assertEqual(msg["kinds"], ["text"])

    def test_parse_row_drop_before(self):
        line = "100|0|u|1|c|n|2|5|0|" + field_bytes(40800, text_content("x")).hex()
        self.assertIsNone(rows.parse_row(line, drop_before=200))


if __name__ == "__main__":
    unittest.main()
