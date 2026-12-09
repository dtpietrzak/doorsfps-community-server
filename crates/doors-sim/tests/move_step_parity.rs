use doors_sim::{DT, MoveInput, MoveState, MoveStepOptions, blink_along_yaw_default, step_move};
use doors_world::{DoorsMap, MapCollision, WindowBody};
use std::fs;

#[test]
fn move_step_120_tick_trajectory_matches_ts_golden() {
    let path = doors_test_assets::map("arena/Courtyard");
    let raw = fs::read_to_string(&path).expect("read Courtyard.doors.json");
    let map = DoorsMap::from_json_str(&raw).expect("parse Courtyard");
    let mc = MapCollision::new(map, WindowBody::Human);

    let mut s = MoveState {
        x: -15.0,
        z: -15.0,
        ..MoveState::default()
    };

    type TickCheck = (usize, f64, f64, f64, f64, bool, bool, f64, u32, bool, bool);
    let checks: &[TickCheck] = &[
        (
            24,
            -12.877009368435674,
            1.5084066999260404,
            -18.55655103296891,
            0.0,
            true,
            false,
            0.8541666666666661,
            0,
            false,
            false,
        ),
        (
            25,
            -12.829113050557124,
            0.8385134039250213,
            -18.69869864193113,
            0.0,
            true,
            true,
            0.554166666666666,
            11,
            false,
            true,
        ),
        (
            48,
            -11.727497739350477,
            0.8385134039250213,
            -19.43000000057504,
            0.0,
            true,
            true,
            0.554166666666666,
            0,
            false,
            false,
        ),
        (
            55,
            -12.13916731350937,
            1.6403511443704848,
            -19.43,
            7.916666666666667,
            false,
            false,
            0.47416666666666585,
            0,
            true,
            false,
        ),
        (
            70,
            -13.902086547265833,
            2.952851144370484,
            -19.43,
            2.9166666666666696,
            false,
            false,
            0.4099999999999989,
            0,
            false,
            false,
        ),
        (
            85,
            -15.017238711420507,
            3.0153511443704852,
            -19.430000007351953,
            -2.08333333333333,
            false,
            false,
            0.3574999999999987,
            0,
            false,
            false,
        ),
        (
            119,
            -13.885654383689076,
            1.5084066999260404,
            -19.43,
            0.0,
            true,
            false,
            0.41916666666666536,
            0,
            false,
            false,
        ),
    ];

    let opts = MoveStepOptions {
        dt: DT,
        ..MoveStepOptions::default()
    };

    for t in 0..120usize {
        let inp = MoveInput {
            forward: t < 95,
            backward: false,
            left: (50..80).contains(&t),
            right: (80..110).contains(&t),
            sprint: t < 30 || (60..80).contains(&t),
            crouch: t == 25 || (45..48).contains(&t),
            jump: t == 55,
            melee_lunge: t == 85,
            yaw: -0.7 + (t as f64) * 0.015,
        };
        let r = step_move(s, Some(inp), &mc, opts);
        s = r.state;

        if let Some(&(_, ex, ey, ez, evy, eog, ecr, est, eheld, ejmp, esld)) =
            checks.iter().find(|c| c.0 == t)
        {
            assert!((s.x - ex).abs() < 1e-12, "t={t} x: {} vs {ex}", s.x);
            assert!((s.y - ey).abs() < 1e-12, "t={t} y: {} vs {ey}", s.y);
            assert!((s.z - ez).abs() < 1e-12, "t={t} z: {} vs {ez}", s.z);
            assert!(
                (s.velocity_y - evy).abs() < 1e-12,
                "t={t} vy: {} vs {evy}",
                s.velocity_y
            );
            assert_eq!(s.on_ground, eog, "t={t} on_ground");
            assert_eq!(s.crouch, ecr, "t={t} crouch");
            assert!(
                (s.sprint_stamina - est).abs() < 1e-12,
                "t={t} stamina: {} vs {est}",
                s.sprint_stamina
            );
            assert_eq!(s.crouch_held_ticks, eheld, "t={t} crouch_held_ticks");
            assert_eq!(r.jumped, ejmp, "t={t} jumped");
            assert_eq!(r.slide_started, esld, "t={t} slide_started");
        }
    }

    let b = blink_along_yaw_default(&mc, s.x, s.z, 0.5, 8.0);
    assert!((b.x - (-13.885654383689076)).abs() < 1e-12);
    assert!((b.z - (-19.43)).abs() < 1e-12);
}
