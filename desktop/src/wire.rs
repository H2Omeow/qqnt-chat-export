//! Minimal protobuf wire-format reader (enough for QQNT MsgBody / MsgContent).

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum WireVal {
    Varint(u64),
    Fixed64(u64),
    Bytes(Vec<u8>),
    Fixed32(u32),
}

pub fn read_varint(buf: &[u8], i: &mut usize) -> Option<u64> {
    let mut value: u64 = 0;
    let mut shift = 0;
    loop {
        let b = *buf.get(*i)?;
        *i += 1;
        value |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}

pub fn parse_fields(buf: &[u8]) -> Vec<(u64, u8, WireVal)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < buf.len() {
        let key = match read_varint(buf, &mut i) {
            Some(k) => k,
            None => break,
        };
        let field = key >> 3;
        let wire = (key & 0x7) as u8;
        match wire {
            0 => match read_varint(buf, &mut i) {
                Some(v) => out.push((field, 0, WireVal::Varint(v))),
                None => break,
            },
            1 => {
                if i + 8 > buf.len() {
                    break;
                }
                let v = u64::from_le_bytes(buf[i..i + 8].try_into().unwrap());
                i += 8;
                out.push((field, 1, WireVal::Fixed64(v)));
            }
            2 => {
                let len = match read_varint(buf, &mut i) {
                    Some(v) => v as usize,
                    None => break,
                };
                if i + len > buf.len() {
                    break;
                }
                out.push((field, 2, WireVal::Bytes(buf[i..i + len].to_vec())));
                i += len;
            }
            5 => {
                if i + 4 > buf.len() {
                    break;
                }
                let v = u32::from_le_bytes(buf[i..i + 4].try_into().unwrap());
                i += 4;
                out.push((field, 5, WireVal::Fixed32(v)));
            }
            _ => break,
        }
    }
    out
}

pub fn bytes_of<'a>(f: &'a [(u64, u8, WireVal)], no: u64) -> Option<&'a [u8]> {
    f.iter().find_map(|(n, w, v)| {
        if *n == no && *w == 2 {
            if let WireVal::Bytes(b) = v {
                return Some(b.as_slice());
            }
        }
        None
    })
}

pub fn varint_of(f: &[(u64, u8, WireVal)], no: u64) -> Option<u64> {
    f.iter().find_map(|(n, w, v)| {
        if *n == no && *w == 0 {
            if let WireVal::Varint(x) = v {
                return Some(*x);
            }
        }
        None
    })
}

/// Decode a bytes field as text: valid UTF-8 without control chars.
pub fn as_text(value: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(value).ok()?;
    if s.chars().any(|c| (c as u32) < 0x20 && c != '\n' && c != '\t') {
        return None;
    }
    Some(s.to_string())
}

pub fn text_of(f: &[(u64, u8, WireVal)], no: u64) -> Option<String> {
    let b = bytes_of(f, no)?;
    as_text(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(n: u64) -> Vec<u8> {
        let mut out = Vec::new();
        let mut n = n;
        while n >= 0x80 {
            out.push(((n & 0x7f) as u8) | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
        out
    }

    #[test]
    fn varint_roundtrip() {
        for v in [0u64, 1, 127, 128, 300, 1 << 21, u32::MAX as u64] {
            let b = varint(v);
            let mut i = 0;
            assert_eq!(read_varint(&b, &mut i), Some(v));
            assert_eq!(i, b.len());
        }
    }

    #[test]
    fn parse_text_message() {
        // content_type=1, text="hi"
        let mut buf = Vec::new();
        buf.extend(varint((45002 << 3) | 0));
        buf.extend(varint(1));
        buf.extend(varint((45101 << 3) | 2));
        buf.extend(varint(2));
        buf.extend_from_slice(b"hi");
        let f = parse_fields(&buf);
        assert_eq!(varint_of(&f, 45002), Some(1));
        assert_eq!(text_of(&f, 45101).as_deref(), Some("hi"));
    }

    #[test]
    fn nested_message_body() {
        let mut content = Vec::new();
        content.extend(varint((45002 << 3) | 0));
        content.extend(varint(1));
        content.extend(varint((45101 << 3) | 2));
        content.extend(varint(5));
        content.extend_from_slice(b"hello");
        let mut body = Vec::new();
        body.extend(varint((40800 << 3) | 2));
        body.extend(varint(content.len() as u64));
        body.extend(content);
        let parts = crate::model::decode_body(&body);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].kind, "text");
        assert_eq!(parts[0].text, "hello");
    }
}
