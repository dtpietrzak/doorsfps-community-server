# Doors community server

[Play Doors](https://doorsfps.com/) · [Docs](https://docs.doorsfps.com/) · [Hosting guide](https://docs.doorsfps.com/play/hosting)

This is the Doors match server, in Rust. The official servers run the same game rules. You can run it yourself and invite friends: they get a door-capture match, a join password, guest names, bots, and whatever maps you put on disk.

Matches here stay on your machine. They do not write XP, Skill, coins, or cards, and the public server list never shows them. Friends type the address and password you send them.

The zips linked from Extras in the game are release builds of this repository.

## Run a downloaded build

Extras in the game links `doors-server-win.zip`, `doors-server-mac-arm64.zip`, `doors-server-mac-x64.zip`, and `doors-server-linux.zip`. Each unpacks to:

```text
doors/
  doors-server      (doors-server.exe on Windows)
  config.json
  maps/arena/
  README.txt  TERMS.md  LICENSE  THIRD-PARTY-LICENSES.txt
```

Set `password` in `config.json`, then run the binary. `README.txt` in the zip walks through each platform, including the macOS steps for an unsigned binary and the Windows SmartScreen prompt. Its source is [`packaging/README.txt`](packaging/README.txt).

## Run from source

Install Rust with [rustup](https://rustup.rs/). `rust-toolchain.toml` picks the toolchain.

Open `config.json` and set `password` to a secret you will share. The file in git has an empty password, and the server will not start until it is set. Then, from the repository root:

```sh
cargo run --release -p doors-server
cargo run --release -p doors-server -- --port 3001 --name "Friday night"
```

Every start asks you to accept the [Community Server Terms of Use](TERMS.md). Type `accept` to go on. With no terminal (a service, a container, a pipe), pass `--accept-terms` or set `DOORS_ACCEPT_TERMS=1`; without one of those, the server exits. The MIT License lets you change this code. The Terms decide whether you keep access to official DoorsFPS services.

The release binary is `target/release/doors-server`. Copy it anywhere with a `config.json` and a `maps/` folder beside it, or next to where you start it.

| Flag | Meaning |
|---|---|
| `-p, --port <n>` | TCP port. Default `3000`, or `PORT`. |
| `--host <addr>` | Bind address. Default `0.0.0.0`, or `LISTEN_HOST`. |
| `-n, --name <text>` | Server name players see. Default `Doors Server`, or `SERVER_NAME`. |
| `--config <file>` | Read this `config.json`. |
| `--maps <dir>` | Maps folder holding `arena/`. |
| `--brain "<command>"` | Run fill bots with your own bot brain. See [Bots](#bots). |
| `--tls-cert <pem>`, `--tls-key <pem>` | Serve HTTPS/WSS (and WebTransport) with your certificate, or `TLS_CERT` / `TLS_KEY`. Both or neither. |
| `--accept-terms` | Accept [TERMS.md](TERMS.md) without the prompt. Same as `DOORS_ACCEPT_TERMS=1`. |
| `-h, --help` | Print the built-in help, including every `config.json` setting. |

`config.json` is read from `--config`, else `./config.json`, else next to the binary. The maps folder is `--maps`, else `./maps`, else `maps/` next to the binary; a folder counts when it has a `arena/` folder inside.

## config.json

```json
{
  "maxPlayers": 8,
  "matchDurationSeconds": 900,
  "password": "pick-a-secret",
  "map": "Pillars",
  "mapRotation": ["Pillars", "Crossroads", "Hourglass"],
  "bots": {
    "autofillBots": 4,
    "difficulty": "easy",
    "noBotsOnEmptyServer": true,
    "brain": "builtin"
  }
}
```

Unknown keys are ignored. A missing key, or one of the wrong type, uses the default.

| Field | Default | What it does |
|---|---|---|
| `password` | none | Required. Trimmed, and cut at 64 characters. Friends type it with the address. Startup confirms that it is set and never prints it. |
| `maxPlayers` | 8 | Cap on humans plus bots, from 1 to 64. A join past the cap is refused. |
| `matchDurationSeconds` | 900 | Time limit, from 30 to 10800 (3 hours). At the limit the team with more door captures wins, and a tie is a draw. |
| `map` | random | First map, by display name, file stem, or file name. An unknown name starts on a random map. |
| `mapRotation` | every map in `maps/arena/` | Which maps play, by display name. Unknown names are logged and skipped; if none match, the server exits. |
| `bots.autofillBots` | 4 | Target roster size, humans and bots together. As people join, bots leave. `0` disables fill. |
| `bots.difficulty` | `easy` | `easy`, `medium`, or `hard`. |
| `bots.noBotsOnEmptyServer` | `true` | No bots while nobody is connected. `false` keeps a match of bots running on an empty server. |
| `bots.brain` | `builtin` | `"builtin"`, or a command array for your own brain (like `--brain`). See [Bots](#bots). |

## How friends join

On start the server prints your public IP (looked up over HTTPS; the only request it makes on its own) and the port. In the game on doorsfps.com, friends open **Find → Custom server** and enter that IP, the port, and the password.

The game reaches your server through the official Doors relay, because a page on `https://doorsfps.com` may not open a plain connection to your machine. So everyone uses your public IP, even friends on your own network, and your router has to forward the **TCP** port to this computer. The startup banner links two port-forwarding guides.

Everyone joins with a guest display name. There is no account check on this server.

`GET http://127.0.0.1:3000/api/status` returns the server's status as JSON while it runs.

TLS is optional. With your own domain and certificate, `--tls-cert` / `--tls-key` serve `wss://` directly and turn on WebTransport on the same port over UDP.

## Maps

A map is a `*.doors.json` file. The [map builder](https://map-builder.doorsfps.com/) exports them. The server loads every map in `maps/arena/` at start (restart to pick up a new one) and plays each as a door-capture arena. `maps/zombots/` is here for the simulation tests; this server does not load it.

## How a match runs

The server owns the match. The game client predicts its own movement and reconciles to the server; hits, doors, score, and who is alive are decided here.

The simulation steps at 60 Hz. Each tick it applies the inputs that are due (held human input, and bot actions whose think deadline has arrived), steps movement, combat, doors and score, sends poses about 20 times a second plus shots, damage, kills and score on the reliable channel, and asks the bot brain about the pawns due this tick. It never waits for a brain.

Doors stay open for 30 seconds, and a capture in that window scores. They then close for 15 seconds. While they are closed, up to three grey agents can spawn; after the last one is down, the doors power up for 3 seconds and open again. The first team to **21** captures wins, and it has to lead by **2**. If `matchDurationSeconds` runs out first, the team with more captures wins, and a tie is a draw. Players then vote for the next map.

## Bots

With `bots.brain` omitted or `"builtin"`, every bot thinks with the built-in brain in `crates/doors-bot-builtin/`. To drive fill bots from your own program, in any language, pass `--brain "<command>"` or set `bots.brain` to a command array. Grey agents stay on the built-in brain.

- [`docs/bot-protocol.md`](docs/bot-protocol.md) is the protocol: messages, schedule, every field, and the byte layout.
- [`examples/bots/`](examples/bots/) has the same complete brain in Python (`walk_to_door.py`) and TypeScript (`walk_to_door.ts`).
- `cargo run -p doors-bot-protocol --example check_brain -- <your command>` plays a session against your brain and lists every reply the server would drop.

To change how the default bots play, edit `crates/doors-bot-builtin/` (think steps in `src/thoughts/`, personalities in `src/config.rs`) and rebuild.

## Repository layout

| Path | What |
|---|---|
| `crates/doors-server/` | The server: rooms, the 60 Hz tick, joins, WebSocket and WebTransport, and the `doors-server` binary (`src/main.rs`, `src/community/`). |
| `crates/doors-sim/` | The game rules: movement, weapons, skills, doors, score, the match lifecycle. |
| `crates/doors-world/` | Map format, loading, and collision. |
| `crates/doors-net/` | The game's binary network protocol. |
| `crates/doors-math/` | Deterministic math shared by the server and the browser. |
| `crates/doors-bot-protocol/` | The bot protocol: codec, the server's side, and the conformance check. |
| `crates/doors-bot-builtin/` | The built-in bot brain. |
| `crates/doors-wasm/` | The same simulation compiled to WebAssembly for the browser's movement prediction. |
| `crates/doors-test-assets/` | Test helper that finds the maps, fixtures, and example bots. |
| `maps/` | Shipped arenas (`arena/`) and test maps. |
| `fixtures/replay/regression/` | Recorded match cases the simulation tests replay. |
| `examples/bots/`, `docs/` | Bring-your-own-bot examples and the protocol doc. |
| `packaging/` | The README that ships in the download zips. |

## Develop

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

The bot-protocol tests run both example brains, so they need `python3`, Node 24+, and Deno on your `PATH`. CI (`.github/workflows/ci.yml`) runs the same three commands.

See [CONTRIBUTING.md](CONTRIBUTING.md) for how changes get in.

## License

[MIT](LICENSE). Running a server also means accepting the [Terms of Use](TERMS.md).
