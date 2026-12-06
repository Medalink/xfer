# xfer

Fast, resumable file transfers for local disks and network shares, on Windows, macOS and Linux. This repository is
public: keep secrets, tokens, internal host names, IP addresses, personal paths and email addresses out of every file
and commit message.

## Layout

- `crates/xfer-core`: the engine, journal, daemon server and client, protocol types. `docs/spec/engine.md`,
  `docs/spec/ipc.md`.
- `crates/xfer`: the `xfer` executable, CLI and daemon (`xfer serve`). Needs no display.
- `crates/xfer-shell`: the Windows Explorer right-drag handler DLL. `docs/spec/integration.md`.
- `app/`: the Tauri 2 desktop app, a daemon client. `ui/`: its webview, React 19 on signal-design. `docs/spec/app.md`.
- `e2e/`: end-to-end runs against the real `xfer` executable and real filesystems.

Read the spec for an area before changing it, and update it in the same change.

## Rules

- Land every change with `ship`. Open no pull request.
- The engine runs only in the daemon. Nothing else opens the journal.
- Nothing outside `crates/xfer-core/src/journal.rs` runs SQL.
- I/O errors are classified only in `crates/xfer-core/src/error.rs`.
- The UI uses signal-design's parts, `sd-*` classes and semantic tokens; no local colours, radii, shadows or gradients.
- No unit, component or feature tests. Verify with `cargo fmt`, `cargo clippy --workspace --all-targets --locked -- -D
  warnings`, `pnpm --dir ui typecheck`, `pnpm --dir ui lint`, and the real executable (`e2e/`).
- Lints live in the workspace `Cargo.toml`. Fix a lint instead of silencing it; `#[expect(..., reason = "...")]` on the
  narrowest item when it is wrong.
- A new dependency needs an allowed license and no second version of a crate already in the graph (`deny.toml`).

## Versions

Versions come from tags only (`v0.0.1-beta`, `v0.0.1`). `0.0.0-dev` in the manifests is a placeholder that never
offers an update. `docs/release.md` is the release runbook.
