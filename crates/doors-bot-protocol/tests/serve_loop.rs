//! `serve`: the brain side of a command brain answers every request kind,
//! stops on shutdown, and survives an undecodable frame.

use doors_bot_protocol::*;
use doors_world::MapCollision;
use std::sync::Arc;

#[derive(Default)]
struct Stub {
    maps: Vec<String>,
    bots: usize,
    shut: bool,
}

impl BotBrain for Stub {
    fn engine_version(&self) -> &str {
        "stub-1"
    }
    fn load_map(&mut self, revision: &str, _: Arc<MapCollision>) {
        self.maps.push(revision.to_owned());
    }
    fn synchronize_bots(&mut self, bots: &[BotDefinition]) {
        self.bots = bots.len();
    }
    fn think_batch(&mut self, input: &ThinkBatchInput) -> Option<ThinkBatchOutput> {
        Some(ThinkBatchOutput {
            tick: input.frame.tick,
            apply_tick: input.apply_tick,
            map_revision: input.frame.map_revision.clone(),
            decisions: Vec::new(),
        })
    }
    fn shutdown(&mut self) {
        self.shut = true;
    }
}

fn responses(mut bytes: &[u8]) -> Vec<PipelineResponse> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        out.push(decode_response_payload(&bytes[4..4 + len]).expect("decodable response"));
        bytes = &bytes[4 + len..];
    }
    out
}

fn courtyard() -> doors_world::DoorsMap {
    doors_world::DoorsMap::from_json_str(&doors_test_assets::map_json("arena/Courtyard")).unwrap()
}

#[test]
fn serves_a_session_and_stops_on_shutdown() {
    let mut input = Vec::new();
    input.extend(encode_hello_request(1, "test-host"));
    input.extend(encode_load_map_request(2, "rev:1", &courtyard()));
    input.extend(encode_synchronize_bots_request(3, &[]));
    // An undecodable frame (bad magic) gets a recoverable error, then the loop goes on.
    input.extend([8, 0, 0, 0, b'x', b'x', 0, 0, 9, 0, 0, 0]);
    input.extend(encode_shutdown_request(4));
    // Nothing after shutdown is answered.
    input.extend(encode_hello_request(5, "late"));
    let mut brain = Stub::default();
    let mut out = Vec::new();
    serve(&mut brain, &mut input.as_slice(), &mut out).unwrap();
    let got = responses(&out);
    assert_eq!(got.len(), 5, "{got:?}");
    assert!(matches!(&got[0], PipelineResponse::Hello { request_id: 1, .. }));
    assert!(matches!(got[1], PipelineResponse::Acknowledgement { request_id: 2, accepted: true }));
    assert!(matches!(got[2], PipelineResponse::Acknowledgement { request_id: 3, accepted: true }));
    assert!(matches!(&got[3], PipelineResponse::Error { request_id: 9, recoverable: true, .. }));
    assert!(matches!(got[4], PipelineResponse::Acknowledgement { request_id: 4, accepted: true }));
    assert_eq!(brain.maps, ["rev:1"]);
    assert!(brain.shut);
}

#[test]
fn end_of_input_is_a_clean_exit() {
    let mut out = Vec::new();
    serve(&mut Stub::default(), &mut [].as_slice(), &mut out).unwrap();
    assert!(out.is_empty());
}
