//! Zero-dependency JSON parser, atomic writer, helpers, and application data directory (`%APPDATA%\lumen`).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_DEPTH: usize = 64;
const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub(crate) fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(v) => v.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        if let Json::Str(s) = self {
            Some(s)
        } else {
            None
        }
    }

    pub(crate) fn as_u32(&self) -> Option<u32> {
        if let Json::Num(n) = self {
            if n.is_finite() && *n >= 0.0 && *n <= u32::MAX as f64 {
                return Some(*n as u32);
            }
        }
        None
    }

    pub(crate) fn as_arr(&self) -> Option<&[Json]> {
        if let Json::Arr(v) = self {
            Some(v)
        } else {
            None
        }
    }

    pub(crate) fn as_obj(&self) -> Option<&[(String, Json)]> {
        if let Json::Obj(v) = self {
            Some(v)
        } else {
            None
        }
    }
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    #[inline]
    fn skip(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }

    fn value(&mut self) -> Result<Json, String> {
        self.skip();
        if self.i >= self.b.len() {
            return Err("unexpected end of JSON".into());
        }
        match self.b[self.i] {
            b'"' => Ok(Json::Str(self.string()?)),
            b'{' => self.object(),
            b'[' => self.array(),
            b't' if self.b[self.i..].starts_with(b"true") => {
                self.i += 4;
                Ok(Json::Bool(true))
            }
            b'f' if self.b[self.i..].starts_with(b"false") => {
                self.i += 5;
                Ok(Json::Bool(false))
            }
            b'n' if self.b[self.i..].starts_with(b"null") => {
                self.i += 4;
                Ok(Json::Null)
            }
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(format!("invalid JSON byte {}", self.b[self.i])),
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.i + 4 > self.b.len() {
            return Err("truncated unicode escape".into());
        }
        let mut val = 0u16;
        for &ch in &self.b[self.i..self.i + 4] {
            let d = match ch {
                b'0'..=b'9' => (ch - b'0') as u16,
                b'a'..=b'f' => (ch - b'a' + 10) as u16,
                b'A'..=b'F' => (ch - b'A' + 10) as u16,
                _ => return Err("invalid unicode escape".into()),
            };
            val = (val << 4) | d;
        }
        self.i += 4;
        Ok(val)
    }

    fn string(&mut self) -> Result<String, String> {
        self.i += 1; // opening quote
        let mut raw: Vec<u8> = Vec::new();
        while self.i < self.b.len() {
            let start = self.i;
            while self.i < self.b.len() && self.b[self.i] != b'"' && self.b[self.i] != b'\\' {
                self.i += 1;
            }
            if self.i > start {
                raw.extend_from_slice(&self.b[start..self.i]);
            }
            if self.i >= self.b.len() {
                break;
            }
            let c = self.b[self.i];
            self.i += 1;
            if c == b'"' {
                return Ok(String::from_utf8_lossy(&raw).into_owned());
            }
            if self.i >= self.b.len() {
                return Err("truncated escape sequence".into());
            }
            let e = self.b[self.i];
            self.i += 1;
            match e {
                b'"' => raw.push(b'"'),
                b'\\' => raw.push(b'\\'),
                b'/' => raw.push(b'/'),
                b'n' => raw.push(b'\n'),
                b'r' => raw.push(b'\r'),
                b't' => raw.push(b'\t'),
                b'b' => raw.push(8),
                b'f' => raw.push(12),
                b'u' => {
                    let u1 = self.parse_hex4()?;
                    let ch = if (0xD800..=0xDBFF).contains(&u1) {
                        if self.i + 2 <= self.b.len()
                            && self.b[self.i] == b'\\'
                            && self.b[self.i + 1] == b'u'
                        {
                            let saved = self.i;
                            self.i += 2;
                            if let Ok(u2) = self.parse_hex4() {
                                if (0xDC00..=0xDFFF).contains(&u2) {
                                    let cp = 0x10000
                                        + (((u1 - 0xD800) as u32) << 10)
                                        + ((u2 - 0xDC00) as u32);
                                    char::from_u32(cp).unwrap_or('\u{fffd}')
                                } else {
                                    self.i = saved;
                                    '\u{fffd}'
                                }
                            } else {
                                self.i = saved;
                                '\u{fffd}'
                            }
                        } else {
                            '\u{fffd}'
                        }
                    } else if (0xDC00..=0xDFFF).contains(&u1) {
                        '\u{fffd}'
                    } else {
                        char::from_u32(u1 as u32).unwrap_or('\u{fffd}')
                    };
                    let mut buf = [0u8; 4];
                    raw.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                _ => raw.push(e),
            }
        }
        Err("unterminated string".into())
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.i;
        while self.i < self.b.len()
            && (self.b[self.i].is_ascii_digit()
                || matches!(self.b[self.i], b'-' | b'+' | b'.' | b'e' | b'E'))
        {
            self.i += 1;
        }
        let s = std::str::from_utf8(&self.b[start..self.i])
            .map_err(|_| "invalid number".to_string())?;
        let n: f64 = s.parse().map_err(|_| "invalid number".to_string())?;
        if !n.is_finite() {
            return Err("non-finite JSON number".into());
        }
        Ok(Json::Num(n))
    }

    fn object(&mut self) -> Result<Json, String> {
        if self.depth >= MAX_DEPTH {
            return Err("JSON nesting depth exceeded".into());
        }
        self.depth += 1;
        self.i += 1;
        let mut v = Vec::new();
        loop {
            self.skip();
            if self.i < self.b.len() && self.b[self.i] == b'}' {
                self.i += 1;
                self.depth -= 1;
                return Ok(Json::Obj(v));
            }
            if self.i >= self.b.len() || self.b[self.i] != b'"' {
                return Err("missing object key".into());
            }
            let k = self.string()?;
            self.skip();
            if self.i >= self.b.len() || self.b[self.i] != b':' {
                return Err("missing colon".into());
            }
            self.i += 1;
            let val = self.value()?;
            v.push((k, val));
            self.skip();
            if self.i < self.b.len() && self.b[self.i] == b',' {
                self.i += 1;
                continue;
            }
            if self.i < self.b.len() && self.b[self.i] == b'}' {
                self.i += 1;
                self.depth -= 1;
                return Ok(Json::Obj(v));
            }
            return Err("unclosed object".into());
        }
    }

    fn array(&mut self) -> Result<Json, String> {
        if self.depth >= MAX_DEPTH {
            return Err("JSON nesting depth exceeded".into());
        }
        self.depth += 1;
        self.i += 1;
        let mut v = Vec::new();
        loop {
            self.skip();
            if self.i < self.b.len() && self.b[self.i] == b']' {
                self.i += 1;
                self.depth -= 1;
                return Ok(Json::Arr(v));
            }
            v.push(self.value()?);
            self.skip();
            if self.i < self.b.len() && self.b[self.i] == b',' {
                self.i += 1;
                continue;
            }
            if self.i < self.b.len() && self.b[self.i] == b']' {
                self.i += 1;
                self.depth -= 1;
                return Ok(Json::Arr(v));
            }
            return Err("unclosed array".into());
        }
    }
}

pub(crate) fn parse_json(s: &str) -> Result<Json, String> {
    let mut b = s.as_bytes();
    if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        b = &b[3..];
    }
    let mut p = Parser { b, i: 0, depth: 0 };
    let val = p.value()?;
    p.skip();
    if p.i != p.b.len() {
        return Err("trailing data after JSON value".into());
    }
    Ok(val)
}

pub(crate) fn json_escape_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if c < ' ' => {
                let code = c as u32;
                let esc = [
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    HEX_LOWER[((code >> 4) & 0x0f) as usize],
                    HEX_LOWER[(code & 0x0f) as usize],
                ];
                if let Ok(t) = std::str::from_utf8(&esc) {
                    out.push_str(t);
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Atomically writes `data` to `path` via a unique sibling `.tmp` file + rename.
/// On Windows, retries transient sharing violations briefly and always removes `.tmp` on failure.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create dir error: {e}"))?;
        }
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let base_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("lumen");
    let tmp_name = format!(".{base_name}.{pid}.{seq}.tmp");
    let tmp_path = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    };

    {
        let mut f = std::fs::File::create(&tmp_path)
            .map_err(|e| format!("temp create error: {e}"))?;
        if let Err(e) = f.write_all(data).and_then(|()| f.flush()) {
            drop(f);
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("temp write error: {e}"));
        }
    }

    let mut last_err = None;
    for attempt in 0..3 {
        match std::fs::rename(&tmp_path, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < 2 {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp_path);
    Err(format!(
        "atomic rename error: {}",
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

pub fn app_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("lumen")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_parser() {
        let j = parse_json("{\"a\":[1,2,{\"b\":\"x\"}],\"c\":true}").unwrap();
        assert_eq!(j.get("a").and_then(Json::as_arr).unwrap().len(), 3);
        assert_eq!(j.get("c"), Some(&Json::Bool(true)));
        assert_eq!(json_escape_str("a\"b\nc\x07"), "\"a\\\"b\\nc\\u0007\"");
    }

    #[test]
    fn json_depth_limit_and_safety() {
        let deep_arr = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert!(parse_json(&deep_arr).is_err());

        let deep_obj = format!(
            "{}1{}",
            "{\"k\":".repeat(MAX_DEPTH + 1),
            "}".repeat(MAX_DEPTH + 1)
        );
        assert!(parse_json(&deep_obj).is_err());

        let ok_arr = format!("{}1{}", "[".repeat(16), "]".repeat(16));
        assert!(parse_json(&ok_arr).is_ok());

        // Trailing garbage rejected, surrogate pair decoded, non-finite number rejected
        assert!(parse_json("{\"a\":1} junk").is_err());
        assert_eq!(
            parse_json("\"\\uD83D\\uDE00\"").unwrap().as_str(),
            Some("😀")
        );
        assert!(parse_json("1e999").is_err());
        assert_eq!(Json::Num(-1.0).as_u32(), None);
    }

    #[test]
    fn write_atomic_roundtrip() {
        let dir = std::env::temp_dir().join(format!("lumen_atomic_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("state.txt");
        write_atomic(&p, b"first").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"first");
        write_atomic(&p, b"second_longer_payload").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"second_longer_payload");
        // Ensure no leftover .tmp files
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(entries.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
