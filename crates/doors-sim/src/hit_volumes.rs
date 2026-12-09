//! Transformed ellipsoid head + fitted cylinder body hit volumes & hitscan
//! matching `playerHitVolumes.ts`, `playerStance.ts`, `aimPitchVisual.ts`, and `hitscan.ts`.

use crate::constants::{MOVE_CROUCH_EYE, MOVE_JUMP_VELOCITY, MOVE_STAND_EYE, WALK_SPEED};
use doors_math::{
    HALF_PI, RAD_PER_DEG, exact_acos, exact_atan2, exact_cos, exact_log, exact_pow, exact_sin,
    exact_sqrt,
};
use doors_world::Vec3;

const PLAYER_AUTHORED_TORSO_BOTTOM_Y: f64 = 0.7;
const PLAYER_AUTHORED_TORSO_TOP_Y: f64 = 1.284;
const PLAYER_AUTHORED_HIP_Y: f64 = 0.58;
const PLAYER_AUTHORED_HIP_TOP_Y: f64 = 0.65;
const PLAYER_AUTHORED_HEAD_CENTER_Y: f64 = 1.55;
const PLAYER_AUTHORED_HEAD_TOP_Y: f64 = 1.77;

const PLAYER_HIP_OFFSET_Y: f64 = -0.025;
const PLAYER_HIP_Y: f64 = PLAYER_AUTHORED_HIP_Y + PLAYER_HIP_OFFSET_Y;
const PLAYER_UPPER_BODY_OFFSET_Y: f64 =
    PLAYER_AUTHORED_HIP_TOP_Y + PLAYER_HIP_OFFSET_Y - PLAYER_AUTHORED_TORSO_BOTTOM_Y;
const PLAYER_HEAD_SCALE: f64 = 1.28 * 1.1;
const PLAYER_HEAD_OFFSET_Y: f64 =
    -0.1 * (PLAYER_AUTHORED_TORSO_TOP_Y - PLAYER_AUTHORED_TORSO_BOTTOM_Y);
const PLAYER_ARM_OFFSET_Y: f64 = -0.05;
const PLAYER_NECK_BOTTOM_Y: f64 = 1.16;
const PLAYER_NECK_TOP_Y: f64 = 1.50;
const PLAYER_HEAD_TOP_Y: f64 = PLAYER_AUTHORED_HEAD_CENTER_Y
    + (PLAYER_AUTHORED_HEAD_TOP_Y - PLAYER_AUTHORED_HEAD_CENTER_Y) * PLAYER_HEAD_SCALE;
const PLAYER_FIGURE_SCALE: f64 =
    PLAYER_HEAD_TOP_Y / (PLAYER_HEAD_TOP_Y + PLAYER_UPPER_BODY_OFFSET_Y);
const PLAYER_HAND_THICKNESS_SCALE: f64 = 1.24;
const PLAYER_LEG_THICKNESS_SCALE: f64 = 1.16;
const PLAYER_STOCKY_LEG_THICKNESS_EXTRA: f64 = 1.2;
const LEG_THICKNESS: f64 = PLAYER_LEG_THICKNESS_SCALE * PLAYER_STOCKY_LEG_THICKNESS_EXTRA;
const PLAYER_HIP_PLATE_HALF_WIDTH: f64 = 0.17 * 1.1;
const PLAYER_LEG_HIP_INSET: f64 = 0.001;
const LEG_HIP_X: f64 = PLAYER_HIP_PLATE_HALF_WIDTH - 0.05 * LEG_THICKNESS - PLAYER_LEG_HIP_INSET;

const PLAYER_STAND_HEAD_TOP_WORLD_Y: f64 =
    (PLAYER_HEAD_TOP_Y + PLAYER_UPPER_BODY_OFFSET_Y + PLAYER_HEAD_OFFSET_Y) * PLAYER_FIGURE_SCALE;
const PLAYER_CROUCH_HEAD_TOP_Y: f64 = 1.0;
const PLAYER_CROUCH_SCALE_Y: f64 = PLAYER_CROUCH_HEAD_TOP_Y / PLAYER_STAND_HEAD_TOP_WORLD_Y;

const SPINE_PIVOT_Y: f64 = 0.88;
const AIM_PITCH_LIMIT: f64 = HALF_PI - 0.01;
const BODY_AIM_PITCH_LIMIT: f64 = 20.0 * RAD_PER_DEG;
const CROUCH_HALF_STRIDE: f64 = 0.11;

const REST_HEAD_Y: f64 =
    PLAYER_AUTHORED_HEAD_CENTER_Y + PLAYER_UPPER_BODY_OFFSET_Y + PLAYER_HEAD_OFFSET_Y;

const BODY_FIT_HALF_WIDTH: f64 = 0.271;
const BODY_FIT_HALF_DEPTH: f64 = 0.246;
const BODY_FIT_MIN_Y: f64 = 0.571;
const BODY_FIT_MAX_Y: f64 = 1.517;
const BODY_TOP_REDUCTION: f64 = 0.12;
const SHOULDER_HALF_WIDTH: f64 = 0.323;
const HIP_HALF_WIDTH: f64 = 0.281;
const HIP_HALF_DEPTH: f64 = 0.281;

const LOCOMOTION_ACTIVE_START: f64 = 0.55;
const LOCOMOTION_SPRINT_START: f64 = 6.4;
const LOCOMOTION_SPRINT_END: f64 = 8.5;
const SPRINT_MIN_FORWARD: f64 = 0.35;
const SPRINT_FULL_FORWARD: f64 = 0.7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitZone {
    Head,
    Body,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerHitPose {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub crouch: bool,
    pub slide: bool,
    pub yaw: f64,
    pub pitch: f64,
    pub velocity_x: f64,
    pub velocity_y: f64,
    pub velocity_z: f64,
    pub on_ground: Option<bool>,
    pub landing_amount: f64,
    pub scale: f64,
    pub scale_y: f64,
    pub slide_lead: f64,
}

impl Default for PlayerHitPose {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: MOVE_STAND_EYE,
            z: 0.0,
            crouch: false,
            slide: false,
            yaw: 0.0,
            pitch: 0.0,
            velocity_x: 0.0,
            velocity_y: 0.0,
            velocity_z: 0.0,
            on_ground: Some(true),
            landing_amount: 0.0,
            scale: 1.0,
            scale_y: 1.0,
            slide_lead: -1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitVolume {
    pub center: Vec3,
    pub x_axis: Vec3,
    pub y_axis: Vec3,
    pub z_axis: Vec3,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerHitVolumes {
    pub head: HitVolume,
    pub body: HitVolume,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolumeHit {
    pub zone: HitZone,
    pub distance: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitscanResult {
    pub target_index: usize,
    pub zone: HitZone,
    pub distance: f64,
    pub point: Vec3,
}

#[inline]
pub fn direction_from_yaw_pitch(yaw: f64, pitch: f64) -> Vec3 {
    let cos_pitch = exact_cos(pitch);
    Vec3::new(
        -exact_sin(yaw) * cos_pitch,
        exact_sin(pitch),
        -exact_cos(yaw) * cos_pitch,
    )
}

#[inline]
pub fn normalize_vec3(v: Vec3) -> Vec3 {
    let raw = exact_sqrt(v.x * v.x + v.y * v.y + v.z * v.z);
    let len = if raw == 0.0 { 1.0 } else { raw };
    let inv = 1.0 / len;
    Vec3::new(v.x * inv, v.y * inv, v.z * inv)
}

#[inline]
fn v(x: f64, y: f64, z: f64) -> Vec3 {
    Vec3::new(x, y, z)
}

#[inline]
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

#[inline]
fn add(a: Vec3, b: Vec3) -> Vec3 {
    v(a.x + b.x, a.y + b.y, a.z + b.z)
}

#[inline]
fn sub(a: Vec3, b: Vec3) -> Vec3 {
    v(a.x - b.x, a.y - b.y, a.z - b.z)
}

#[inline]
fn dot(a: Vec3, b: Vec3) -> f64 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

#[inline]
fn cross(a: Vec3, b: Vec3) -> Vec3 {
    v(
        a.y * b.z - a.z * b.y,
        a.z * b.x - a.x * b.z,
        a.x * b.y - a.y * b.x,
    )
}

#[inline]
fn rotate_x(p: Vec3, angle: f64) -> Vec3 {
    let c = exact_cos(angle);
    let s = exact_sin(angle);
    v(p.x, p.y * c - p.z * s, p.y * s + p.z * c)
}

#[inline]
fn rotate_y(p: Vec3, angle: f64) -> Vec3 {
    let c = exact_cos(angle);
    let s = exact_sin(angle);
    v(p.x * c + p.z * s, p.y, -p.x * s + p.z * c)
}

#[inline]
fn rotate_z(p: Vec3, angle: f64) -> Vec3 {
    let c = exact_cos(angle);
    let s = exact_sin(angle);
    v(p.x * c - p.y * s, p.x * s + p.y * c, p.z)
}

#[inline]
fn smooth_unit(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn smooth01(lo: f64, hi: f64, value: f64) -> f64 {
    if value <= lo {
        return 0.0;
    }
    if value >= hi {
        return 1.0;
    }
    smooth_unit((value - lo) / (hi - lo))
}

#[inline]
fn split_look_aim_pitch_body(look_pitch: f64) -> f64 {
    let look = look_pitch.clamp(-AIM_PITCH_LIMIT, AIM_PITCH_LIMIT);
    (look * 0.5).clamp(-BODY_AIM_PITCH_LIMIT, BODY_AIM_PITCH_LIMIT)
}

struct Stance {
    scale_x: f64,
    scale_y: f64,
    scale_z: f64,
    piece_y: f64,
    trunk_pitch: f64,
    pelvis_y: f64,
    pelvis_z: f64,
    body_y: f64,
    head_y: f64,
    head_z: f64,
    head_pitch: f64,
}

fn player_stance(amount: f64, slide_amount: f64) -> Stance {
    let crouch = amount.clamp(0.0, 1.0);
    let bend = crouch;
    let slide = slide_amount.clamp(0.0, 1.0);
    let scale_y = 1.0 + (PLAYER_CROUCH_SCALE_Y - 1.0) * crouch;
    let piece_y =
        scale_y + (1.0 - scale_y) * (2.0 / 3.0) * if crouch != 0.0 { bend / crouch } else { 0.0 };
    let crouch_pitch = -0.4 * bend;
    let trunk_pitch = crouch_pitch + (0.62 - crouch_pitch) * slide;
    let collar_to_hip = (PLAYER_HIP_Y - 1.3) * piece_y;
    let crouch_hip_y = 1.3 * scale_y + collar_to_hip * exact_cos(crouch_pitch) + 0.035 * bend;
    let crouch_hip_z = collar_to_hip * exact_sin(crouch_pitch);
    let pelvis_y = crouch_hip_y + (0.18 - crouch_hip_y) * slide;
    let pelvis_z = crouch_hip_z + (-0.03 - crouch_hip_z) * slide;
    let rest_head_y = REST_HEAD_Y * scale_y;
    let head_lever = (REST_HEAD_Y - PLAYER_HIP_Y) * piece_y;
    Stance {
        scale_x: 1.0 + crouch * 0.035,
        scale_y,
        scale_z: 1.0 + crouch * 0.025,
        piece_y,
        trunk_pitch,
        pelvis_y,
        pelvis_z,
        body_y: pelvis_y - 0.035 * bend * (1.0 - slide),
        head_y: rest_head_y
            + (pelvis_y + head_lever * exact_cos(trunk_pitch) - rest_head_y) * slide,
        head_z: (pelvis_z + head_lever * exact_sin(trunk_pitch)) * slide * 0.9,
        head_pitch: 0.12 * slide,
    }
}

pub fn get_player_hit_volumes(pose: &PlayerHitPose) -> PlayerHitVolumes {
    let yaw = if pose.yaw.is_finite() { pose.yaw } else { 0.0 };
    let vx = if pose.velocity_x.is_finite() {
        pose.velocity_x
    } else {
        0.0
    };
    let vy = if pose.velocity_y.is_finite() {
        pose.velocity_y
    } else {
        0.0
    };
    let vz = if pose.velocity_z.is_finite() {
        pose.velocity_z
    } else {
        0.0
    };
    let sin_yaw = exact_sin(yaw);
    let cos_yaw = exact_cos(yaw);
    let local_x = vx * cos_yaw - vz * sin_yaw;
    let local_z = -vx * sin_yaw - vz * cos_yaw;
    let speed = exact_sqrt(local_x * local_x + local_z * local_z);
    let locomotion_amount = smooth01(LOCOMOTION_ACTIVE_START, WALK_SPEED, speed);
    let inv_speed = if speed > 1e-6 { 1.0 / speed } else { 0.0 };
    let local_right = local_x * inv_speed;
    let local_forward = local_z * inv_speed;
    let sprint_speed = smooth01(LOCOMOTION_SPRINT_START, LOCOMOTION_SPRINT_END, speed);
    let sprint_coverage = if local_forward <= 0.0 {
        0.0
    } else {
        smooth01(SPRINT_MIN_FORWARD, SPRINT_FULL_FORWARD, local_forward)
    };
    let sprint = if pose.crouch || pose.slide {
        0.0
    } else {
        sprint_speed * sprint_coverage
    };
    let walk = locomotion_amount * (1.0 - sprint);
    let airborne = match pose.on_ground {
        Some(og) => !og,
        None => vy.abs() > 1.8,
    };

    let jump_crouch_release_power = exact_log(0.5) / exact_log(0.75);
    let crouch_amount = if airborne {
        let vertical_fraction = (vy.abs() / MOVE_JUMP_VELOCITY).clamp(0.0, 1.0);
        exact_pow(
            vertical_fraction * vertical_fraction,
            jump_crouch_release_power,
        ) * 0.5
    } else {
        let base: f64 = if pose.crouch || pose.slide { 1.0 } else { 0.0 };
        let landing = if pose.landing_amount.is_finite() {
            pose.landing_amount.clamp(0.0, 1.0)
        } else {
            0.0
        };
        base.max(landing)
    };

    let mut root_pitch = 0.0;
    let mut root_roll = 0.0;
    let mut upper_pitch = 0.0;
    let mut upper_roll = 0.0;
    let mut rig_offset = v(0.0, 0.0, 0.0);
    if airborne {
        root_pitch = -local_forward * 0.035 * locomotion_amount;
        root_roll = -local_right * 0.035 * locomotion_amount;
        let rise = smooth_unit((vy / MOVE_JUMP_VELOCITY).clamp(0.0, 1.0));
        let fall = smooth_unit((-vy / MOVE_JUMP_VELOCITY).clamp(0.0, 1.0));
        let apex = (1.0 - rise - fall).max(0.0);
        rig_offset.y = (0.02 + apex * 0.02) * (1.0 - crouch_amount * 2.0);
    } else if pose.crouch && !pose.slide {
        root_pitch = -local_forward.max(0.0) * 0.025 * locomotion_amount;
        root_roll = -local_right * 0.035 * locomotion_amount;
    } else if !pose.slide {
        root_pitch = -local_forward * 0.105 * sprint;
        root_roll = -local_right * 0.065 * sprint;
        upper_pitch = -local_forward * 0.025 * walk;
        upper_roll = -local_right * 0.035 * walk;
        rig_offset.z = -local_forward.max(0.0) * 0.008 * sprint;
    }

    let gait_hip = lerp(0.42, 0.64, sprint);
    let leg_len = (PLAYER_HIP_Y - 0.11).max(0.0);
    let gait_reach = if locomotion_amount <= 0.0 {
        0.0
    } else {
        0.17 + exact_sin(gait_hip) * leg_len
    };

    let slide: f64 = if airborne {
        0.0
    } else if pose.slide {
        1.0
    } else {
        0.0
    };
    let amount = slide.max(crouch_amount);
    let stance = player_stance(amount, slide);
    let pitch = if pose.pitch.is_finite() {
        pose.pitch
    } else {
        0.0
    };
    let body_pitch = split_look_aim_pitch_body(pitch) + upper_pitch;

    let upper_vector = |p: Vec3| -> Vec3 {
        let unscaled = v(
            p.x / stance.scale_x,
            p.y / stance.scale_y,
            p.z / stance.scale_z,
        );
        let rotated = rotate_x(rotate_z(unscaled, upper_roll), body_pitch);
        v(
            rotated.x * stance.scale_x,
            rotated.y * stance.scale_y,
            rotated.z * stance.scale_z,
        )
    };
    let spine = SPINE_PIVOT_Y * stance.scale_y;
    let upper_point =
        |p: Vec3| -> Vec3 { add(upper_vector(v(p.x, p.y - spine, p.z)), v(0.0, spine, 0.0)) };
    let torso_point = |x: f64, y: f64, z: f64| -> Vec3 {
        upper_point(add(
            rotate_x(
                v(
                    x * stance.scale_x,
                    (y - PLAYER_HIP_Y) * stance.piece_y,
                    z * stance.scale_z,
                ),
                stance.trunk_pitch,
            ),
            v(0.0, stance.body_y, stance.pelvis_z),
        ))
    };

    let head_vector = |p: Vec3| -> Vec3 { upper_vector(rotate_x(p, stance.head_pitch)) };
    let mut head = HitVolume {
        center: add(
            upper_point(v(0.0, stance.head_y, stance.head_z)),
            head_vector(v(
                0.0,
                0.005 * PLAYER_HEAD_SCALE * stance.scale_y,
                -0.015 * PLAYER_HEAD_SCALE,
            )),
        ),
        x_axis: head_vector(v(0.265 * PLAYER_HEAD_SCALE, 0.0, 0.0)),
        y_axis: head_vector(v(0.0, 0.28 * PLAYER_HEAD_SCALE * stance.scale_y, 0.0)),
        z_axis: head_vector(v(0.0, 0.0, 0.26 * PLAYER_HEAD_SCALE)),
    };

    let mut points = Vec::with_capacity(64);
    let ring_dirs: [(f64, f64); 8] = [
        (-1.0, 0.0),
        (1.0, 0.0),
        (0.0, -1.0),
        (0.0, 1.0),
        (-0.72, -0.72),
        (0.72, -0.72),
        (-0.72, 0.72),
        (0.72, 0.72),
    ];
    for &(rx_dir, rz_dir) in &ring_dirs {
        points.push(torso_point(
            rx_dir * BODY_FIT_HALF_WIDTH,
            BODY_FIT_MIN_Y + PLAYER_UPPER_BODY_OFFSET_Y,
            rz_dir * BODY_FIT_HALF_DEPTH,
        ));
    }
    for &(rx_dir, rz_dir) in &ring_dirs {
        points.push(torso_point(
            rx_dir * BODY_FIT_HALF_WIDTH * 0.92,
            BODY_FIT_MAX_Y + PLAYER_UPPER_BODY_OFFSET_Y,
            rz_dir * BODY_FIT_HALF_DEPTH * 0.88,
        ));
    }
    let shoulder_y = 1.26 + PLAYER_UPPER_BODY_OFFSET_Y + PLAYER_ARM_OFFSET_Y;
    points.push(torso_point(-SHOULDER_HALF_WIDTH, shoulder_y, 0.0));
    points.push(torso_point(SHOULDER_HALF_WIDTH, shoulder_y, 0.0));
    points.push(torso_point(
        0.0,
        (PLAYER_NECK_BOTTOM_Y + PLAYER_NECK_TOP_Y) * 0.5 + PLAYER_UPPER_BODY_OFFSET_Y,
        0.0,
    ));
    for &(rx_dir, rz_dir) in &ring_dirs {
        points.push(v(
            rx_dir * HIP_HALF_WIDTH * stance.scale_x,
            stance.pelvis_y,
            stance.pelvis_z + rz_dir * HIP_HALF_DEPTH * stance.scale_z,
        ));
    }

    for side in [-1.0_f64, 1.0_f64] {
        let lead = (side - pose.slide_lead).abs() < 0.5;
        let ankle_y = 0.11;
        let leg_length = PLAYER_HIP_Y - ankle_y;
        let foot_z = lerp(
            side * CROUCH_HALF_STRIDE * amount,
            stance.pelvis_z
                - if lead {
                    leg_length * stance.piece_y - 0.015
                } else {
                    0.065
                },
            slide,
        );
        let x = side
            * (LEG_HIP_X * stance.scale_x
                + lerp(0.025, if lead { 0.015 } else { 0.065 }, slide) * amount);
        let thigh = (PLAYER_HIP_Y - 0.35) * stance.piece_y;
        let shin = (0.35 - ankle_y) * stance.piece_y;
        let down = stance.pelvis_y - ankle_y;
        let back = stance.pelvis_z - foot_z;
        let distance = exact_sqrt(down * down + back * back).clamp(0.00001, thigh + shin);
        let cos_arg = ((thigh * thigh + distance * distance - shin * shin)
            / (2.0 * thigh * distance))
            .clamp(-1.0, 1.0);
        let hip_pitch = exact_atan2(back, down) + exact_acos(cos_arg);
        let knee_y = stance.pelvis_y - thigh * exact_cos(hip_pitch);
        let knee_z = stance.pelvis_z - thigh * exact_sin(hip_pitch);
        points.push(v(x - 0.09 * LEG_THICKNESS, knee_y, knee_z));
        points.push(v(x + 0.09 * LEG_THICKNESS, knee_y, knee_z));
        points.push(v(x, knee_y + 0.08, knee_z));
        points.push(v(x, knee_y, knee_z - 0.095 * LEG_THICKNESS));
        points.push(v(x, knee_y, knee_z + 0.085 * LEG_THICKNESS));
        points.push(v(x - 0.085 * LEG_THICKNESS, 0.035, foot_z));
        points.push(v(x + 0.085 * LEG_THICKNESS, 0.035, foot_z));
        points.push(v(x, 0.055, foot_z - 0.17 * LEG_THICKNESS));
        points.push(v(x, 0.15, foot_z + 0.12 * LEG_THICKNESS));
    }

    if amount < 0.05 && gait_reach > 0.0 {
        let along_x = local_right * gait_reach;
        let along_z = local_forward * gait_reach;
        let across_x = -local_forward * 0.1;
        let across_z = local_right * 0.1;
        for side in [-1.0_f64, 1.0_f64] {
            points.push(v(
                side * along_x + across_x,
                0.055,
                side * -along_z + across_z,
            ));
            points.push(v(
                side * along_x - across_x,
                0.055,
                side * -along_z - across_z,
            ));
        }
    }

    let grip = torso_point(0.0, 1.07 + PLAYER_UPPER_BODY_OFFSET_Y, 0.0);
    let hand_growth = 0.085 * (PLAYER_HAND_THICKNESS_SCALE - 1.0) * 0.5;
    points.push(add(grip, upper_vector(v(-0.19 - hand_growth, 0.0, -0.29))));
    points.push(add(grip, upper_vector(v(0.24 + hand_growth, 0.0, -0.25))));
    if slide > 0.0 {
        points.push(v(
            lerp(-SHOULDER_HALF_WIDTH, -0.47, slide),
            lerp(grip.y, 0.07, slide),
            lerp(grip.z, 0.44, slide),
        ));
    }

    let top = torso_point(0.0, 1.3 + PLAYER_UPPER_BODY_OFFSET_Y, 0.0);
    let axis_pitch = exact_atan2(top.z + 0.43 * slide, top.y - 0.055);
    let mut body = fit_cylinder(&points, axis_pitch);

    let scale = (if pose.scale.is_finite() {
        pose.scale
    } else {
        1.0
    })
    .max(0.1)
        * PLAYER_FIGURE_SCALE;
    let scale_y = (if pose.scale_y.is_finite() {
        pose.scale_y
    } else {
        1.0
    })
    .max(0.1);
    let root_vector = |p: Vec3| -> Vec3 {
        let r = rotate_y(rotate_x(rotate_z(p, root_roll), root_pitch), yaw);
        v(r.x * scale, r.y * scale * scale_y, r.z * scale)
    };
    let eye_h = if pose.crouch {
        MOVE_CROUCH_EYE
    } else {
        MOVE_STAND_EYE
    };
    let feet = v(pose.x, pose.y - eye_h, pose.z);
    for vol in [&mut head, &mut body] {
        vol.center = add(feet, root_vector(add(vol.center, rig_offset)));
        vol.x_axis = root_vector(vol.x_axis);
        vol.y_axis = root_vector(vol.y_axis);
        vol.z_axis = root_vector(vol.z_axis);
    }

    let crouch_t =
        ((1.0 - stance.scale_y) / (1.0 - PLAYER_CROUCH_SCALE_Y).max(1e-6)).clamp(0.0, 1.0);
    if crouch_t > 0.0 {
        let top_y = head.center.y + head.y_axis.y.abs();
        let limit = feet.y + PLAYER_CROUCH_HEAD_TOP_Y;
        if top_y > limit {
            let allowed_top = top_y + (limit - top_y) * crouch_t;
            let abs_y = head.y_axis.y.abs();
            if abs_y > 1e-8 {
                let s = (abs_y - (top_y - allowed_top)).max(1e-4) / abs_y;
                head.y_axis = v(head.y_axis.x * s, head.y_axis.y * s, head.y_axis.z * s);
            }
        }
    }

    PlayerHitVolumes { head, body }
}

fn fit_cylinder(points: &[Vec3], pitch: f64) -> HitVolume {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut min_z = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut max_z = f64::NEG_INFINITY;

    let mut local = Vec::with_capacity(points.len());
    for &p in points {
        let lp = rotate_x(p, -pitch);
        min_x = min_x.min(lp.x);
        max_x = max_x.max(lp.x);
        min_y = min_y.min(lp.y);
        max_y = max_y.max(lp.y);
        min_z = min_z.min(lp.z);
        max_z = max_z.max(lp.z);
        local.push(lp);
    }

    let mut center = v(
        (min_x + max_x) * 0.5,
        (min_y + max_y) * 0.5,
        (min_z + max_z) * 0.5,
    );
    let rx = (max_x - min_x) * 0.5 + 0.008;
    let rz = (max_z - min_z) * 0.5 + 0.008;
    let mut radial = 1.0_f64;
    let inv_rx = 1.0 / rx;
    let inv_rz = 1.0 / rz;
    for lp in &local {
        let nx = (lp.x - center.x) * inv_rx;
        let nz = (lp.z - center.z) * inv_rz;
        radial = radial.max(nx * nx + nz * nz);
    }
    let pad = exact_sqrt(radial);
    let half_height = (max_y - min_y) * 0.5 + 0.008;
    center.y -= half_height * BODY_TOP_REDUCTION;
    HitVolume {
        center: rotate_x(center, pitch),
        x_axis: v(rx * pad, 0.0, 0.0),
        y_axis: rotate_x(v(0.0, half_height * (1.0 - BODY_TOP_REDUCTION), 0.0), pitch),
        z_axis: rotate_x(v(0.0, 0.0, rz * pad), pitch),
    }
}

fn local_ray(origin: Vec3, dir: Vec3, volume: &HitVolume) -> Option<(Vec3, Vec3)> {
    let ix = cross(volume.y_axis, volume.z_axis);
    let iy = cross(volume.z_axis, volume.x_axis);
    let iz = cross(volume.x_axis, volume.y_axis);
    let det = dot(volume.x_axis, ix);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv_det = 1.0 / det;
    let transform = |p: Vec3| {
        v(
            dot(p, ix) * inv_det,
            dot(p, iy) * inv_det,
            dot(p, iz) * inv_det,
        )
    };
    Some((transform(sub(origin, volume.center)), transform(dir)))
}

pub fn ray_sphere(
    origin: Vec3,
    dir: Vec3,
    center: Vec3,
    radius: f64,
    max_range: f64,
) -> Option<f64> {
    let o = sub(origin, center);
    let a = dot(dir, dir);
    let b = dot(o, dir);
    let c = dot(o, o) - radius * radius;
    if a < 1e-16 {
        return None;
    }
    if c <= 0.0 {
        return Some(0.0);
    }
    let disc = b * b - a * c;
    if disc < 0.0 {
        return None;
    }
    let t = (-b - exact_sqrt(disc)) / a;
    if t >= 0.0 && t <= max_range {
        Some(t)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
pub fn ray_vertical_capsule(
    origin: Vec3,
    dir: Vec3,
    cx: f64,
    cz: f64,
    y_min: f64,
    y_max: f64,
    radius: f64,
    max_range: f64,
) -> Option<f64> {
    let ox = origin.x - cx;
    let oz = origin.z - cz;
    let a = dir.x * dir.x + dir.z * dir.z;
    let c = ox * ox + oz * oz - radius * radius;
    if c <= 0.0 && origin.y >= y_min && origin.y <= y_max {
        return Some(0.0);
    }
    let mut best: Option<f64> = None;
    let mut consider = |t: f64| {
        if t >= 0.0 && t <= max_range && best.is_none_or(|b| t < b) {
            best = Some(t);
        }
    };
    if a > 1e-16 {
        let b = ox * dir.x + oz * dir.z;
        let disc = b * b - a * c;
        if disc >= 0.0 {
            let root = exact_sqrt(disc);
            let inv_a = 1.0 / a;
            for t in [(-b - root) * inv_a, (-b + root) * inv_a] {
                let y = origin.y + dir.y * t;
                if y >= y_min && y <= y_max {
                    consider(t);
                }
            }
        }
    }
    if dir.y.abs() > 1e-16 {
        for y in [y_min, y_max] {
            let t = (y - origin.y) / dir.y;
            let hx = ox + dir.x * t;
            let hz = oz + dir.z * t;
            if hx * hx + hz * hz <= radius * radius {
                consider(t);
            }
        }
    }
    best
}

pub fn hit_player_volumes(
    origin: Vec3,
    dir: Vec3,
    max_range: f64,
    volumes: &PlayerHitVolumes,
) -> Option<VolumeHit> {
    let head = local_ray(origin, dir, &volumes.head)
        .and_then(|(lo, ld)| ray_sphere(lo, ld, v(0.0, 0.0, 0.0), 1.0, max_range));
    let body = local_ray(origin, dir, &volumes.body)
        .and_then(|(lo, ld)| ray_vertical_capsule(lo, ld, 0.0, 0.0, -1.0, 1.0, 1.0, max_range));
    if let Some(h) = head {
        let dist = match body {
            Some(b) if b < h => b,
            _ => h,
        };
        return Some(VolumeHit {
            zone: HitZone::Head,
            distance: dist,
        });
    }
    body.map(|distance| VolumeHit {
        zone: HitZone::Body,
        distance,
    })
}

pub fn hitscan_poses(
    origin: Vec3,
    direction: Vec3,
    max_range: f64,
    targets: &[PlayerHitPose],
) -> Option<HitscanResult> {
    let dir = normalize_vec3(direction);
    let mut best: Option<HitscanResult> = None;
    for (idx, pose) in targets.iter().enumerate() {
        let vols = get_player_hit_volumes(pose);
        let Some(hit) = hit_player_volumes(origin, dir, max_range, &vols) else {
            continue;
        };
        if best.is_some_and(|b| hit.distance >= b.distance) {
            continue;
        }
        best = Some(HitscanResult {
            target_index: idx,
            zone: hit.zone,
            distance: hit.distance,
            point: Vec3::new(
                origin.x + dir.x * hit.distance,
                origin.y + dir.y * hit.distance,
                origin.z + dir.z * hit.distance,
            ),
        });
    }
    best
}
