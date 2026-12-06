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

- **Transfers** (the window): one row per job, newest first. A row shows what is moving (`3 items -> \\nas\share\Movies`),
  a progress bar, bytes done of total, files done of total, the rate, the ETA, and the state in words ("Waiting for
  the destination, retrying in 12 s"). Its actions: Pause or Resume, Cancel, Retry now (Waiting), Retry failed,
  Start now (Queued), Remove (finished). Expanding a row shows the files in flight with their own bars, then Conflicts
  and Failed lists. Pause all and Resume all sit in the header.
- **Conflict sheet**: opens when a conflict arrives and the window is focused, or from the row. It shows the file name,
  the existing file's size and date next to the incoming one's, and Overwrite, Keep both, Skip, Newer wins, with "Do
  this for the other N conflicts in this job". Nothing at the destination changes until a choice is made; the rest of
  the job keeps copying meanwhile.
- **Drop target**: dropping files on the window shows the destination prompt: recent destinations, Choose folder,
  Copy or Move.
- **Settings**: verify copies (size or hash), workers for small and large files, bandwidth limit, start at login,
  Explorer/Finder/file manager integration (status and install/uninstall), update track (release or beta), notify on
  finish.

## Motion and theme

signal-design's tokens only: no local colours, radii, shadows or gradients (`ui/scripts/check-signal.mjs`, run by
`pnpm lint`). Progress bars animate width with signal's motion tokens; a row entering or leaving the list animates;
the rate updates without jitter (tabular numbers). `prefers-reduced-motion` turns motion off.

## Window and tray

Closing the window hides it to the tray (menu bar on macOS) while any job is unfinished, and quits the app otherwise.
The tray shows overall progress in its tooltip and offers Show, Pause all, Resume all and Quit. Quitting the app never
stops the daemon. A second launch focuses the existing window (`tauri-plugin-single-instance`) and forwards any paths
it was given to the drop prompt.

## Updates

`fleet-updater` (fleet-kit, pinned by tag) with the release and beta tracks read from this repo's GitHub releases, a
quiet banner offering "Restart to update". Before installing, the app sends `Shutdown` to the daemon so the installer
can replace `xfer` too; the daemon checkpoints and exits, and the relaunched app starts it again, which resumes every
job.
