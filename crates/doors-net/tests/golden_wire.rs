use doors_net::{
    AimPacket, ByteReader, ByteWriter, InputDgPacket, InputFrame, NetOpcode, SNAP_KEY_FORWARD,
    SNAP_KEY_JUMP, SNAP_KEY_SPRINT, StreamFrameReader, decode_aim, decode_input, decode_input_dg,
    encode_aim, encode_input_dg, encode_input_single, encode_length_prefixed, read_header,
    read_map, write_map,
};
use doors_world::DoorsMap;
use std::fs;

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[test]
fn input_and_shoot_match_ts_bytes_exactly() {
    let mut w = ByteWriter::with_capacity(64);
    encode_input_single(
        &mut w,
        InputFrame {
            sequence: 42,
            keys: SNAP_KEY_FORWARD | SNAP_KEY_SPRINT | SNAP_KEY_JUMP,
            yaw: 1.234,
            pitch: -0.567,
        },
    );
    assert_eq!(hex(w.as_slice()), "070100002a00000031d204c9fd");

    let mut r = ByteReader::new(w.as_slice());
    let (op, flags) = read_header(&mut r).expect("header");
    assert_eq!(op, NetOpcode::Input);
    let frames = decode_input(&mut r, flags).expect("decode input");
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].sequence, 42);
    assert_eq!(frames[0].yaw, 1.234);
    assert_eq!(frames[0].pitch, -0.567);

    w.clear();
    encode_aim(
        &mut w,
        NetOpcode::Shoot,
        &AimPacket {
            yaw: 1.5,
            pitch: -0.25,
            origin: Some([1.0, 1.5, -2.0]),
            sequence: Some(99),
            client_tick: Some(1200),
            last_applied_snapshot_tick: Some(1197),
        },
    );
    assert_eq!(
        hex(w.as_slice()),
        "07020f000000c03f000080be0000803f0000c03f000000c063000000b0040000ad040000"
    );

    let mut r = ByteReader::new(w.as_slice());
    let (op, flags) = read_header(&mut r).expect("shoot header");
    assert_eq!(op, NetOpcode::Shoot);
    let decoded = decode_aim(&mut r, flags).expect("decode shoot");
    assert_eq!(decoded.sequence, Some(99));
    assert_eq!(decoded.client_tick, Some(1200));
    assert_eq!(decoded.last_applied_snapshot_tick, Some(1197));
}

#[test]
fn courtyard_map_bin_matches_ts_byte_for_byte() {
    let path = doors_test_assets::map("arena/Courtyard");
    let raw = fs::read_to_string(&path).expect("read Courtyard.doors.json");
    let map = DoorsMap::from_json_str(&raw).expect("parse Courtyard");

    let mut w = ByteWriter::with_capacity(4096);
    write_map(&mut w, &map);
    assert_eq!(w.len(), 1977, "Courtyard mapBin byte length");
    assert_eq!(
        fnv1a_64(w.as_slice()),
        0x87e0_3bd1_eeb1_c3a9,
        "Courtyard mapBin FNV-1a 64-bit hash mismatch vs TS"
    );

    let mut r = ByteReader::new(w.as_slice());
    let roundtrip = read_map(&mut r);
    assert!(r.is_ok());
    assert_eq!(r.remaining(), 0);
    assert_eq!(roundtrip.name, map.name);
    assert_eq!(roundtrip.walls.len(), map.walls.len());
    assert_eq!(roundtrip.wall_corners.len(), map.wall_corners.len());
}

#[test]
fn input_dg_and_stream_framing_roundtrip() {
    let mut w = ByteWriter::with_capacity(32);
    let pkt = InputDgPacket {
        frame: InputFrame {
            sequence: 777,
            keys: SNAP_KEY_FORWARD,
            yaw: -0.42,
            pitch: 0.15,
        },
        edge_counters: InputDgPacket::pack_edge_counters(11, 5),
    };
    encode_input_dg(&mut w, pkt);
    let framed = encode_length_prefixed(w.as_slice());

    let mut reader = StreamFrameReader::new(64 * 1024);
    assert!(reader.push(&framed[..3]).is_empty());
    let frames = reader.push(&framed[3..]);
    assert_eq!(frames.len(), 1);
    assert!(!reader.errored());

    let mut br = ByteReader::new(&frames[0]);
    let (op, _) = read_header(&mut br).expect("header");
    assert_eq!(op, NetOpcode::InputDg);
    let decoded = decode_input_dg(&mut br).expect("decode InputDg");
    assert_eq!(decoded.frame.sequence, 777);
    assert_eq!(decoded.jump_counter(), 11);
    assert_eq!(decoded.lunge_counter(), 5);
}

/// E1: the InputDg edge-counter receiver rule (TS: `inputDgEdgeFired`).
#[test]
fn input_dg_edge_counter_rule() {
    use doors_net::InputDgPacket;
    // Same counter: no edge. Any advance: one edge, wrap included.
    assert!(!InputDgPacket::edge_fired(3, 3));
    assert!(InputDgPacket::edge_fired(3, 4));
    assert!(InputDgPacket::edge_fired(15, 0));
    // A gap of more than 7 lost datagrams is still one edge.
    assert!(InputDgPacket::edge_fired(2, 12));
    assert!(InputDgPacket::edge_fired(0, 15));
    // Only the low nibble counts (the packed byte's other half is the
    // other counter).
    assert!(!InputDgPacket::edge_fired(0x13, 0x23));
    let packed = InputDgPacket::pack_edge_counters(0x1b, 0x2c);
    assert_eq!(packed, 0xcb);
    let pkt = InputDgPacket {
        frame: doors_net::InputFrame { sequence: 0, keys: 0, yaw: 0.0, pitch: 0.0 },
        edge_counters: packed,
    };
    assert_eq!((pkt.jump_counter(), pkt.lunge_counter()), (0x0b, 0x0c));
}
