# haex-desktop-control

A Rust library that lets a program see the screen and operate pointer and keyboard, with a stop that works.

See [crates/haex-desktop-control](crates/haex-desktop-control/README.md) for what it does, what it guarantees and an example.

## Development

`nix develop` brings Rust and the system libraries. Before a push:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
python3 .code-checks/check.py
```
