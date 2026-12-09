//! Hot-path gameplay packet types and byte-exact encoders/decoders matching `codec.ts`.

use crate::bytes::{ByteReader, ByteWriter, from_milli, to_milli_i16};
use crate::opcodes::{GAME_PROTO, NetOpcode};

pub const SNAP_KEY_FORWARD: u8 = 1;
pub const SNAP_KEY_BACKWARD: u8 = 2;
pub const SNAP_KEY_LEFT: u8 = 4;
pub const SNAP_KEY_RIGHT: u8 = 8;
pub const SNAP_KEY_JUMP: u8 = 16;
pub const SNAP_KEY_SPRINT: u8 = 32;
pub const SNAP_KEY_CROUCH: u8 = 64;
pub const SNAP_KEY_MELEE_LUNGE: u8 = 128;

const INPUT_FLAG_BUNDLED: u16 = 0x100;
const INPUT_BUNDLE_MAX_FRAMES: usize = 16;

#[inline]
pub fn write_header(w: &mut ByteWriter, opcode: NetOpcode, flags: u16) {
    w.u8(GAME_PROTO);
    w.u8(opcode as u8);
    w.u16(flags);
}

#[inline]
pub fn read_header(r: &mut ByteReader<'_>) -> Option<(NetOpcode, u16)> {
    let proto = r.u8();
    if proto != GAME_PROTO {
        return None;
    }
    let opcode = NetOpcode::from_u8(r.u8())?;
    let flags = r.u16();
    if !r.is_ok() {
        return None;
    }
    Some((opcode, flags))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputFrame {
    pub sequence: u32,
    pub keys: u8,
    pub yaw: f64,
    pub pitch: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputDgPacket {
    pub frame: InputFrame,
    /// Low 4 bits = rolling jump counter, high 4 bits = rolling meleeLunge counter.
    pub edge_counters: u8,
}

impl InputDgPacket {
    #[inline]
    pub const fn jump_counter(self) -> u8 {
        self.edge_counters & 0x0f
    }

    #[inline]
    pub const fn lunge_counter(self) -> u8 {
        (self.edge_counters >> 4) & 0x0f
    }

    #[inline]
    pub const fn pack_edge_counters(jump: u8, lunge: u8) -> u8 {
        (jump & 0x0f) | ((lunge & 0x0f) << 4)
    }

    /// The receiver rule for a 4-bit edge counter: an edge fires when the
    /// counter differs from the last one seen. Any advance fires exactly one
    /// edge, wrap included, so a gap of lost datagrams (more than 7
    /// included) is still one jump or lunge. TS mirror: `inputDgEdgeFired`.
    #[inline]
    pub const fn edge_fired(prev: u8, next: u8) -> bool {
        (prev ^ next) & 0x0f != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AimPacket {
    pub yaw: f32,
    pub pitch: f32,
    pub origin: Option<[f32; 3]>,
    pub sequence: Option<u32>,
    pub client_tick: Option<u32>,
    pub last_applied_snapshot_tick: Option<u32>,
}

pub fn encode_input_single(w: &mut ByteWriter, frame: InputFrame) {
    write_header(w, NetOpcode::Input, 0);
    write_input_frame(w, frame);
}

pub fn encode_input_bundle(w: &mut ByteWriter, frames: &[InputFrame]) {
    if frames.is_empty() {
        return;
    }
    let start = frames.len().saturating_sub(INPUT_BUNDLE_MAX_FRAMES);
    let slice = &frames[start..];
    write_header(
        w,
        NetOpcode::Input,
        INPUT_FLAG_BUNDLED | (slice.len() as u16),
    );
    for &f in slice {
        write_input_frame(w, f);
    }
}

pub fn decode_input(r: &mut ByteReader<'_>, flags: u16) -> Option<Vec<InputFrame>> {
    if (flags & INPUT_FLAG_BUNDLED) != 0 {
        let count = usize::from((flags & 0xff) as u8).min(INPUT_BUNDLE_MAX_FRAMES);
        if count == 0 {
            return None;
        }
        let mut frames = Vec::with_capacity(count);
        for _ in 0..count {
            frames.push(read_input_frame(r));
        }
        r.is_ok().then_some(frames)
    } else {
        let f = read_input_frame(r);
        r.is_ok().then_some(vec![f])
    }
}

pub fn encode_input_dg(w: &mut ByteWriter, pkt: InputDgPacket) {
    write_header(w, NetOpcode::InputDg, 0);
    write_input_frame(w, pkt.frame);
    w.u8(pkt.edge_counters);
}

pub fn decode_input_dg(r: &mut ByteReader<'_>) -> Option<InputDgPacket> {
    let frame = read_input_frame(r);
    let edge_counters = r.u8();
    r.is_ok().then_some(InputDgPacket {
        frame,
        edge_counters,
    })
}

pub fn encode_aim(w: &mut ByteWriter, opcode: NetOpcode, pkt: &AimPacket) {
    let mut flags = 0u16;
    if pkt.origin.is_some() {
        flags |= 1;
    }
    if pkt.sequence.is_some() {
        flags |= 2;
    }
    if pkt.client_tick.is_some() {
        flags |= 4;
    }
    if pkt.last_applied_snapshot_tick.is_some() {
        flags |= 8;
    }
    write_header(w, opcode, flags);
    w.f32(pkt.yaw);
    w.f32(pkt.pitch);
    if let Some([x, y, z]) = pkt.origin {
        w.f32(x);
        w.f32(y);
        w.f32(z);
    }
    if let Some(seq) = pkt.sequence {
        w.u32(seq);
    }
    if let Some(ct) = pkt.client_tick {
        w.u32(ct);
    }
    if let Some(last) = pkt.last_applied_snapshot_tick {
        w.u32(last);
    }
}

pub fn decode_aim(r: &mut ByteReader<'_>, flags: u16) -> Option<AimPacket> {
    let yaw = r.f32();
    let pitch = r.f32();
    let origin = if (flags & 1) != 0 {
        Some([r.f32(), r.f32(), r.f32()])
    } else {
        None
    };
    let sequence = if (flags & 2) != 0 {
        Some(r.u32())
    } else {
        None
    };
    let client_tick = if (flags & 4) != 0 {
        Some(r.u32())
    } else {
        None
    };
    let last_applied_snapshot_tick = if (flags & 8) != 0 {
        Some(r.u32())
    } else {
        None
    };
    r.is_ok().then_some(AimPacket {
        yaw,
        pitch,
        origin,
        sequence,
        client_tick,
        last_applied_snapshot_tick,
    })
}

#[inline]
fn write_input_frame(w: &mut ByteWriter, f: InputFrame) {
    w.u32(f.sequence);
    w.u8(f.keys);
    w.i16(to_milli_i16(f.yaw));
    w.i16(to_milli_i16(f.pitch));
}

#[inline]
fn read_input_frame(r: &mut ByteReader<'_>) -> InputFrame {
    let sequence = r.u32();
    let keys = r.u8();
    let yaw = from_milli(i32::from(r.i16()));
    let pitch = from_milli(i32::from(r.i16()));
    InputFrame {
        sequence,
        keys,
        yaw,
        pitch,
    }
}
