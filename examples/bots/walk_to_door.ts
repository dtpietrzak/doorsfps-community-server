#!/usr/bin/env -S deno run
/**
 * Walk toward the enemy door: a whole fill bot brain in TypeScript.
 *
 * No dependencies. Runs on Deno or Node 24+ (which runs .ts directly):
 *
 *   doors-server --brain "deno run examples/bots/walk_to_door.ts"
 *   doors-server --brain "node examples/bots/walk_to_door.ts"
 *
 * or in config.json: "bots": { "brain": ["node", "examples/bots/walk_to_door.ts"] }
 *
 * The server talks bot protocol 5 on stdin/stdout (docs/bot-protocol.md).
 * This brain decodes the whole think frame (so it keeps working whichever
 * optional fields a mode sends) and steers every pawn it is asked about:
 * hold W, face the enemy door's midpoint, sprint once the doors are open.
 */
import process from "node:process";

const PROTOCOL_VERSION = 5;
const WIRE_VERSION = 1;

const HELLO = 17, LOAD_MAP = 18, SYNCHRONIZE = 19, THINK = 20, SHUTDOWN = 21;
const R_HELLO = 81, R_ACK = 82, R_THINK = 83, R_ERROR = 84;

// Keys byte of an action.
const KEY_FORWARD = 1, KEY_SPRINT = 32;

type Point = { x: number; z: number };

class Reader {
  private at = 0;
  private bytes: Uint8Array;
  private view: DataView;
  constructor(bytes: Uint8Array) {
    this.bytes = bytes;
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  }
  u8() { return this.view.getUint8(this.at++); }
  bool() { return this.u8() !== 0; }
  u16() { const v = this.view.getUint16(this.at, true); this.at += 2; return v; }
  u32() { const v = this.view.getUint32(this.at, true); this.at += 4; return v; }
  i32() { const v = this.view.getInt32(this.at, true); this.at += 4; return v; }
  f64() { const v = this.view.getFloat64(this.at, true); this.at += 8; return v; }
  point(): Point { return { x: this.f64(), z: this.f64() }; }
  string() {
    const n = this.u16();
    const text = new TextDecoder().decode(this.bytes.subarray(this.at, this.at + n));
    this.at += n;
    return text;
  }
}

class Writer {
  private parts: number[] = [];
  private scratch = new DataView(new ArrayBuffer(8));
  private push(n: number) {
    for (let i = 0; i < n; i++) this.parts.push(this.scratch.getUint8(i));
  }
  u8(v: number) { this.parts.push(v & 0xff); }
  bool(v: boolean) { this.u8(v ? 1 : 0); }
  u16(v: number) { this.scratch.setUint16(0, v, true); this.push(2); }
  u32(v: number) { this.scratch.setUint32(0, v, true); this.push(4); }
  f64(v: number) { this.scratch.setFloat64(0, v, true); this.push(8); }
  string(text: string) {
    const data = new TextEncoder().encode(text);
    this.u16(data.length);
    for (const b of data) this.parts.push(b);
  }
  /** u32 payload length, then "BP", wire version, kind, request id, body. */
  frame(kind: number, requestId: number): Uint8Array {
    const body = this.parts;
    const out = new Writer();
    out.u32(8 + body.length);
    out.u8(0x42); out.u8(0x50); out.u8(WIRE_VERSION); out.u8(kind);
    out.u32(requestId);
    return Uint8Array.from([...out.parts, ...body]);
  }
}

// ── map: only the two door edges are needed ──────────────────────────────

/** Edge byte: 0 south, 1 east, 2 north, 3 west. */
function doorMidpoints(r: Reader): { A: Point; B: Point } {
  r.string(); // name
  r.string(); // revision
  r.u16(); // map format version
  const minX = r.f64(), maxX = r.f64(), minZ = r.f64(), maxZ = r.f64();
  const corners: Point[] = [
    { x: minX, z: minZ }, { x: maxX, z: minZ }, { x: maxX, z: maxZ }, { x: minX, z: maxZ },
  ];
  const side = () => {
    const edge = r.u8();
    r.f64(); // door half width
    r.f64(); // spawn radius
    const a = corners[edge % 4], b = corners[(edge + 1) % 4];
    return { x: (a.x + b.x) / 2, z: (a.z + b.z) / 2 };
  };
  const A = side();
  const B = side();
  return { A, B }; // walls, corners, hints, windows, doors follow; unused here
}

// ── think frame ──────────────────────────────────────────────────────────

type Body = { id: string; team: "A" | "B"; alive: boolean; x: number; z: number };

function readPlayer(r: Reader): Body {
  const id = r.string();
  r.u8(); // kind: 0 human, 1 bot, 2 agent
  const team = r.u8() === 0 ? "A" : "B";
  const flags = r.u8();
  const flags2 = r.u8();
  r.f64(); // health
  r.i32(); // score
  r.u32(); // spawned-at tick
  const x = r.f64();
  r.f64(); // y
  const z = r.f64();
  for (let i = 0; i < 5; i++) r.f64(); // velocity xyz, yaw, pitch
  if (flags & 8) r.f64(); // sprint stamina
  if (flags & 16 && !(flags2 & 2)) r.f64(); // move yaw
  if (flags & 128) {
    for (let n = r.u16(); n > 0; n--) { r.u16(); r.i32(); r.i32(); } // carried weapons
  }
  if (flags2 & 1) r.u8(); // glitch visibility
  r.u16(); r.i32(); r.i32(); r.bool(); r.f64(); // active weapon
  for (let n = r.u16(); n > 0; n--) { r.string(); r.bool(); r.f64(); r.i32(); r.u8(); } // skills
  return { id, team, alive: (flags & 1) !== 0, x, z };
}

function think(r: Reader, requestId: number, doors: { A: Point; B: Point } | null): Uint8Array {
  const tick = r.u32();
  r.f64(); // sim delta (seconds)
  const revision = r.string();
  const doorByte = r.u8();
  r.i32(); // door change tick (i32 min = none)
  r.i32(); r.i32(); // team scores
  const bodies = new Map<string, Body>();
  for (let n = r.u32(); n > 0; n--) {
    const b = readPlayer(r);
    bodies.set(b.id, b);
  }
  r.bool(); // match over
  if (doorByte & 2) for (let n = r.u16(); n > 0; n--) r.string(); // open sliding doors
  if (doorByte & 4) r.point(); // zombie lure
  if (doorByte & 8) { r.f64(); r.f64(); } // combat delay ms A/B
  if (doorByte & 16) { r.f64(); r.f64(); } // door push A/B
  const applyTick = r.u32();
  const pawns: Array<[string, number]> = [];
  for (let n = r.u32(); n > 0; n--) pawns.push([r.string(), r.u32()]);

  const doorsOpen = (doorByte & 1) !== 0;
  const w = new Writer();
  w.u32(tick);
  w.u32(applyTick);
  w.string(revision);
  w.u32(pawns.length);
  for (const [pawnId, spawnedAt] of pawns) {
    w.string(pawnId); // decisions answer every pawn, in request order
    w.u32(spawnedAt);
    const body = bodies.get(pawnId);
    if (!body || !body.alive || !doors) {
      w.u8(0); // no action: the server holds this pawn's previous input
      continue;
    }
    const target = body.team === "A" ? doors.B : doors.A;
    // Forward is (-sin yaw, -cos yaw).
    const yaw = Math.atan2(-(target.x - body.x), -(target.z - body.z));
    w.u8(1 | 2); // action present, with input
    w.u8(KEY_FORWARD | (doorsOpen ? KEY_SPRINT : 0));
    w.f64(yaw);
    w.f64(0); // pitch
    w.u8(0); // no look samples: the server eases to the new yaw
  }
  return w.frame(R_THINK, requestId);
}

// ── stdin/stdout loop ────────────────────────────────────────────────────

function send(bytes: Uint8Array) {
  process.stdout.write(bytes);
}

function ack(requestId: number) {
  const w = new Writer();
  w.bool(true);
  send(w.frame(R_ACK, requestId));
}

function error(requestId: number, code: string, message: string, recoverable: boolean) {
  const w = new Writer();
  w.string(code);
  w.string(message);
  w.bool(recoverable);
  send(w.frame(R_ERROR, requestId));
}

let doors: { A: Point; B: Point } | null = null;

/** Handle one payload (after the length prefix). False = stop. */
function handle(payload: Uint8Array): boolean {
  if (payload[0] !== 0x42 || payload[1] !== 0x50 || payload[2] !== WIRE_VERSION) return false;
  const kind = payload[3];
  const requestId = new DataView(payload.buffer, payload.byteOffset + 4, 4).getUint32(0, true);
  const r = new Reader(payload.subarray(8));
  switch (kind) {
    case HELLO: {
      const version = r.u16();
      if (version !== PROTOCOL_VERSION) {
        error(requestId, "protocol-version", `brain speaks ${PROTOCOL_VERSION}, server sent ${version}`, false);
        return false;
      }
      const w = new Writer();
      w.u16(PROTOCOL_VERSION);
      w.string("walk-to-door.ts");
      send(w.frame(R_HELLO, requestId));
      return true;
    }
    case LOAD_MAP:
      doors = doorMidpoints(r);
      ack(requestId);
      return true;
    case SYNCHRONIZE:
      ack(requestId); // the think batch names the pawns; nothing to keep
      return true;
    case THINK:
      send(think(r, requestId, doors));
      return true;
    case SHUTDOWN:
      ack(requestId);
      return false;
    default:
      error(requestId, "unsupported", `request kind ${kind}`, true);
      return true;
  }
}

let pending = new Uint8Array(0);
process.stdin.on("data", (chunk: Uint8Array) => {
  const joined = new Uint8Array(pending.length + chunk.length);
  joined.set(pending);
  joined.set(chunk, pending.length);
  pending = joined;
  while (pending.length >= 4) {
    const len = new DataView(pending.buffer, pending.byteOffset, 4).getUint32(0, true);
    if (pending.length < 4 + len) break;
    const payload = pending.slice(4, 4 + len);
    pending = pending.slice(4 + len);
    if (!handle(payload)) process.exit(0);
  }
});
process.stdin.on("end", () => process.exit(0));
