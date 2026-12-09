//! Deterministic 60 Hz movement step matching `server-community/shared/sim/moveStep.ts`.

use crate::constants::{
    CROUCH_HOLD_TICKS, DT, MELEE_LUNGE_DURATION_S, MOVE_GRAVITY, MOVE_JUMP_VELOCITY,
    MOVE_PLAYER_RADIUS, MOVE_STAND_COLLISION_H, MOVE_STAND_EYE, SLIDE_DURATION_S,
    SPRINT_DURATION_S, jump_stamina_cost_seconds, move_collision_height, move_eye_height,
    move_speed_for_input, slide_stamina_cost_seconds, sprint_drain_per_second,
    sprint_regen_per_second,
};
use doors_math::{distance_squared2, distance2, fast_sin_cos, max, min};
use doors_world::{MapCollision, PLAYER_RADIUS, STAND_COLLISION_HEIGHT, Vec2};

/// Minimal collision surface used by `step_move` (implemented by `MapCollision` and test doubles).
pub trait MoveCollision {
    fn resolve_position(
        &self,
        x: f64,
        z: f64,
        radius: Option<f64>,
        feet_y: f64,
        head_y: f64,
    ) -> Vec2;

    fn has_headroom(&self, x: f64, z: f64, feet_y: f64, head_y: f64, radius: Option<f64>) -> bool;

    fn floor_y_at(&self, _x: f64, _z: f64, _feet_y: f64) -> Option<f64> {
        None
    }

    fn ceiling_y_at(&self, _x: f64, _z: f64, _feet_y: f64) -> Option<f64> {
        None
    }

    fn below_ground(&self) -> bool {
        false
    }
}

/// Empty open-space collision for unit tests.
pub struct NoCollision;

impl MoveCollision for NoCollision {
    fn resolve_position(
        &self,
        x: f64,
        z: f64,
        _radius: Option<f64>,
        _feet_y: f64,
        _head_y: f64,
    ) -> Vec2 {
        Vec2::new(x, z)
    }

    fn has_headroom(
        &self,
        _x: f64,
        _z: f64,
        _feet_y: f64,
        _head_y: f64,
        _radius: Option<f64>,
    ) -> bool {
        true
    }
}

impl MoveCollision for MapCollision {
    fn resolve_position(
        &self,
        x: f64,
        z: f64,
        radius: Option<f64>,
        feet_y: f64,
        head_y: f64,
    ) -> Vec2 {
        MapCollision::resolve_position(
            self,
            x,
            z,
            radius.unwrap_or(PLAYER_RADIUS),
            feet_y,
            head_y,
            0.0,
        )
    }

    fn has_headroom(&self, x: f64, z: f64, feet_y: f64, head_y: f64, radius: Option<f64>) -> bool {
        MapCollision::has_headroom(self, x, z, feet_y, head_y, radius.unwrap_or(PLAYER_RADIUS))
    }
}

/// Zombots body-aware collision view sharing `&MapCollision` without allocation.
pub struct BodyMoveCollision<'a> {
    pub map: &'a MapCollision,
    pub zombie_climb: bool,
}

impl MoveCollision for BodyMoveCollision<'_> {
    fn resolve_position(
        &self,
        x: f64,
        z: f64,
        radius: Option<f64>,
        feet_y: f64,
        head_y: f64,
    ) -> Vec2 {
        self.map.resolve_body(
            x,
            z,
            radius.unwrap_or(PLAYER_RADIUS),
            feet_y,
            head_y,
            0.0,
            self.zombie_climb,
        )
    }

    fn has_headroom(&self, x: f64, z: f64, feet_y: f64, head_y: f64, radius: Option<f64>) -> bool {
        let r = self.resolve_position(x, z, radius, feet_y, head_y);
        distance2(r.x - x, r.z - z) <= 0.08
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MoveInput {
    pub forward: bool,
    pub backward: bool,
    pub left: bool,
    pub right: bool,
    pub jump: bool,
    pub sprint: bool,
    pub crouch: bool,
    pub melee_lunge: bool,
    pub yaw: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveState {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub velocity_y: f64,
    pub on_ground: bool,
    pub crouch: bool,
    pub sprint_stamina: f64,
    pub slide_remaining: f64,
    pub slide_dir_x: f64,
    pub slide_dir_z: f64,
    pub slide_force_crouch: bool,
    pub crouch_held_ticks: u32,
}

impl Default for MoveState {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: MOVE_STAND_EYE,
            z: 0.0,
            velocity_y: 0.0,
            on_ground: true,
            crouch: false,
            sprint_stamina: SPRINT_DURATION_S,
            slide_remaining: 0.0,
            slide_dir_x: 0.0,
            slide_dir_z: 0.0,
            slide_force_crouch: false,
            crouch_held_ticks: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveStepOptions {
    pub dt: f64,
    pub weapon_move_mult: f64,
    pub move_speed_scale: f64,
    pub stall_stamina_spend: bool,
    pub hold_crouch_timer: bool,
}

impl Default for MoveStepOptions {
    fn default() -> Self {
        Self {
            dt: DT,
            weapon_move_mult: 1.0,
            move_speed_scale: 1.0,
            stall_stamina_spend: false,
            hold_crouch_timer: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveStepResult {
    pub state: MoveState,
    pub jumped: bool,
    pub slide_started: bool,
    pub melee_lunge_started: bool,
}

const BLINK_STEP: f64 = 0.15;
const BLINK_REACH_EPS: f64 = 0.08;
const BLINK_DIR_EPS_SQ: f64 = 1e-8 * 1e-8;
const BLINK_REACH_EPS_SQ: f64 = BLINK_REACH_EPS * BLINK_REACH_EPS;
const BLINK_STUCK_EPS_SQ: f64 = 1e-5 * 1e-5;

#[allow(clippy::too_many_arguments)]
pub fn blink_along_yaw<C: MoveCollision + ?Sized>(
    collision: &C,
    x: f64,
    z: f64,
    yaw: f64,
    distance: f64,
    feet_y: f64,
    head_y: f64,
    radius: f64,
) -> Vec2 {
    if distance <= 0.0 || !distance.is_finite() {
        return Vec2::new(x, z);
    }
    if !x.is_finite() || !z.is_finite() || !yaw.is_finite() {
        return Vec2::new(x, z);
    }

    let sc = fast_sin_cos(yaw);
    let dir_x = -sc.sin;
    let dir_z = -sc.cos;
    if distance_squared2(dir_x, dir_z) < BLINK_DIR_EPS_SQ {
        return Vec2::new(x, z);
    }

    let mut cx = x;
    let mut cz = z;
    let mut remaining = distance;

    while remaining > 1e-6 {
        let step = min(BLINK_STEP, remaining);
        let want_x = cx + dir_x * step;
        let want_z = cz + dir_z * step;
        let got = collision.resolve_position(want_x, want_z, Some(radius), feet_y, head_y);
        if distance_squared2(got.x - want_x, got.z - want_z) > BLINK_REACH_EPS_SQ {
            break;
        }
        if distance_squared2(got.x - cx, got.z - cz) < BLINK_STUCK_EPS_SQ {
            break;
        }
        cx = got.x;
        cz = got.z;
        remaining -= step;
    }

    Vec2::new(cx, cz)
}

#[inline]
pub fn blink_along_yaw_default<C: MoveCollision + ?Sized>(
    collision: &C,
    x: f64,
    z: f64,
    yaw: f64,
    distance: f64,
) -> Vec2 {
    blink_along_yaw(
        collision,
        x,
        z,
        yaw,
        distance,
        0.0,
        STAND_COLLISION_HEIGHT,
        MOVE_PLAYER_RADIUS,
    )
}

#[inline]
fn clear_slide(s: &mut MoveState) {
    s.slide_remaining = 0.0;
    s.slide_dir_x = 0.0;
    s.slide_dir_z = 0.0;
    s.slide_force_crouch = false;
}

#[inline]
pub const fn is_forward_ish_move(input: &MoveInput) -> bool {
    !input.backward && (input.forward || input.left || input.right)
}

#[inline]
pub fn can_start_move_burst(s: &MoveState, input: &MoveInput) -> bool {
    if s.slide_remaining > 0.0 {
        return false;
    }
    if !s.on_ground {
        return false;
    }
    if !is_forward_ish_move(input) {
        return false;
    }
    s.sprint_stamina >= slide_stamina_cost_seconds()
}

fn try_start_move_burst(
    s: &mut MoveState,
    input: &MoveInput,
    force_crouch: bool,
    stall_stamina_spend: bool,
) -> bool {
    if !can_start_move_burst(s, input) {
        return false;
    }
    let sc = fast_sin_cos(input.yaw);
    let mut mx = 0.0;
    let mut mz = 0.0;
    if input.forward {
        mx -= sc.sin;
        mz -= sc.cos;
    }
    if input.left {
        mx -= sc.cos;
        mz += sc.sin;
    }
    if input.right {
        mx += sc.cos;
        mz -= sc.sin;
    }
    let len = distance2(mx, mz);
    if len <= 1e-6 {
        return false;
    }
    let inv = 1.0 / len;
    let cost = slide_stamina_cost_seconds();
    s.slide_dir_x = mx * inv;
    s.slide_dir_z = mz * inv;
    s.slide_remaining = if force_crouch {
        SLIDE_DURATION_S
    } else {
        MELEE_LUNGE_DURATION_S
    };
    s.slide_force_crouch = force_crouch;
    if !stall_stamina_spend {
        s.sprint_stamina = max(0.0, s.sprint_stamina - cost);
    }
    true
}

pub fn step_move<C: MoveCollision + ?Sized>(
    state_in: MoveState,
    input: Option<MoveInput>,
    collision: &C,
    opts: MoveStepOptions,
) -> MoveStepResult {
    let dt = if opts.dt > 0.0 && opts.dt.is_finite() {
        opts.dt
    } else {
        0.0
    };
    let weapon_move_mult = opts.weapon_move_mult;
    let move_speed_scale = opts.move_speed_scale;
    let stall_stamina_spend = opts.stall_stamina_spend;
    let hold_crouch_timer = opts.hold_crouch_timer;

    let mut s = state_in;
    let mut jumped = false;
    let mut slide_started = false;
    let mut melee_lunge_started = false;

    if let Some(input) = input {
        let held_before = s.crouch_held_ticks;
        let crouch_rising = input.crouch && held_before == 0;
        let mut tap_released = false;

        if input.crouch {
            if crouch_rising && input.sprint {
                if try_start_move_burst(&mut s, &input, true, stall_stamina_spend) {
                    slide_started = true;
                }
                s.crouch_held_ticks = CROUCH_HOLD_TICKS;
            } else if held_before >= CROUCH_HOLD_TICKS || !s.on_ground {
                s.crouch_held_ticks = CROUCH_HOLD_TICKS;
            } else if !hold_crouch_timer {
                s.crouch_held_ticks = held_before + 1;
            }
        } else {
            tap_released = held_before > 0 && held_before < CROUCH_HOLD_TICKS;
            s.crouch_held_ticks = 0;
        }
        let want_crouch = input.crouch;

        if tap_released && try_start_move_burst(&mut s, &input, true, stall_stamina_spend) {
            slide_started = true;
        }

        if input.melee_lunge && try_start_move_burst(&mut s, &input, false, stall_stamina_spend) {
            melee_lunge_started = true;
        }

        let mut next_crouch = want_crouch;
        if s.slide_remaining > 0.0 && s.slide_force_crouch {
            next_crouch = true;
        }
        if s.crouch && !next_crouch {
            let feet_y = max(0.0, s.y - move_eye_height(true));
            if !collision.has_headroom(s.x, s.z, feet_y, feet_y + MOVE_STAND_COLLISION_H, None) {
                next_crouch = true;
            }
        }
        if next_crouch != s.crouch {
            s.y += move_eye_height(next_crouch) - move_eye_height(s.crouch);
            s.crouch = next_crouch;
        }

        let sc = fast_sin_cos(input.yaw);
        let mut mx = 0.0;
        let mut mz = 0.0;
        if input.forward {
            mx -= sc.sin;
            mz -= sc.cos;
        }
        if input.backward {
            mx += sc.sin;
            mz += sc.cos;
        }
        if input.left {
            mx -= sc.cos;
            mz += sc.sin;
        }
        if input.right {
            mx += sc.cos;
            mz -= sc.sin;
        }

        let len = distance2(mx, mz);
        let sliding = s.slide_remaining > 0.0;
        let wants_sprint = input.sprint && !s.crouch && !sliding;
        let can_sprint = wants_sprint && s.sprint_stamina > 0.0;
        let effectively_sprinting = can_sprint && len > 0.0;

        if effectively_sprinting {
            if !stall_stamina_spend {
                s.sprint_stamina = max(0.0, s.sprint_stamina - sprint_drain_per_second() * dt);
            }
        } else if !wants_sprint && !sliding && s.on_ground {
            let rate = sprint_regen_per_second(s.crouch, len > 0.0);
            s.sprint_stamina = min(SPRINT_DURATION_S, s.sprint_stamina + rate * dt);
        }

        if sliding {
            let speed =
                move_speed_for_input(false, true, weapon_move_mult, true, false) * move_speed_scale;
            s.x += s.slide_dir_x * speed * dt;
            s.z += s.slide_dir_z * speed * dt;
            s.slide_remaining = max(0.0, s.slide_remaining - dt);
            if s.slide_remaining <= 0.0 {
                clear_slide(&mut s);
                if input.crouch && s.crouch {
                    s.crouch_held_ticks = CROUCH_HOLD_TICKS;
                } else if !want_crouch && s.crouch {
                    let feet_y = max(0.0, s.y - move_eye_height(true));
                    if collision.has_headroom(
                        s.x,
                        s.z,
                        feet_y,
                        feet_y + MOVE_STAND_COLLISION_H,
                        None,
                    ) {
                        s.y += move_eye_height(false) - move_eye_height(true);
                        s.crouch = false;
                    }
                }
            }
        } else if len > 0.0 {
            let speed =
                move_speed_for_input(can_sprint, s.crouch, weapon_move_mult, false, !s.on_ground)
                    * move_speed_scale;
            let scale = (speed * dt) / len;
            s.x += mx * scale;
            s.z += mz * scale;
        }

        if input.jump && s.on_ground {
            if !stall_stamina_spend {
                s.sprint_stamina = max(0.0, s.sprint_stamina - jump_stamina_cost_seconds());
            }
            s.velocity_y = MOVE_JUMP_VELOCITY;
            s.on_ground = false;
            if s.slide_remaining > 0.0 {
                clear_slide(&mut s);
            }
            jumped = true;
        }
    } else {
        if s.slide_remaining > 0.0 {
            let speed =
                move_speed_for_input(false, true, weapon_move_mult, true, false) * move_speed_scale;
            s.x += s.slide_dir_x * speed * dt;
            s.z += s.slide_dir_z * speed * dt;
            s.slide_remaining = max(0.0, s.slide_remaining - dt);
            if s.slide_remaining <= 0.0 {
                clear_slide(&mut s);
            } else if !s.crouch {
                s.y += move_eye_height(true) - move_eye_height(false);
                s.crouch = true;
            }
        }
        if s.slide_remaining <= 0.0 && s.on_ground {
            let rate = sprint_regen_per_second(s.crouch, false);
            s.sprint_stamina = min(SPRINT_DURATION_S, s.sprint_stamina + rate * dt);
        }
    }

    let ground_eye = move_eye_height(s.crouch);
    s.velocity_y -= MOVE_GRAVITY * dt;
    s.y += s.velocity_y * dt;
    let stand_feet_y = s.y - move_eye_height(false);
    let reported_floor_y = collision.floor_y_at(s.x, s.z, stand_feet_y).unwrap_or(0.0);
    let elevated_floor_y = if collision.below_ground() {
        reported_floor_y
    } else {
        max(0.0, reported_floor_y)
    };

    if s.velocity_y <= 0.0
        && ((s.crouch && s.on_ground && stand_feet_y <= elevated_floor_y + 0.05)
            || s.y <= elevated_floor_y + ground_eye)
    {
        s.y = elevated_floor_y + ground_eye;
        s.velocity_y = 0.0;
        s.on_ground = true;
    } else if !collision.below_ground() && s.y <= ground_eye {
        s.y = ground_eye;
        s.velocity_y = 0.0;
        s.on_ground = true;
    } else {
        s.on_ground = false;
    }

    if let Some(ceiling_y) = collision.ceiling_y_at(s.x, s.z, s.y - ground_eye) {
        let head_y = s.y - ground_eye + move_collision_height(s.crouch);
        if head_y > ceiling_y {
            s.y = ceiling_y - move_collision_height(s.crouch) + ground_eye;
            if s.velocity_y > 0.0 {
                s.velocity_y = 0.0;
            }
        }
    }

    let feet_y = if collision.below_ground() {
        s.y - ground_eye
    } else {
        max(0.0, s.y - ground_eye)
    };
    let head_y = feet_y + move_collision_height(s.crouch);
    let resolved = collision.resolve_position(s.x, s.z, None, feet_y, head_y);
    s.x = resolved.x;
    s.z = resolved.z;

    MoveStepResult {
        state: s,
        jumped,
        slide_started,
        melee_lunge_started,
    }
}

pub fn step_move_ticks<C: MoveCollision + ?Sized>(
    state_in: MoveState,
    input: Option<MoveInput>,
    collision: &C,
    opts: MoveStepOptions,
    ticks: u32,
) -> MoveState {
    let mut state = state_in;
    let mut jump = input.is_some_and(|i| i.jump);
    let mut melee_lunge = input.is_some_and(|i| i.melee_lunge);
    for i in 0..ticks {
        let frame = input.map(|mut inp| {
            inp.jump = jump && i == 0;
            inp.melee_lunge = melee_lunge && i == 0;
            inp
        });
        let res = step_move(state, frame, collision, opts);
        state = res.state;
        if res.jumped {
            jump = false;
        }
        if res.melee_lunge_started {
            melee_lunge = false;
        }
    }
    state
}
