//! Length-prefixed stream framing matching `server-community/shared/net/wtFrame.ts`.

pub const WEBTRANSPORT_PATH: &str = "/wt";
pub const WEBTRANSPORT_MAX_FRAME_BYTES: usize = 64 * 1024;

pub fn encode_length_prefixed(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    out
}

#[derive(Debug, Default)]
pub struct StreamFrameReader {
    buf: Vec<u8>,
    max_bytes: usize,
    errored: bool,
}

impl StreamFrameReader {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            max_bytes,
            errored: false,
        }
    }

    pub const fn errored(&self) -> bool {
        self.errored
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        if self.errored || chunk.is_empty() {
            return Vec::new();
        }
        self.buf.extend_from_slice(chunk);
        let mut frames = Vec::new();
        let mut offset = 0;

        while self.buf.len() - offset >= 4 {
            let len = u32::from_be_bytes([
                self.buf[offset],
                self.buf[offset + 1],
                self.buf[offset + 2],
                self.buf[offset + 3],
            ]) as usize;
            if len > self.max_bytes {
                self.errored = true;
                self.buf.clear();
                return frames;
            }
            if self.buf.len() - offset < 4 + len {
                break;
            }
            frames.push(self.buf[offset + 4..offset + 4 + len].to_vec());
            offset += 4 + len;
        }

        if offset > 0 {
            self.buf.drain(..offset);
        }
        frames
    }
}
