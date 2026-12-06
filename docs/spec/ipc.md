# Daemon, protocol and CLI

## One owner

The engine runs only in the daemon, `xfer serve`. The desktop app, the CLI and the shell hooks are clients. Closing
the app never stops a transfer.

- The daemon takes an exclusive lock on `<data dir>/xfer/daemon.lock` (`fs4`/`fs2`-style `try_lock_exclusive`). A
  second `xfer serve` that cannot take it exits 0 with "already running".
- It listens on a local socket: the named pipe `\\.\pipe\xfer-<user name>` on Windows (first-instance flag, rejecting
  remote clients), and `<data dir>/xfer/xfer.sock` with mode 0600 elsewhere. The `interprocess` crate covers both.
- A client that cannot connect starts the daemon itself, detached and windowless (`CREATE_NO_WINDOW |
  DETACHED_PROCESS` on Windows, `setsid` elsewhere), from the `xfer` executable beside its own executable, then
  retries for up to 5 s.
- At start the daemon resumes every job that was Running or Waiting when it stopped. Paused jobs stay paused.
- It exits 60 s after it last had nothing to do: no job Queued, Running or Waiting and no client connected.
- At login it starts from the autostart entry that `xfer integrate install` writes (`docs/spec/integration.md`). With
  no unfinished job it exits at once.

## Wire format

Newline-delimited JSON, one object per line, UTF-8. Paths travel as strings; a path that is not valid Unicode travels
as `{ "bytes": "<base64 of the journal encoding>" }`. Types are `serde` with `#[serde(tag = "type", rename_all =
"snake_case")]` on enums and `rename_all = "camelCase"` on structs; the TypeScript mirror in `ui/src/protocol.ts` is
written by hand next to them and changes in the same commit.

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
    Items { job: JobId, filter: ItemFilter, offset: u64, limit: u64 },
    Resolve { job: JobId, target: ResolveTarget, decision: Decision },
    GetSettings, SetSettings { settings: Settings },
    Subscribe,                                           // the connection then also receives Events
    Shutdown,                                            // checkpoint everything and exit (used before an update)
}

pub enum ItemFilter { All, Conflicts, Failed, Active }
pub enum ResolveTarget { Item { item: ItemId }, AllConflicts }

pub struct JobOptions { pub verify: Verify, pub on_conflict: Option<Decision> }   // on_conflict: decide up front

pub struct Settings {
    pub small_workers: u32,          // 32
    pub large_workers: u32,          // 2
    pub bandwidth_limit: Option<u64>,// bytes per second
    pub verify_copies: Verify,       // default for Copy: Size
    pub notify_on_finish: bool,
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
    pub active: Vec<ActiveFile>,     // at most 8 files in flight
    pub created_at: i64, pub finished_at: Option<i64>,
}

pub struct ActiveFile { pub item: ItemId, pub name: String, pub size: u64, pub done: u64 }

pub struct ItemView {
    pub id: ItemId, pub rel: PathBuf, pub kind: ItemKind, pub size: u64, pub state: ItemState,
    pub error: Option<String>,
    pub existing: Option<Existing>,  // for Conflict: what is at the destination now
    pub src_mtime: i64,
}
pub struct Existing { pub size: u64, pub mtime: i64 }

pub enum Event {                     // pushed as { "event": ... } lines to subscribed connections
    Job { job: JobSummary },         // at most 10 per second per job, and on every state change
    JobRemoved { job: JobId },
    Conflict { job: JobId, item: ItemView },
    Settings { settings: Settings },
}
```

## CLI

`crates/xfer` builds the one `xfer` executable: the daemon and the CLI. It needs no display, so it is the whole of
xfer on a headless Linux box.

```
xfer copy <src>... <dest> [--verify size|hash] [--on-conflict ask|overwrite|skip|keep-both|newer] [--wait]
xfer move <src>... <dest> [same flags]
xfer add --list-file <file> --dest <dir> (--copy|--move)    # used by the shell hooks; the file is UTF-8, one path per line, deleted after reading
xfer paste <dir>                                         # files on the clipboard (copy or cut) into <dir>
xfer ls                                                  # jobs, one line each
xfer watch [<job>]                                       # live progress until the job (or all jobs) finish; Ctrl+C only detaches
xfer pause|resume|cancel|retry <job>|all
xfer conflicts <job>
xfer resolve <job> <item>|all overwrite|skip|keep-both|newer
xfer serve                                               # the daemon
xfer integrate install|uninstall|status                  # shell hooks and autostart
xfer version
```

`--wait` attaches like `watch`, and on a terminal it asks about each conflict as it arrives (`[o]verwrite [s]kip
[k]eep both [n]ewer wins, uppercase = all`). Exit codes: 0 done, 1 finished with failed items, 2 usage, 3 daemon
unreachable, 4 cancelled.

`xfer paste` reads the clipboard: on Windows `CF_HDROP` plus `Preferred DropEffect` (cut makes a Move), on macOS the
general pasteboard's file URLs (always Copy; Finder has no cut for files), on Linux `x-special/gnome-copied-files`
(first line `cut` makes a Move) or `text/uri-list` through `wl-paste` or `xclip`.
