//! Public browser WASM core for deterministic client prediction, collision, and wire encoding.
//! Zero `private/` dependencies; safe to mirror to the public community repo.

use doors_net::{
    ByteWriter, InputDgPacket, InputFrame, SNAP_KEY_BACKWARD, SNAP_KEY_CROUCH, SNAP_KEY_FORWARD,
    SNAP_KEY_JUMP, SNAP_KEY_LEFT, SNAP_KEY_MELEE_LUNGE, SNAP_KEY_RIGHT, SNAP_KEY_SPRINT,
    encode_input_dg,
};
use doors_sim::{MoveInput, MoveState, MoveStepOptions, step_move};
use doors_world::{DoorsMap, MapCollision, Vec3, WindowBody};
use wasm_bindgen::prelude::*;

pub const MOVE_STATE_STRIDE: usize = 12;

#[wasm_bindgen]
pub fn engine_tick_hz() -> u32 {
    doors_sim::TICK_HZ
}

/// Encode an unreliable `InputDg` (opcode 47) packet with 4-bit rolling jump & lunge counters.
#[wasm_bindgen]
pub fn encode_input_dg_packet(
    sequence: u32,
    keys: u8,
    yaw: f64,
    pitch: f64,
    jump_counter: u8,
    lunge_counter: u8,
) -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(16);
    encode_input_dg(
        &mut w,
        InputDgPacket {
            frame: InputFrame {
                sequence,
                keys,
                yaw,
                pitch,
            },
            edge_counters: InputDgPacket::pack_edge_counters(jump_counter, lunge_counter),
        },
    );
    w.into_vec()
}

/// Zero-copy `InputDg` encoder: writes into a buffer it owns and returns the
/// length; JS reads `Uint8Array(memory.buffer, ptr(), len)`. The buffer's
/// address never changes (16-byte capacity, the packet is 14 bytes).
#[wasm_bindgen]
pub struct WasmInputDgEncoder {
    w: ByteWriter,
}

impl Default for WasmInputDgEncoder {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen]
impl WasmInputDgEncoder {
    #[wasm_bindgen(constructor)]
    pub fn new() -> WasmInputDgEncoder {
        let mut w = ByteWriter::with_capacity(16);
        // Pin the address: encode once so `ptr()` is valid before first use.
        encode_input_dg(&mut w, InputDgPacket { frame: InputFrame { sequence: 0, keys: 0, yaw: 0.0, pitch: 0.0 }, edge_counters: 0 });
        Self { w }
    }

    /// Same bytes as [`encode_input_dg_packet`]; returns the packet length.
    pub fn encode(&mut self, sequence: u32, keys: u8, yaw: f64, pitch: f64, jump_counter: u8, lunge_counter: u8) -> u32 {
        self.w.clear();
        encode_input_dg(
            &mut self.w,
            InputDgPacket {
                frame: InputFrame { sequence, keys, yaw, pitch },
                edge_counters: InputDgPacket::pack_edge_counters(jump_counter, lunge_counter),
            },
        );
        self.w.len() as u32
    }

    pub fn ptr(&self) -> usize {
        self.w.as_slice().as_ptr() as usize
    }
}

/// Stateful in-WASM movement predictor and map collision wrapper.
///
/// Two ways to call it. The copying calls (`set_state`, `step`, `write_state`,
/// `resolve_position`) take JS arrays, which wasm-bindgen copies through
/// `__wbindgen_malloc`. The zero-copy calls work on buffers the predictor
/// owns: JS builds `Float64Array(memory.buffer, state_ptr(), MOVE_STATE_STRIDE)`
/// once (again after memory growth detaches it), writes the state there,
/// calls `load_state` / `step_in_place`, and reads the result back from the
/// same view.
#[wasm_bindgen]
pub struct WasmPredictor {
    collision: MapCollision,
    state: MoveState,
    state_buf: Vec<f64>,
    xz_buf: Vec<f64>,
}

#[wasm_bindgen]
impl WasmPredictor {
    #[wasm_bindgen(constructor)]
    pub fn new(map_json: &str) -> Result<WasmPredictor, JsValue> {
        let map = DoorsMap::from_json_str(map_json)
            .map_err(|e| JsValue::from_str(&format!("invalid map json: {e}")))?;
        let collision = MapCollision::new(map, WindowBody::Human);
        Ok(Self {
            collision,
            state: MoveState::default(),
            state_buf: vec![0.0; MOVE_STATE_STRIDE],
            xz_buf: vec![0.0; 2],
        })
    }

    /// Address of the owned `MOVE_STATE_STRIDE` f64 state buffer.
    pub fn state_ptr(&self) -> usize {
        self.state_buf.as_ptr() as usize
    }

    /// Address of the owned `[x, z]` buffer `resolve_position_in_place` fills.
    pub fn xz_ptr(&self) -> usize {
        self.xz_buf.as_ptr() as usize
    }

    /// Door walk-in clamp (open during the door cycle, closed while doors are
    /// shut). Mirrors TS `MapCollision.doorWalkInEnabled`; default true.
    pub fn set_door_walk_in_enabled(&mut self, enabled: bool) {
        self.collision.door_walk_in_enabled = enabled;
    }

    /// Current door walk-in clamp.
    pub fn door_walk_in_enabled(&self) -> bool {
        self.collision.door_walk_in_enabled
    }

    /// `set_state` from the owned state buffer.
    pub fn load_state(&mut self) {
        self.state = move_state_from(&self.state_buf);
    }

    /// `step` writing into the owned state buffer. Same flags as `step`.
    pub fn step_in_place(
        &mut self,
        dt: f64,
        yaw: f64,
        keys: u8,
        weapon_move_mult: f64,
        move_speed_scale: f64,
        stall_stamina_spend: bool,
    ) -> u8 {
        let flags = self.advance(dt, yaw, keys, weapon_move_mult, move_speed_scale, stall_stamina_spend);
        write_move_state(&self.state, &mut self.state_buf);
        flags
    }

    /// `resolve_position` writing `[x, z]` into the owned xz buffer.
    pub fn resolve_position_in_place(&mut self, x: f64, z: f64, radius: f64, feet_y: f64, head_y: f64) {
        let p = self.collision.resolve_position(x, z, radius, feet_y, head_y, 0.0);
        self.xz_buf[0] = p.x;
        self.xz_buf[1] = p.z;
    }

    /// Sync authoritative or initial `MoveState` from a flat 12-element `Float64Array`:
    /// `[x, y, z, velocity_y, on_ground, crouch, sprint_stamina, slide_remaining,
    ///   slide_dir_x, slide_dir_z, slide_force_crouch, crouch_held_ticks]`
    pub fn set_state(&mut self, flat: &[f64]) {
        if flat.len() < MOVE_STATE_STRIDE {
            return;
        }
        self.state = move_state_from(flat);
    }

    /// Copy the current `MoveState` into a 12-element `Float64Array`.
    pub fn write_state(&self, out: &mut [f64]) {
        write_move_state(&self.state, out);
    }

    /// Advance one deterministic movement tick.
    /// Writes the 12 updated `MoveState` scalars into `out` and returns event flags:
    /// bit 0 = jumped, bit 1 = slide_started, bit 2 = melee_lunge_started.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        dt: f64,
        yaw: f64,
        keys: u8,
        weapon_move_mult: f64,
        move_speed_scale: f64,
        stall_stamina_spend: bool,
        out: &mut [f64],
    ) -> u8 {
        let flags = self.advance(dt, yaw, keys, weapon_move_mult, move_speed_scale, stall_stamina_spend);
        write_move_state(&self.state, out);
        flags
    }

    /// Resolve a horizontal cylinder against the loaded map collision.
    /// Writes `[x, z]` into `out_xz`.
    pub fn resolve_position(
        &self,
        x: f64,
        z: f64,
        radius: f64,
        feet_y: f64,
        head_y: f64,
        out_xz: &mut [f64],
    ) {
        let p = self
            .collision
            .resolve_position(x, z, radius, feet_y, head_y, 0.0);
        if out_xz.len() >= 2 {
            out_xz[0] = p.x;
            out_xz[1] = p.z;
        }
    }

    /// Raycast against static map geometry; returns hit distance or `-1.0` if no hit.
    #[allow(clippy::too_many_arguments)]
    pub fn raycast(
        &self,
        ox: f64,
        oy: f64,
        oz: f64,
        dx: f64,
        dy: f64,
        dz: f64,
        max_dist: f64,
    ) -> f64 {
        self.collision
            .raycast_solid(Vec3::new(ox, oy, oz), Vec3::new(dx, dy, dz), max_dist)
            .unwrap_or(-1.0)
    }
}

impl WasmPredictor {
    /// One deterministic movement tick on `self.state`; returns event flags.
    fn advance(
        &mut self,
        dt: f64,
        yaw: f64,
        keys: u8,
        weapon_move_mult: f64,
        move_speed_scale: f64,
        stall_stamina_spend: bool,
    ) -> u8 {
        let input = MoveInput {
            forward: (keys & SNAP_KEY_FORWARD) != 0,
            backward: (keys & SNAP_KEY_BACKWARD) != 0,
            left: (keys & SNAP_KEY_LEFT) != 0,
            right: (keys & SNAP_KEY_RIGHT) != 0,
            jump: (keys & SNAP_KEY_JUMP) != 0,
            sprint: (keys & SNAP_KEY_SPRINT) != 0,
            crouch: (keys & SNAP_KEY_CROUCH) != 0,
            melee_lunge: (keys & SNAP_KEY_MELEE_LUNGE) != 0,
            yaw,
        };
        let res = step_move(
            self.state,
            Some(input),
            &self.collision,
            MoveStepOptions {
                dt,
                weapon_move_mult,
                move_speed_scale,
                stall_stamina_spend,
                hold_crouch_timer: false,
            },
        );
        self.state = res.state;
        (u8::from(res.jumped))
            | (u8::from(res.slide_started) << 1)
            | (u8::from(res.melee_lunge_started) << 2)
    }
}

fn move_state_from(flat: &[f64]) -> MoveState {
    MoveState {
        x: flat[0],
        y: flat[1],
        z: flat[2],
        velocity_y: flat[3],
        on_ground: flat[4] != 0.0,
        crouch: flat[5] != 0.0,
        sprint_stamina: flat[6],
        slide_remaining: flat[7],
        slide_dir_x: flat[8],
        slide_dir_z: flat[9],
        slide_force_crouch: flat[10] != 0.0,
        crouch_held_ticks: flat[11].max(0.0) as u32,
    }
}

#[inline]
fn write_move_state(s: &MoveState, out: &mut [f64]) {
    if out.len() < MOVE_STATE_STRIDE {
        return;
    }
    out[0] = s.x;
    out[1] = s.y;
    out[2] = s.z;
    out[3] = s.velocity_y;
    out[4] = if s.on_ground { 1.0 } else { 0.0 };
    out[5] = if s.crouch { 1.0 } else { 0.0 };
    out[6] = s.sprint_stamina;
    out[7] = s.slide_remaining;
    out[8] = s.slide_dir_x;
    out[9] = s.slide_dir_z;
    out[10] = if s.slide_force_crouch { 1.0 } else { 0.0 };
    out[11] = f64::from(s.crouch_held_ticks);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// E2: the zero-copy calls give the copying calls' results bit for bit.
    #[test]
    fn in_place_calls_match_copying_calls_bit_for_bit() {
        let map_json = std::fs::read_to_string(
            doors_test_assets::map("arena/Courtyard"),
        )
        .expect("read Courtyard");
        let mut copying = WasmPredictor::new(&map_json).unwrap();
        let mut in_place = WasmPredictor::new(&map_json).unwrap();
        let start = [3.0, 1.7, -2.0, 0.0, 1.0, 0.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        copying.set_state(&start);
        in_place.state_buf.copy_from_slice(&start);
        in_place.load_state();
        let mut out = [0.0f64; MOVE_STATE_STRIDE];
        for i in 0..600u32 {
            let keys = [SNAP_KEY_FORWARD, SNAP_KEY_FORWARD | SNAP_KEY_SPRINT, SNAP_KEY_LEFT | SNAP_KEY_JUMP, SNAP_KEY_CROUCH, 0][(i / 37) as usize % 5];
            let yaw = f64::from(i) * 0.013;
            let a = copying.step(1.0 / 60.0, yaw, keys, 1.0, 1.0, false, &mut out);
            let b = in_place.step_in_place(1.0 / 60.0, yaw, keys, 1.0, 1.0, false);
            assert_eq!(a, b, "flags at step {i}");
            for k in 0..MOVE_STATE_STRIDE {
                assert_eq!(out[k].to_bits(), in_place.state_buf[k].to_bits(), "field {k} at step {i}");
            }
        }
        let mut xz = [0.0f64; 2];
        copying.resolve_position(1.0, 2.0, 0.4, 0.0, 1.8, &mut xz);
        in_place.resolve_position_in_place(1.0, 2.0, 0.4, 0.0, 1.8);
        assert_eq!([xz[0].to_bits(), xz[1].to_bits()], [in_place.xz_buf[0].to_bits(), in_place.xz_buf[1].to_bits()]);

        let mut enc = WasmInputDgEncoder::new();
        let ptr = enc.ptr();
        let len = enc.encode(42, SNAP_KEY_FORWARD | SNAP_KEY_SPRINT, 0.25, -0.1, 3, 2) as usize;
        assert_eq!(enc.w.as_slice()[..len], encode_input_dg_packet(42, SNAP_KEY_FORWARD | SNAP_KEY_SPRINT, 0.25, -0.1, 3, 2)[..]);
        assert_eq!(enc.ptr(), ptr, "encoder buffer never moves");
    }

    #[test]
    fn wasm_predictor_steps_and_encodes_input_dg() {
        let map_json = std::fs::read_to_string(
            doors_test_assets::map("arena/Courtyard"),
        )
        .expect("read Courtyard");
        let mut pred = WasmPredictor::new(&map_json).expect("construct predictor");
        let mut out = [0.0f64; MOVE_STATE_STRIDE];
        pred.write_state(&mut out);
        let z0 = out[2];
        let flags = pred.step(
            1.0 / 60.0,
            0.0,
            SNAP_KEY_FORWARD | SNAP_KEY_JUMP,
            1.0,
            1.0,
            false,
            &mut out,
        );
        assert_ne!(flags & 1, 0, "expected jump flag");
        assert!(out[2] < z0, "expected forward movement along -Z");

        let pkt = encode_input_dg_packet(7, SNAP_KEY_FORWARD, 0.5, -0.1, 3, 1);
        assert_eq!(pkt.len(), 14);
        assert_eq!(pkt[1], 47); // NetOpcode::InputDg
    }
}
