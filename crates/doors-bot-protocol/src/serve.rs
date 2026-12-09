//! Brain side of a command brain: read Protocol v5 request frames, answer
//! through any in-process [`BotBrain`]. This is what lets a Rust brain run as
//! the `command` a host spawns (and what the `check_brain` example drives).

use crate::model::{BOT_THINK_MAX_FRAME_BYTES, BOT_THINK_PROTOCOL_VERSION, BotBrain};
use crate::wire::{
    PipelineRequest, decode_request_payload, encode_acknowledgement_response,
    encode_error_response, encode_hello_response, encode_think_batch_response,
};
use doors_world::{MapCollision, WindowBody};
use std::io::{self, Read, Write};
use std::sync::Arc;

/// Serve requests from `input` to `output` until shutdown or end of input.
/// Each reply is flushed as soon as it is written.
pub fn serve(brain: &mut dyn BotBrain, input: &mut dyn Read, output: &mut dyn Write) -> io::Result<()> {
    loop {
        let mut len = [0_u8; 4];
        match input.read_exact(&mut len) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        }
        let len = u32::from_le_bytes(len) as usize;
        if len > BOT_THINK_MAX_FRAME_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("frame of {len} bytes")));
        }
        let mut payload = vec![0_u8; len];
        input.read_exact(&mut payload)?;
        let (reply, done) = serve_payload(brain, &payload);
        output.write_all(&reply)?;
        output.flush()?;
        if done {
            return Ok(());
        }
    }
}

/// Answer one request payload (the bytes after the 4-byte length prefix).
/// Returns the reply frame (length prefix included) and whether the brain is
/// done (shutdown, or a protocol mismatch). [`serve`] and in-process hosts
/// (a brain compiled to WASM, for example) share it.
pub fn serve_payload(brain: &mut dyn BotBrain, payload: &[u8]) -> (Vec<u8>, bool) {
    let Some(request) = decode_request_payload(payload) else {
        // Unknown kind or a bad body: recoverable, per the spec.
        let id = payload.get(4..8).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        return (encode_error_response(id, "bad-request", "undecodable request", true), false);
    };
    match request {
        PipelineRequest::Hello { request_id, protocol_version, .. } => {
            if protocol_version == BOT_THINK_PROTOCOL_VERSION {
                (encode_hello_response(request_id, brain.engine_version()), false)
            } else {
                let msg = format!("protocol {protocol_version}, brain speaks {BOT_THINK_PROTOCOL_VERSION}");
                (encode_error_response(request_id, "protocol-mismatch", &msg, false), true)
            }
        }
        PipelineRequest::LoadMap { request_id, revision, map } => {
            let body = if map.is_zombots() { WindowBody::Zombie } else { WindowBody::Human };
            brain.load_map(&revision, Arc::new(MapCollision::new(*map, body)));
            (encode_acknowledgement_response(request_id, true), false)
        }
        PipelineRequest::SynchronizeBots { request_id, bots } => {
            brain.synchronize_bots(&bots);
            (encode_acknowledgement_response(request_id, true), false)
        }
        PipelineRequest::ThinkBatch { request_id, input } => match brain.think_batch(&input) {
            Some(out) => (encode_think_batch_response(request_id, &out), false),
            None => (encode_error_response(request_id, "no-map", "think before load map", true), false),
        },
        PipelineRequest::Shutdown { request_id } => {
            brain.shutdown();
            (encode_acknowledgement_response(request_id, true), true)
        }
    }
}

/// [`serve`] over this process's stdin and stdout.
pub fn serve_stdio(brain: &mut dyn BotBrain) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve(brain, &mut stdin.lock(), &mut stdout.lock())
}
