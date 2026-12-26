<p align="center"><img src="docs/logo.svg" width="320" alt="EVE Means of Profit"></p>

# eve-means-of-profit

A desktop tool for EVE Online traders and industrialists: prices, hauling, build planning. Written in Rust with egui.

Early development; nothing usable yet.

Need help or have feedback? [Join the Discord](https://discord.gg/dsj7DNgw4R).

How the parts fit together, where data comes from and what is kept: [ARCHITECTURE.md](ARCHITECTURE.md).

## Build
```
cargo build --release
cargo test
```

## Contributing
Enable the git hooks once per clone:
```
git config core.hooksPath .githooks
```
Commits then run `cargo fmt --check` and `cargo clippy` with warnings denied, and pushes run `cargo test`.
