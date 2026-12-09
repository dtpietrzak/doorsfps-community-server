# Contributing

Thanks for looking. A few things to know first.

## How this repository is made

This repository is published from the game's main repository, one commit per server release. Nobody commits here directly, so a pull request is never merged on GitHub. When a change is accepted, it is applied upstream by hand and arrives in the next release commit, so it will not show up as a merge here.

Issues are welcome too: bugs, crashes, a map that loads wrong, a bot-protocol question.

## Before you open a pull request

Run what CI runs (`.github/workflows/ci.yml`):

```sh
cargo build --workspace --release
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

The bot-protocol tests run the example brains in `examples/bots/`, so they need `python3`, Node 24+, and Deno on your `PATH`.

Keep a pull request to one change, and say in it what you tested. A change to the game rules (`crates/doors-sim/`) changes what the official servers do as well, so explain the gameplay effect, and expect it to be weighed against the game's balance before it is taken.

## Good places to start

- Your own bot brain: [`docs/bot-protocol.md`](docs/bot-protocol.md), the examples in `examples/bots/`, and `cargo run -p doors-bot-protocol --example check_brain -- <your command>`. A new example in another language is a welcome pull request, as long as a test runs it.
- The built-in brain: `crates/doors-bot-builtin/`.
- The server product: `crates/doors-server/src/community/` (command line, config, console, startup banner).
- Docs: this README, the protocol doc, and `packaging/README.txt` (what ships in the download zips).

## License

By contributing, you agree that your contribution is licensed under the [MIT License](LICENSE), the same as the rest of this repository.
