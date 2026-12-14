# Daemon, protocol and CLI

## One owner

The engine runs only in the daemon, `xfer serve`. The desktop app, the CLI and the shell hooks are clients. Closing
the app never stops a transfer.

- The data dir is `%LOCALAPPDATA%\xfer`, `~/Library/Application Support/xfer` or `$XDG_DATA_HOME/xfer`
  (`~/.local/share/xfer`). `XFER_DATA_DIR` replaces it, which gives tests and side-by-side installs their own journal,
  lock and socket. It holds `journal.db`, `daemon.lock`, `daemon.pid`, `daemon.log` (rotated at 8 MiB) and, off
  Windows, `xfer.sock`.
- The daemon takes an exclusive lock on `daemon.lock` (`File::try_lock` from std) and writes its process id to
  `daemon.pid`. A second `xfer serve` that cannot take the lock exits 0 with "already running". Taking the lock
  proves no daemon lives here, so any `xfer.sock` already in the data dir is stale (a SIGKILLed daemon leaves it
  behind on Unix) and the starting daemon removes it before binding.
- It listens on a local socket through the `interprocess` crate: the named pipe `\\.\pipe\xfer-<user name>` on Windows
  (remote clients rejected; with `XFER_DATA_DIR` set the name also carries a hash of that directory), and
  `<data dir>/xfer.sock` with mode 0600 in a 0700 directory elsewhere.
- A client that cannot connect starts the daemon itself, detached and windowless (`CREATE_NO_WINDOW | DETACHED_PROCESS
  | CREATE_NEW_PROCESS_GROUP`, trying `CREATE_BREAKAWAY_FROM_JOB` first, and `setsid` elsewhere), from the `xfer`
  executable it is given, then retries for up to 5 s. On Windows it first clears the inherit flag on its own standard
  handles, so a caller that waits for the client's output pipe to close is not held up by the daemon.
- At start the daemon resumes every job that was Running or Waiting when it stopped (they restart as Queued and a
  preflight puts them back to Waiting when the share is still gone). Paused jobs stay paused.
- It exits 60 s after it last had nothing to do: no job Queued, Running or Waiting and no client connected. A job that
  only waits for conflict decisions is still Running, so the daemon stays.
- At login it starts from the autostart entry that `xfer integrate install` writes (`docs/spec/integration.md`). With
  no unfinished job it exits at once.

## Wire format

Newline-delimited JSON, one object per line, UTF-8. Paths travel as strings; a path that is not valid Unicode travels
as `{ "bytes": "<base64 of the journal encoding>" }`. Every time (`createdAt`, `finishedAt`, `since`, `retryAt`,
`mtime`, `srcMtime`) is Unix milliseconds; `ui/src/format.ts` reads them as such. Structs use `camelCase` keys.
Enums whose variants carry no data (`JobKind`, `Decision`, `Verify`, `ItemState`, `ItemKind`, `ItemFilter`,
`WaitReason`) are plain `snake_case` strings (`"keep_both"`). Enums with data (`Command`, `Reply`, `Response`,
`Event`, `JobState`, `ResolveTarget`) are objects with a `"type"` key in `snake_case`
(`{"type":"waiting","reason":"disk_full","since":1,"retryAt":2}`); their fields are `camelCase`. The TypeScript mirror
in `ui/src/protocol.ts` is written by hand next to `crates/xfer-core/src/protocol.rs` and changes in the same commit.

```rust
pub struct Request { pub id: u64, pub cmd: Command }

pub enum Command {
    Hello { client: String, version: String },          // first message; the daemon answers with its version
    AddJob { kind: JobKind, sources: Vec<PathBuf>, dest: PathBuf, options: Option<JobOptions> },
    Pause { job: JobId }, Resume { job: JobId }, RetryNow { job: JobId }, StartNow { job: JobId },
    Cancel { job: JobId },
    RetryFailed { job: JobId },
    Remove { job: JobId },                               // finished or cancelled jobs only
    PauseAll, ResumeAll,
    ListJobs,
    Items { job: JobId, filter: ItemFilter, offset: u64, limit: u64 },   // limit is capped at 5000
    Resolve { job: JobId, target: ResolveTarget, decision: Decision },
    GetSettings, SetSettings { settings: Settings },
    Subscribe,                                           // the connection then also receives Events
    Shutdown,                                            // checkpoint everything and exit (used before an update)
}

pub enum ItemFilter { All, Conflicts, Failed, Active }
pub enum ResolveTarget { Item { item: ItemId }, AllConflicts }

pub struct JobOptions {
    pub verify: Verify,
    pub on_conflict: Option<Decision>,   // decide up front
    pub skip_identical: bool,            // default true; a job stored without it reads as true
}

pub struct Settings {
    pub small_workers: u32,          // 32, 1..=256, applies from the next pass of each job
    pub large_workers: u32,          // 2, 1..=16, applies from the next pass of each job
    pub bandwidth_limit: Option<u64>,// bytes per second, applies at once
    pub verify_copies: Verify,       // default for Copy: Size
    pub notify_on_finish: bool,
    pub skip_identical: bool,        // default for new jobs: true
}

pub enum Response { Ok { id: u64, result: Reply }, Err { id: u64, error: String } }

pub enum Reply {
    Hello { version: String },
    JobAdded { job: JobId },
    Jobs { jobs: Vec<JobSummary> },
    Items { items: Vec<ItemView>, total: u64 },
    Settings { settings: Settings },
    Done,
}

pub struct JobSummary {
    pub id: JobId, pub kind: JobKind, pub sources: Vec<PathBuf>, pub dest: PathBuf, pub state: JobState,
    pub scan_done: bool, pub files_total: u64, pub bytes_total: u64, pub files_done: u64, pub bytes_done: u64,
    pub files_failed: u64, pub conflicts: u64,
    pub rate: u64,                   // bytes per second, 5 s exponential moving average
    pub eta_secs: Option<u64>,       // None until scan_done and rate > 0
    pub io: Option<IoSample>,        // Some only while the job runs; a new `at` every second
    pub active: Vec<ActiveFile>,     // at most 8 files in flight (files of 1 MiB and more)
    pub created_at: i64, pub finished_at: Option<i64>,
}

pub struct IoSample {                // the last 1 s window of reads from the source and writes to the destination
    pub at: i64,                     // unix ms at which the window closed
    pub read_bytes_per_sec: u64, pub write_bytes_per_sec: u64,   // bytes actually moved: files already there or skipped add nothing
    pub read_ms: Option<Latency>, pub write_ms: Option<Latency>, // None when no operation finished in the window
}
pub struct Latency { pub avg_ms: f64, pub min_ms: f64, pub max_ms: f64 }  // per operation, see below

pub struct ActiveFile { pub item: ItemId, pub name: String, pub size: u64, pub done: u64 }

pub struct ItemView {
    pub id: ItemId, pub rel: PathBuf, pub kind: ItemKind, pub size: u64, pub state: ItemState,
    pub error: Option<String>,
    pub existing: Option<Existing>,  // for Conflict: what is at the destination now
    pub src_mtime: i64,
}
pub struct Existing { pub size: u64, pub mtime: i64 }

pub enum Event {                     // pushed to subscribed connections as { "event": { "type": ..., ... } } lines
    Job { job: JobSummary },         // at most 10 per second per job, and on every state change
    JobRemoved { job: JobId },
    Conflict { job: JobId, item: ItemView },
    Settings { settings: Settings },
}
```

`files_total`, `files_done` and `files_failed` count files and symlinks, not folders; `files_done` includes skipped
items so the bar reaches 100%. A reply to a bad request is `Err`; a line that does not parse is answered with an `Err`
whose `id` is 0. Responses and events share the connection: a client matches responses by `id` and treats every
object with an `event` key as an event.

`io` is measured in the copy path with atomic counters and closed once a second by the supervisor. An operation is one
16 MiB chunk of a large file, or one whole small file (open and read for a read; create, write and rename for a write).
Time spent waiting on the bandwidth limit, hashing and verifying is not counted. A job that is not running has `io:
null`, so a client draws nothing for it. `Job` events carry a new `io.at` every second while a job runs, even when no
byte moved, which is how a client sees a stall.

`Resolve` takes effect before it replies. Overwrite, keep-both and newer-wins read the destination (keep-both picks
`name (2).ext`, the first free name). Skip removes a leftover part file. Conflicts that are not `Conflict` any more
are ignored, so resolving twice is safe.

## Client API

`xfer_core::client` is what the desktop app, the CLI and the hooks use:

```rust
Client::connect() -> Result<Client, ClientError>                       // no daemon is started
Client::connect_or_spawn(exe: &Path) -> Result<Client, ClientError>    // exe is the xfer executable; runs `exe serve`
client.request(Command) -> Result<Reply, ClientError>                  // blocking; events that arrive meanwhile are dropped
client.subscribe() -> Result<Events, ClientError>                      // consumes the client; Events is a blocking Iterator<Item = Result<Event, ClientError>>
```

`Events` ends when the daemon closes the connection. An app uses one `Client` for requests and a second one for
`subscribe`, so a long wait for the next event never blocks a request. `ClientError::Unreachable` means no daemon
answered, `Server` carries the daemon's error text.

## CLI

`crates/xfer` builds the one `xfer` executable: the daemon and the CLI. It needs no display, so it is the whole of
xfer on a headless Linux box.

```
xfer copy <src>... <dest> [--verify size|hash] [--on-conflict ask|overwrite|skip|keep-both|newer] [--no-skip-identical] [--wait]
xfer move <src>... <dest> [same flags]
xfer add --list-file <file> (--copy|--move) --dest <dir>    # used by the shell hooks; the file is UTF-8, one path per line, deleted after reading; then opens or focuses `xfer-app` when it is installed beside this executable
xfer paste <dir>                                         # files on the clipboard (copy or cut) into <dir>; then opens or focuses `xfer-app` like `add`
xfer prompt [--copy|--move] <path>...                    # used by the Finder and file manager hooks: starts `xfer-app` beside this executable (a running one is focused instead, `docs/spec/app.md`) with the paths on its destination prompt
xfer ls [--json]                                         # jobs, one line each
xfer watch [<job>]                                       # live progress until the job (or all jobs) finish; Ctrl+C only detaches
xfer pause|resume|cancel|retry <job>|all
xfer conflicts <job> [--json]
xfer items <job> [--filter all|conflicts|failed|active] [--json]
xfer resolve <job> <item>|all overwrite|skip|keep-both|newer
xfer settings [--bandwidth <bytes/s>|off] [--small-workers N] [--large-workers N] [--verify-copies size|hash] [--skip-identical true|false]
xfer stop                                                # checkpoint every job and stop the daemon
xfer serve                                               # the daemon
xfer integrate install|uninstall|status                  # shell hooks and autostart
xfer version
```

`xfer retry` sends `RetryNow` to a waiting job and `RetryFailed` to a job that finished with errors. `--verify`
defaults to the `verify_copies` setting for `copy` and to `hash` for `move`; a `move` never runs with `size`.
`--on-conflict` defaults to `ask`. `--no-skip-identical` turns off the "already at the destination" rule for this job
(`docs/spec/engine.md`); the `skip_identical` setting is the default for new jobs. Source paths are made absolute by the CLI. A destination folder that does not
exist is created when its parent exists.

`--wait` attaches like `watch`, and on a terminal it asks about each conflict as it arrives (`[o]verwrite [s]kip
[k]eep both [n]ewer wins, uppercase = all`). Without a terminal nothing can answer, so when every remaining item is a
conflict `--wait` and `watch` print how to decide (`xfer conflicts`, `xfer resolve`) and exit 1. Exit codes: 0 done,
1 finished with failed items or stopped on conflicts, 2 usage (including a request the daemon rejects), 3 daemon
unreachable, 4 cancelled.

`xfer paste` reads the clipboard: on Windows `CF_HDROP` plus `Preferred DropEffect` (cut makes a Move), on macOS the
general pasteboard's file URLs (always Copy; Finder has no cut for files), on Linux `x-special/gnome-copied-files`
(first line `cut` makes a Move) or `text/uri-list` through `wl-paste` or `xclip`.
