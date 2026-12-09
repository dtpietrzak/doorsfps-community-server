use doors_math::SimRng;
use doors_sim::{
    HitZone, LagCompClampDir, LagCompWindowInput, MOVE_CROUCH_EYE, MOVE_STAND_EYE, PlayerHitPose,
    PoseHistory, PoseSample, SHOTGUN, build_lag_comp_ticks, direction_from_yaw_pitch,
    hitscan_poses, pellet_directions, resolve_lag_comp_window, shot_base_damage,
};
use doors_world::Vec3;

#[test]
fn hitscan_pellets_falloff_and_lag_comp_match_ts_golden() {
    let poses = [
        PlayerHitPose {
            x: 0.0,
            y: MOVE_STAND_EYE,
            z: -10.0,
            yaw: 0.3,
            pitch: -0.2,
            crouch: false,
            slide: false,
            on_ground: Some(true),
            ..PlayerHitPose::default()
        },
        PlayerHitPose {
            x: 2.0,
            y: MOVE_CROUCH_EYE,
            z: -10.0,
            yaw: -0.5,
            pitch: 0.1,
            crouch: true,
            slide: false,
            on_ground: Some(true),
            ..PlayerHitPose::default()
        },
        PlayerHitPose {
            x: -2.0,
            y: MOVE_CROUCH_EYE,
            z: -10.0,
            yaw: 0.0,
            pitch: 0.0,
            crouch: true,
            slide: true,
            on_ground: Some(true),
            ..PlayerHitPose::default()
        },
    ];

    let head = hitscan_poses(
        Vec3::new(0.0, 1.55, 0.0),
        Vec3::new(0.0, 0.0, -1.0),
        100.0,
        &poses,
    )
    .expect("head hit");
    assert_eq!(head.target_index, 0);
    assert_eq!(head.zone, HitZone::Head);
    assert!((head.distance - 9.70036044546075).abs() < 1e-12);

    let body = hitscan_poses(
        Vec3::new(0.0, 0.9, 0.0),
        Vec3::new(0.0, 0.0, -1.0),
        100.0,
        &poses,
    )
    .expect("body hit");
    assert_eq!(body.target_index, 0);
    assert_eq!(body.zone, HitZone::Body);
    assert!((body.distance - 9.65907718830076).abs() < 1e-12);

    let crouch = hitscan_poses(
        Vec3::new(2.0, 0.75, 0.0),
        Vec3::new(0.0, 0.0, -1.0),
        100.0,
        &poses,
    )
    .expect("crouch hit");
    assert_eq!(crouch.target_index, 1);
    assert_eq!(crouch.zone, HitZone::Head);
    assert!((crouch.distance - 9.438722107911845).abs() < 1e-12);

    let mut rng = SimRng::new(0xdead_beef);
    let pellets = pellet_directions(
        direction_from_yaw_pitch(0.4, -0.1),
        &SHOTGUN,
        false,
        1.0,
        &mut rng,
    );
    assert_eq!(pellets.len(), 7);
    assert_eq!(rng.get_state(), 1_668_960_723);
    assert!((pellets[0].x - (-0.3874728726327713)).abs() < 1e-12);
    assert!((pellets[6].z - (-0.8768301049782151)).abs() < 1e-12);

    assert!((shot_base_damage(&SHOTGUN, true, 25.0) - 15.321428571428571).abs() < 1e-12);
    assert!((shot_base_damage(&SHOTGUN, false, 60.0) - 5.0).abs() < 1e-12);

    let lc1 = resolve_lag_comp_window(&LagCompWindowInput {
        sim_tick: 600,
        client_tick: Some(593),
        last_snap_tick: 600,
        last_applied_snapshot_tick: Some(597),
        ping_ready: true,
        ping_ewma_ms: 40.0,
        ping_jitter_ms: 5.0,
        ..LagCompWindowInput::default()
    });
    assert_eq!(lc1.tick, 593);
    assert_eq!(lc1.lo, 587);
    assert_eq!(lc1.hi, 594);
    assert_eq!(lc1.expect_tick, 592);
    assert!(!lc1.clamped);
    assert_eq!(lc1.clamp_dir, LagCompClampDir::None);

    let lc2 = resolve_lag_comp_window(&LagCompWindowInput {
        sim_tick: 600,
        client_tick: Some(500),
        last_snap_tick: 600,
        last_applied_snapshot_tick: Some(597),
        ping_ready: true,
        ping_ewma_ms: 40.0,
        ping_jitter_ms: 5.0,
        ..LagCompWindowInput::default()
    });
    assert_eq!(lc2.tick, 587);
    assert!(lc2.clamped);
    assert_eq!(lc2.clamp_dir, LagCompClampDir::Forward);

    let (ticks, len) = build_lag_comp_ticks(600, lc1.tick);
    assert_eq!(&ticks[..len], &[594, 593, 592]);

    // 211-slot pose history ring test
    let mut hist = PoseHistory::new();
    for t in 1..=250u32 {
        hist.push(PoseSample {
            tick: t,
            x: f64::from(t),
            alive: true,
            ..PoseSample::default()
        });
    }
    assert_eq!(hist.sample_at(250).unwrap().x, 250.0);
    assert_eq!(hist.sample_at(40).unwrap().x, 40.0);
    // Clamps to oldest stored sample when queried before ring start (matches PoseHistoryRing.poseAt).
    assert_eq!(hist.sample_at(39).unwrap().x, 40.0);
    // Clamps to newest stored sample when queried after ring end.
    assert_eq!(hist.sample_at(300).unwrap().x, 250.0);
}
