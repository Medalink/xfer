# Desktop app

Tauri 2. The Rust side in `app/` is a daemon client: it connects with `xfer-core`'s client, forwards commands from the
webview and relays daemon events to it. The webview in `ui/` is Vite + React 19 + TypeScript on signal-design
(`signal-design` and `signal-design/react`, pinned to a commit).

## Ports

The webview reaches Rust only through typed Tauri commands, and only behind `ui/src/ports`: `XferGateway` (jobs,
items, add, pause, resume, cancel, retry, resolve, settings, and the job, conflict and settings events), `DropGateway`
(files dropped on the window), `IntegrationGateway` (status, install, uninstall), `UpdateGateway` (check, install).
`ui/src/native` is the only directory that imports `@tauri-apps/*`; `ui/src/main.tsx` wires the adapters into the
ports. ESLint enforces both.

## Screens

- **Transfers** (the window): one row per job, newest first. A row has the action and what is moving (`Copy`, `3 items`),
  the destination on its own line (`E:\…\share\Movies`, the middle of a long path shortened and the full path in the
  tooltip), the progress as a large percentage over a full-width bar, the state in words with its status dot ("Waiting
  for the destination, retrying in 12 s"), bytes done of total, the rate, the ETA and files done of total in tabular
  numbers, and its actions. A job that has not started says "Not started". The first action is the default button,
  the others are ghost buttons: Pause or Resume, Cancel, Retry now (Waiting), Retry failed, Start now (Queued),
  Remove (finished). "Resolve N conflicts" sits beside Show details. Expanding a row shows the files in flight with
  their own bars, then Conflicts and Failed lists, then a summary (from, to, started, finished). Pause all and Resume
  all sit in the header. With no jobs the window is a dashed drop zone headed "Drop files or folders here".
- **Conflict sheet**: opens when a conflict arrives and the window is focused, or from the row. It shows the file name
  with its folder, "Already there" and "Incoming" side by side (size, date, time, the newer one marked), and Keep both,
  Overwrite, Skip, Newer wins, with "Do this for the other N conflicts" just above them. Nothing at the destination
  changes until a choice is made; the rest of the job keeps copying meanwhile.
- **Drop target**: the whole window. While files are dragged over it a drop zone covers the window ("Drop to copy or
  move"). Dropping shows the destination prompt: the items, Copy or Move, recent destinations, Choose folder. `xfer
  prompt --move` opens it on Move.
- **Settings**: grouped sections. Copying: verify copies (size or hash), workers for small and large files, bandwidth
  limit, notify when a transfer finishes. File manager: Explorer/Finder/file manager integration (status per hook,
  install and uninstall). Updates: update track (release or beta), version, check for updates.

## Motion and theme

signal-design's tokens only: no local colours, radii, shadows or gradients (`ui/scripts/check-signal.mjs`, run by
`pnpm lint`). The progress bar glides: it eases toward each 10 Hz update on the `move` token, never moves backwards
(a total that grows while scanning or a retry snaps it back), and idles when it has arrived. A row enters from above on
`enter` and leaves on `exit`; its neighbours slide to their new places on `move`. Expanding a row animates its height
on `move`. A state or action set that changes in place (Running, Paused, Done) cross-fades on `fast`. The conflict and
settings sheets arrive from the right and the drop zone and prompt fade in on `enter`; each leaves on `exit`. The rate,
ETA and byte columns have fixed widths and tabular numbers, so updates move nothing. `prefers-reduced-motion` turns all
of it off; the content and state changes stay.

## Window and tray

Closing the window hides it to the tray (menu bar on macOS) while any job is unfinished, and quits the app otherwise.
The tray shows overall progress in its tooltip and offers Show, Pause all, Resume all and Quit. Quitting the app never
stops the daemon. A second launch focuses the existing window (`tauri-plugin-single-instance`) and forwards any paths
it was given to the drop prompt.

## Notifications

With "Notify when a transfer finishes" on (the daemon's `notifyOnFinish`, default on), the Rust side sends an OS
notification (`tauri-plugin-notification`) when a job it saw unfinished reaches Done ("Copied 3 items to Movies",
"Moved 1 item to Movies") or DoneWithErrors ("Finished with 2 failed files"). Jobs already finished when the app
connects, cancelled jobs and a changed setting never notify.

## Updates

`fleet-updater` (fleet-kit, pinned by tag) with the release and beta tracks read from this repo's GitHub releases, a
quiet banner offering "Restart to update". Before installing, the app sends `Shutdown` to the daemon so the installer
can replace `xfer` too; the daemon checkpoints and exits, and the relaunched app starts it again, which resumes every
job.

## State, commands and build

- The app keeps recent destinations and the update track in `app.json` in the data dir (`docs/spec/ipc.md`), and the
  webview's profile in `webview/` beside it, so `XFER_DATA_DIR` moves all of it.
- The webview reaches Rust through `xfer_request` (a daemon `Command`, answered with its `Reply`; `Hello`, `Subscribe`
  and `Shutdown` are refused), `pick_folder`, `recent_destinations`, `remember_destination`, `integration_status`,
  `integration_install`, `integration_uninstall`, `app_info`, `set_update_track`, `update_check` and `update_install`, and
  hears `xfer-event`, `xfer-connection` and `xfer-open-paths`, whose payload is `{ paths: string[], kind: "copy" | "move" | null }`
  (`kind` is the last `--copy` or `--move` that `xfer prompt` passed, and preselects the prompt's action). Paths from a first launch (`xfer prompt`) are held until
  the webview's first request has been answered.
- The binary is `xfer-app` and finds `xfer` beside itself. `cargo tauri build --config tauri.bundle.windows.conf.json`
  (in `app/`) builds the NSIS installer, which carries `xfer.exe` and `xfer_shell.dll` and runs `xfer integrate install`
  after installing and `xfer stop` and `xfer integrate uninstall` before removing. `tauri.bundle.macos.conf.json` builds
  the `.app` (`scripts/build-macos.sh` makes the `.dmg`) and `tauri.bundle.linux.conf.json` the `.deb` and AppImage; both carry `xfer` as the sidecar
  `binaries/xfer-<target triple>`, which Tauri installs beside `xfer-app`. A manual `cargo tauri build` makes updater artifacts (`createUpdaterArtifacts`), so it needs
  `TAURI_SIGNING_PRIVATE_KEY` or `--config '{"bundle":{"createUpdaterArtifacts":false}}'`. `docs/release.md` is how a
  release is built.
- `e2e/app/run.mjs` drives the real app on a hidden Windows desktop against real copies.
