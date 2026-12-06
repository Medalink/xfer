# Xfer

A Rust workspace in the owner's continuous flow (roster `flows/xfer.toml`).

- Land every change with `ship`. Open no pull request.
- `ship` runs `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`,
  `cargo deny --all-features check` against `deny.toml`, and `cargo machete`.
  The lint table in `Cargo.toml` is roster's `templates/rust/lints.toml`. Change it there first.
- A new dependency needs an allowed license and no second version of a crate already in the graph (`deny.toml`). Accept
  a duplicate or an advisory only with its reason in `deny.toml`.
- After a ship, medaviper's edge builder (roster `ship/builders/rust-edge.ps1 -App xfer`) builds the SHA and puts
  the exes in `E:\Dev\xfer\target\release`. The flow's edge ring passes once that build is delivered.
- To put a SHA on a later lane, run `flow promote xfer --to <ring>` after the edge ring passed it.
