//! Little-endian binary reader/writer matching `server-community/shared/net/bytes.ts`.

#[derive(Debug, Clone, Default)]
pub struct ByteWriter {
    buf: Vec<u8>,
}

impl ByteWriter {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(capacity),
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        self.buf.clear();
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    #[inline]
    pub fn into_vec(self) -> Vec<u8> {
        self.buf
    }

    #[inline]
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    #[inline]
    pub fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn i16(&mut self, v: i16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn f32(&mut self, v: f32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn f64(&mut self, v: f64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn bytes(&mut self, src: &[u8]) {
        self.buf.extend_from_slice(src);
    }

    /// Length-prefixed UTF-8, truncated to 255 bytes (matching JS `str8`).
    pub fn str8(&mut self, s: &str) {
        let raw = s.as_bytes();
        let n = raw.len().min(255);
        self.u8(n as u8);
        if n > 0 {
            self.bytes(&raw[..n]);
        }
    }

    /// Length-prefixed UTF-8, truncated to 65535 bytes (matching JS `str16`).
    pub fn str16(&mut self, s: &str) {
        let raw = s.as_bytes();
        let n = raw.len().min(65535);
        self.u16(n as u16);
        if n > 0 {
            self.bytes(&raw[..n]);
        }
    }
}

#[derive(Debug, Clone)]
pub struct ByteReader<'a> {
    bytes: &'a [u8],
    off: usize,
    ok: bool,
}

impl<'a> ByteReader<'a> {
    #[inline]
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            off: 0,
            ok: true,
        }
    }

    #[inline]
    pub const fn is_ok(&self) -> bool {
        self.ok
    }

    #[inline]
    pub const fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.off)
    }

    #[inline]
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if !self.ok || self.off + n > self.bytes.len() {
            self.ok = false;
            return None;
        }
        let slice = &self.bytes[self.off..self.off + n];
        self.off += n;
        Some(slice)
    }

    #[inline]
    pub fn u8(&mut self) -> u8 {
        self.take(1).map_or(0, |s| s[0])
    }

    #[inline]
    pub fn u16(&mut self) -> u16 {
        self.take(2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]))
    }

    #[inline]
    pub fn u32(&mut self) -> u32 {
        self.take(4)
            .map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    #[inline]
    pub fn i16(&mut self) -> i16 {
        self.take(2).map_or(0, |s| i16::from_le_bytes([s[0], s[1]]))
    }

    #[inline]
    pub fn i32(&mut self) -> i32 {
        self.take(4)
            .map_or(0, |s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    #[inline]
    pub fn f32(&mut self) -> f32 {
        self.take(4)
            .map_or(0.0, |s| f32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    #[inline]
    pub fn f64(&mut self) -> f64 {
        self.take(8).map_or(0.0, |s| {
            f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
        })
    }

    pub fn str8(&mut self) -> String {
        let n = usize::from(self.u8());
        let Some(slice) = self.take(n) else {
            return String::new();
        };
        String::from_utf8_lossy(slice).into_owned()
    }

    pub fn str16(&mut self) -> String {
        let n = usize::from(self.u16());
        let Some(slice) = self.take(n) else {
            return String::new();
        };
        String::from_utf8_lossy(slice).into_owned()
    }
}

/// JS `Math.round(x)` semantics: half-way rounds toward +infinity (`floor(x + 0.5)`).
#[inline]
pub fn js_round(n: f64) -> f64 {
    if !n.is_finite() {
        return 0.0;
    }
    (n + 0.5).floor()
}

#[inline]
pub fn to_milli_i32(n: f64) -> i32 {
    if !n.is_finite() {
        return 0;
    }
    js_round(n * 1000.0) as i64 as i32
}

#[inline]
pub fn to_milli_i16(n: f64) -> i16 {
    if !n.is_finite() {
        return 0;
    }
    js_round(n * 1000.0) as i64 as i16
}

#[inline]
pub fn from_milli(n: i32) -> f64 {
    f64::from(n) / 1000.0
}

#[inline]
pub fn to_centi_i16(n: f64) -> i16 {
    if !n.is_finite() {
        return 0;
    }
    js_round(n * 100.0) as i64 as i16
}

#[inline]
pub fn from_centi(n: i16) -> f64 {
    f64::from(n) / 100.0
}

#[inline]
pub fn clamp_int(n: f64, lo: i32, hi: i32) -> i32 {
    if !n.is_finite() {
        return 0;
    }
    let truncated = n.trunc() as i64 as i32;
    truncated.clamp(lo, hi)
}
