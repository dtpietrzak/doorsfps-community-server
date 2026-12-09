//! Player-player body cylinder clip matching `server-community/shared/sim/playerClip.ts`.

use crate::constants::{
    MOVE_CROUCH_COLLISION_H, MOVE_CROUCH_EYE, MOVE_STAND_EYE, move_collision_height,
    move_eye_height,
};
use crate::move_step::MoveCollision;
use doors_math::{distance_squared2, fast_sqrt, max};
use doors_world::Vec2;

pub const PLAYER_CLIP_RADIUS: f64 = 0.32;
pub const CLIP_BODY_MIN_Y: f64 = 0.08;
pub const CLIP_BODY_MAX_Y: f64 = 1.34;
pub const CLIP_CROUCH_BODY_MAX_Y: f64 = 0.85;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerClipPose<'a> {
    pub id: &'a str,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub crouch: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerClipResult {
    pub x: f64,
    pub z: f64,
    pub inside: bool,
}

#[inline]
pub fn body_y_range(eye_y: f64, crouch: bool) -> (f64, f64) {
    let feet_y = eye_y - move_eye_height(crouch);
    (
        feet_y + CLIP_BODY_MIN_Y,
        feet_y
            + if crouch {
                CLIP_CROUCH_BODY_MAX_Y
            } else {
                CLIP_BODY_MAX_Y
            },
    )
}

#[inline]
pub fn body_hitboxes_overlap_y(a_y: f64, a_crouch: bool, b: &PlayerClipPose<'_>) -> bool {
    let (a_min, a_max) = body_y_range(a_y, a_crouch);
    let (b_min, b_max) = body_y_range(b.y, b.crouch);
    a_min < b_max && b_min < a_max
}

#[inline]
fn coincident_push_sign(mover_id: &str, other_id: &str) -> f64 {
    if mover_id < other_id {
        1.0
    } else if mover_id > other_id {
        -1.0
    } else {
        1.0
    }
}

pub fn mover_center_inside(mover: &PlayerClipPose<'_>, obstacles: &[PlayerClipPose<'_>]) -> bool {
    let r_sq = PLAYER_CLIP_RADIUS * PLAYER_CLIP_RADIUS;
    for other in obstacles {
        if !other.id.is_empty() && !mover.id.is_empty() && other.id == mover.id {
            continue;
        }
        if !body_hitboxes_overlap_y(mover.y, mover.crouch, other) {
            continue;
        }
        if distance_squared2(mover.x - other.x, mover.z - other.z) < r_sq {
            return true;
        }
    }
    false
}

pub fn clip_mover_against_obstacles(
    mover: &PlayerClipPose<'_>,
    obstacles: &[PlayerClipPose<'_>],
) -> PlayerClipResult {
    let mut x = mover.x;
    let mut z = mover.z;
    let min_sep = 2.0 * PLAYER_CLIP_RADIUS;
    let min_sep_sq = min_sep * min_sep;

    for other in obstacles {
        if !other.id.is_empty() && !mover.id.is_empty() && other.id == mover.id {
            continue;
        }
        if !body_hitboxes_overlap_y(mover.y, mover.crouch, other) {
            continue;
        }
        let dx = x - other.x;
        let dz = z - other.z;
        let dist_sq = distance_squared2(dx, dz);
        if dist_sq >= min_sep_sq {
            continue;
        }
        let dist = fast_sqrt(dist_sq);
        if dist < 1e-8 {
            let dir = coincident_push_sign(mover.id, other.id);
            x = other.x + dir * min_sep;
            z = other.z;
            continue;
        }
        let scale = min_sep / dist;
        x = other.x + dx * scale;
        z = other.z + dz * scale;
    }

    let moved = PlayerClipPose { x, z, ..*mover };
    PlayerClipResult {
        x,
        z,
        inside: mover_center_inside(&moved, obstacles),
    }
}

/// Owned peer body. Teleport blink clips against these, then the map.
#[derive(Debug, Clone, PartialEq)]
pub struct BodyObstacle {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub crouch: bool,
}

/// Map collision that also treats other players as solids.
/// Empty `obstacles` delegates to `base` (`withPlayerObstacles`).
pub struct ObstacleCollision<'a, C: MoveCollision + ?Sized> {
    pub base: &'a C,
    pub mover_id: &'a str,
    pub obstacles: &'a [BodyObstacle],
}

impl<C: MoveCollision + ?Sized> MoveCollision for ObstacleCollision<'_, C> {
    fn resolve_position(
        &self,
        x: f64,
        z: f64,
        radius: Option<f64>,
        feet_y: f64,
        head_y: f64,
    ) -> Vec2 {
        let mapped = self.base.resolve_position(x, z, radius, feet_y, head_y);
        if self.obstacles.is_empty() {
            return mapped;
        }
        let crouch = head_y - feet_y <= MOVE_CROUCH_COLLISION_H + 0.05;
        let y = feet_y
            + if crouch {
                MOVE_CROUCH_EYE
            } else {
                MOVE_STAND_EYE
            };
        let mover = PlayerClipPose {
            id: self.mover_id,
            x: mapped.x,
            y,
            z: mapped.z,
            crouch,
        };
        let poses: Vec<PlayerClipPose<'_>> = self
            .obstacles
            .iter()
            .map(|other| PlayerClipPose {
                id: other.id.as_str(),
                x: other.x,
                y: other.y,
                z: other.z,
                crouch: other.crouch,
            })
            .collect();
        let clip = clip_mover_against_obstacles(&mover, &poses);
        if clip.x == mapped.x && clip.z == mapped.z {
            return mapped;
        }
        self.base
            .resolve_position(clip.x, clip.z, radius, feet_y, head_y)
    }

    fn has_headroom(&self, x: f64, z: f64, feet_y: f64, head_y: f64, radius: Option<f64>) -> bool {
        self.base.has_headroom(x, z, feet_y, head_y, radius)
    }

    fn floor_y_at(&self, x: f64, z: f64, feet_y: f64) -> Option<f64> {
        self.base.floor_y_at(x, z, feet_y)
    }

    fn ceiling_y_at(&self, x: f64, z: f64, feet_y: f64) -> Option<f64> {
        self.base.ceiling_y_at(x, z, feet_y)
    }

    fn below_ground(&self) -> bool {
        self.base.below_ground()
    }
}

pub fn apply_player_clip<C: MoveCollision + ?Sized>(
    collision: &C,
    mover: &PlayerClipPose<'_>,
    obstacles: &[PlayerClipPose<'_>],
) -> PlayerClipResult {
    if obstacles.is_empty() {
        return PlayerClipResult {
            x: mover.x,
            z: mover.z,
            inside: false,
        };
    }
    let clip = clip_mover_against_obstacles(mover, obstacles);
    let ground_eye = move_eye_height(mover.crouch);
    let feet_y = max(0.0, mover.y - ground_eye);
    let head_y = feet_y + move_collision_height(mover.crouch);
    let resolved = collision.resolve_position(clip.x, clip.z, None, feet_y, head_y);
    let moved = PlayerClipPose {
        x: resolved.x,
        z: resolved.z,
        ..*mover
    };
    PlayerClipResult {
        x: resolved.x,
        z: resolved.z,
        inside: mover_center_inside(&moved, obstacles),
    }
}
