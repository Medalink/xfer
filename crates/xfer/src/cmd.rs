use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use xfer_core::client::{Client, ClientError};
use xfer_core::model::{
    Decision, ItemFilter, ItemId, JobId, JobKind, JobOptions, JobState, Verify,
};
use xfer_core::paths::data_dir;
use xfer_core::protocol::{Command, Event, ItemView, JobSummary, Reply, ResolveTarget};
use xfer_core::server::{IDLE_EXIT, ServeEnd, serve as run_daemon};

use crate::render;
use crate::{
    AddArgs, EXIT_CANCELLED, EXIT_FAILED, EXIT_UNREACHABLE, EXIT_USAGE, IntegrateAction,
    PromptArgs, SettingsArgs, Target, Transfer, say, warn,
};

#[derive(Clone, Copy)]
pub enum Control {
    Pause,
    Resume,
    Cancel,
    Retry,
}

fn connect() -> Result<Client, u8> {
    let exe = std::env::current_exe().map_err(|e| {
        warn!("xfer: cannot find its own executable: {e}");
        EXIT_UNREACHABLE
    })?;
    Client::connect_or_spawn(&exe).map_err(|e| fail(&e))
}

fn fail(err: &ClientError) -> u8 {
    warn!("xfer: {err}");
    match err {
        ClientError::Server(_) => EXIT_USAGE,
        _ => EXIT_UNREACHABLE,
    }
}

fn ask(client: &mut Client, command: Command) -> Result<Reply, u8> {
    client.request(command).map_err(|e| fail(&e))
}

fn jobs_of(client: &mut Client) -> Result<Vec<JobSummary>, u8> {
    match ask(client, Command::ListJobs)? {
        Reply::Jobs { jobs } => Ok(jobs),
        _ => Err(EXIT_UNREACHABLE),
    }
}

fn absolute(path: &Path) -> Result<PathBuf, u8> {
    std::path::absolute(path).map_err(|e| {
        warn!("xfer: {}: {e}", path.display());
        EXIT_USAGE
    })
}

fn code_of(result: Result<u8, u8>) -> u8 {
    result.unwrap_or_else(|code| code)
}

pub fn transfer(kind: JobKind, args: &Transfer) -> u8 {
    code_of(transfer_inner(kind, args))
}

fn transfer_inner(kind: JobKind, args: &Transfer) -> Result<u8, u8> {
    let (dest, sources) = args.paths.split_last().ok_or(EXIT_USAGE)?;
    let sources = sources
        .iter()
        .map(|p| absolute(p))
        .collect::<Result<Vec<_>, _>>()?;
    let dest = absolute(dest)?;
    let mut client = connect()?;
    let Reply::Settings { settings } = ask(&mut client, Command::GetSettings)? else {
        return Err(EXIT_UNREACHABLE);
    };
    let verify = match (args.verify, kind) {
        (Some(v), _) => v.into(),
        (None, JobKind::Move) => Verify::Hash,
        (None, JobKind::Copy) => settings.verify_copies,
    };
    let options = JobOptions {
        verify,
        on_conflict: args.on_conflict.decision(),
        skip_identical: settings.skip_identical && !args.no_skip_identical,
    };
    let reply = ask(
        &mut client,
        Command::AddJob {
            kind,
            sources,
            dest,
            options: Some(options),
        },
    )?;
    let Reply::JobAdded { job } = reply else {
        return Err(EXIT_UNREACHABLE);
    };
    say!("job {job} queued");
    if args.wait {
        let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
        return Ok(watch(Some(job.0), interactive));
    }
    Ok(0)
}

pub fn add(args: &AddArgs) -> u8 {
    code_of(add_inner(args))
}

fn add_inner(args: &AddArgs) -> Result<u8, u8> {
    let text = std::fs::read_to_string(&args.list_file).map_err(|e| {
        warn!("xfer: {}: {e}", args.list_file.display());
        EXIT_USAGE
    })?;
    let _ = std::fs::remove_file(&args.list_file);
    let sources: Vec<PathBuf> = text
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .collect();
    if sources.is_empty() {
        warn!("xfer: the list file has no paths");
        return Err(EXIT_USAGE);
    }
    let kind = if args.move_files {
        JobKind::Move
    } else {
        JobKind::Copy
    };
    let mut client = connect()?;
    let reply = ask(
        &mut client,
        Command::AddJob {
            kind,
            sources,
            dest: absolute(&args.dest)?,
            options: None,
        },
    )?;
    if let Reply::JobAdded { job } = reply {
        say!("job {job} queued");
    }
    show_app_ignoring_failure();
    Ok(0)
}

pub fn paste(dest: &Path) -> u8 {
    code_of(paste_inner(dest))
}

fn paste_inner(dest: &Path) -> Result<u8, u8> {
    let (op, sources) = xfer_integrate::clipboard_files().map_err(|e| {
        warn!("xfer: {e}");
        EXIT_USAGE
    })?;
    let kind = match op {
        xfer_integrate::ClipboardOp::Copy => JobKind::Copy,
        xfer_integrate::ClipboardOp::Move => JobKind::Move,
    };
    let dest: PathBuf = absolute(dest)?.components().collect();
    let mut client = connect()?;
    let reply = ask(
        &mut client,
        Command::AddJob {
            kind,
            sources,
            dest,
            options: None,
        },
    )?;
    if let Reply::JobAdded { job } = reply {
        say!("job {job} queued");
    }
    show_app_ignoring_failure();
    Ok(0)
}

pub fn prompt(args: &PromptArgs) -> u8 {
    code_of(prompt_inner(args))
}

fn prompt_inner(args: &PromptArgs) -> Result<u8, u8> {
    let mut app_args: Vec<std::ffi::OsString> = Vec::new();
    if args.copy {
        app_args.push("--copy".into());
    } else if args.move_files {
        app_args.push("--move".into());
    }
    for path in &args.paths {
        app_args.push(absolute(path)?.into_os_string());
    }
    start_app(&app_args)?;
    Ok(0)
}

fn show_app_ignoring_failure() {
    let installed_beside = std::env::current_exe()
        .map(|exe| exe.with_file_name(format!("xfer-app{}", std::env::consts::EXE_SUFFIX)))
        .is_ok_and(|app| app.is_file());
    if installed_beside {
        let _ = start_app(&[]);
    }
}

fn start_app(args: &[std::ffi::OsString]) -> Result<(), u8> {
    let exe = std::env::current_exe().map_err(|e| {
        warn!("xfer: cannot find its own executable: {e}");
        EXIT_USAGE
    })?;
    let app = exe.with_file_name(format!("xfer-app{}", std::env::consts::EXE_SUFFIX));
    let mut process = std::process::Command::new(&app);
    process
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut process);
    let_app_take_focus();
    process.spawn().map(drop).map_err(|e| {
        warn!("xfer: cannot start {}: {e}", app.display());
        EXIT_UNREACHABLE
    })
}

#[cfg(windows)]
fn let_app_take_focus() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    // SAFETY: AllowSetForegroundWindow takes a process id by value and touches no memory of ours.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

#[cfg(unix)]
fn let_app_take_focus() {}

#[cfg(windows)]
fn detach(process: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    process.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(unix)]
fn detach(process: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    process.process_group(0);
}

pub fn integrate(action: IntegrateAction) -> u8 {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            warn!("xfer: cannot find its own executable: {e}");
            return EXIT_USAGE;
        }
    };
    let done = match action {
        IntegrateAction::Install => xfer_integrate::install(&exe),
        IntegrateAction::Uninstall => xfer_integrate::uninstall(),
        IntegrateAction::Status => {
            for hook in xfer_integrate::status(&exe) {
                let mark = if hook.installed { "yes" } else { "no " };
                say!("{mark}  {}  {}", hook.name, hook.detail);
            }
            Ok(())
        }
    };
    match done {
        Ok(()) => 0,
        Err(e) => {
            warn!("xfer: {e}");
            EXIT_FAILED
        }
    }
}

pub fn ls(json: bool) -> u8 {
    code_of(ls_inner(json))
}

fn ls_inner(json: bool) -> Result<u8, u8> {
    let mut client = connect()?;
    let jobs = jobs_of(&mut client)?;
    if json {
        say!("{}", serde_json::to_string(&jobs).unwrap_or_default());
    } else {
        for job in &jobs {
            say!("{}", render::line(job));
        }
    }
    Ok(0)
}

pub fn control(target: Target, action: Control) -> u8 {
    code_of(control_inner(target, action))
}

fn control_inner(target: Target, action: Control) -> Result<u8, u8> {
    let mut client = connect()?;
    match (target, action) {
        (Target::All, Control::Pause) => {
            ask(&mut client, Command::PauseAll)?;
        }
        (Target::All, Control::Resume) => {
            ask(&mut client, Command::ResumeAll)?;
        }
        (Target::All, _) => {
            for job in jobs_of(&mut client)? {
                let _ = apply(&mut client, &job, action);
            }
        }
        (Target::Job(id), _) => {
            let jobs = jobs_of(&mut client)?;
            let job = jobs.iter().find(|j| j.id.0 == id).ok_or_else(|| {
                warn!("xfer: no job {id}");
                EXIT_USAGE
            })?;
            apply(&mut client, job, action)?;
        }
    }
    Ok(0)
}

fn apply(client: &mut Client, job: &JobSummary, action: Control) -> Result<(), u8> {
    let id = job.id;
    let command = match action {
        Control::Pause => Command::Pause { job: id },
        Control::Resume => Command::Resume { job: id },
        Control::Cancel => Command::Cancel { job: id },
        Control::Retry => match job.state {
            JobState::Waiting { .. } => Command::RetryNow { job: id },
            JobState::DoneWithErrors => Command::RetryFailed { job: id },
            _ => {
                warn!("xfer: job {id} has nothing to retry");
                return Err(EXIT_USAGE);
            }
        },
    };
    ask(client, command).map(|_| ())
}

pub fn items(job: i64, filter: ItemFilter, json: bool) -> u8 {
    code_of(items_inner(job, filter, json))
}

fn items_inner(job: i64, filter: ItemFilter, json: bool) -> Result<u8, u8> {
    let mut client = connect()?;
    let reply = ask(
        &mut client,
        Command::Items {
            job: JobId(job),
            filter,
            offset: 0,
            limit: 5000,
        },
    )?;
    let Reply::Items { items, total } = reply else {
        return Err(EXIT_UNREACHABLE);
    };
    if json {
        say!("{}", serde_json::to_string(&items).unwrap_or_default());
        return Ok(0);
    }
    for item in &items {
        let note = item.error.as_deref().unwrap_or("");
        say!(
            "{}  {}  {}  {}  {note}",
            item.id,
            item.state.as_str(),
            render::bytes(item.size),
            item.rel.display()
        );
    }
    if total > items.len() as u64 {
        say!("... {} more", total - items.len() as u64);
    }
    Ok(0)
}

pub fn resolve(job: i64, item: &str, decision: Decision) -> u8 {
    code_of(resolve_inner(job, item, decision))
}

fn resolve_inner(job: i64, item: &str, decision: Decision) -> Result<u8, u8> {
    let target = if item.eq_ignore_ascii_case("all") {
        ResolveTarget::AllConflicts
    } else {
        let id = item.parse::<i64>().map_err(|_| {
            warn!("xfer: {item:?} is not an item number or \"all\"");
            EXIT_USAGE
        })?;
        ResolveTarget::Item { item: ItemId(id) }
    };
    let mut client = connect()?;
    ask(
        &mut client,
        Command::Resolve {
            job: JobId(job),
            target,
            decision,
        },
    )?;
    Ok(0)
}

pub fn settings(args: &SettingsArgs) -> u8 {
    code_of(settings_inner(args))
}

fn settings_inner(args: &SettingsArgs) -> Result<u8, u8> {
    let mut client = connect()?;
    let Reply::Settings { mut settings } = ask(&mut client, Command::GetSettings)? else {
        return Err(EXIT_UNREACHABLE);
    };
    let mut changed = false;
    if let Some(limit) = &args.bandwidth {
        settings.bandwidth_limit = if limit.eq_ignore_ascii_case("off") {
            None
        } else {
            Some(limit.parse::<u64>().map_err(|_| {
                warn!("xfer: --bandwidth takes bytes per second or \"off\"");
                EXIT_USAGE
            })?)
        };
        changed = true;
    }
    if let Some(n) = args.small_workers {
        settings.small_workers = n;
        changed = true;
    }
    if let Some(n) = args.large_workers {
        settings.large_workers = n;
        changed = true;
    }
    if let Some(v) = args.verify_copies {
        settings.verify_copies = v.into();
        changed = true;
    }
    if let Some(on) = args.skip_identical {
        settings.skip_identical = on;
        changed = true;
    }
    if changed {
        ask(&mut client, Command::SetSettings { settings })?;
    }
    say!("{}", serde_json::to_string(&settings).unwrap_or_default());
    Ok(0)
}

pub fn stop() -> u8 {
    let Ok(mut client) = Client::connect() else {
        return 0;
    };
    code_of(ask(&mut client, Command::Shutdown).map(|_| 0))
}

pub fn serve() -> u8 {
    let dir = match data_dir() {
        Ok(dir) => dir,
        Err(err) => {
            warn!("xfer: {err}");
            return EXIT_UNREACHABLE;
        }
    };
    match run_daemon(&dir, IDLE_EXIT) {
        Ok(ServeEnd::AlreadyRunning) => {
            warn!("xfer: already running");
            0
        }
        Ok(_) => 0,
        Err(err) => {
            warn!("xfer: {err}");
            EXIT_UNREACHABLE
        }
    }
}

pub fn version() -> u8 {
    say!("xfer {}", env!("CARGO_PKG_VERSION"));
    0
}

fn is_unfinished(job: &JobSummary) -> bool {
    job.state.is_unfinished_work()
}

fn stuck_on_conflicts(job: &JobSummary) -> bool {
    job.state == JobState::Running
        && job.scan_done
        && job.conflicts > 0
        && job.files_done + job.files_failed + job.conflicts >= job.files_total
}

fn exit_for(jobs: &[&JobSummary]) -> u8 {
    if jobs.iter().any(|j| j.state == JobState::Cancelled) {
        EXIT_CANCELLED
    } else if jobs
        .iter()
        .any(|j| j.state == JobState::DoneWithErrors || stuck_on_conflicts(j))
    {
        EXIT_FAILED
    } else {
        0
    }
}

pub fn watch(job: Option<i64>, interactive: bool) -> u8 {
    code_of(watch_inner(job.map(JobId), interactive))
}

struct Watcher {
    jobs: BTreeMap<JobId, JobSummary>,
    only: Option<JobId>,
    tty: bool,
    last_print: Option<Instant>,
    last_state: BTreeMap<JobId, String>,
    sticky: Option<Decision>,
    interactive: bool,
}

impl Watcher {
    fn tracked(&self) -> Vec<&JobSummary> {
        self.jobs
            .values()
            .filter(|j| self.only.is_none_or(|id| id == j.id))
            .collect()
    }

    fn finished(&self) -> bool {
        let tracked = self.tracked();
        if let Some(id) = self.only {
            return tracked.is_empty() && !self.jobs.contains_key(&id)
                || tracked.iter().all(|j| j.state.is_finished());
        }
        !tracked.iter().any(|j| is_unfinished(j))
    }

    fn stuck(&self) -> bool {
        !self.interactive && {
            let tracked = self.tracked();
            !tracked.is_empty()
                && tracked
                    .iter()
                    .filter(|j| is_unfinished(j))
                    .all(|j| stuck_on_conflicts(j))
                && tracked.iter().any(|j| stuck_on_conflicts(j))
        }
    }

    fn show(&mut self, job: &JobSummary) {
        let text = render::progress(job);
        let state = render::state(job);
        let changed = self.last_state.get(&job.id) != Some(&state);
        if self.tty {
            let _ = write!(std::io::stdout().lock(), "\r{text}\x1b[K");
            if changed && job.state.is_finished() {
                let _ = writeln!(std::io::stdout().lock());
            }
        } else if changed
            || self
                .last_print
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(5))
        {
            say!("{text}");
            self.last_print = Some(Instant::now());
        }
        self.last_state.insert(job.id, state);
    }
}

fn parse_choice(answer: &str) -> Option<(Decision, bool)> {
    let c = answer.trim().chars().next()?;
    let decision = match c.to_ascii_lowercase() {
        'o' => Decision::Overwrite,
        's' => Decision::Skip,
        'k' => Decision::KeepBoth,
        'n' => Decision::OverwriteIfNewer,
        _ => return None,
    };
    Some((decision, c.is_ascii_uppercase()))
}

fn stamp(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

fn ask_conflict(item: &ItemView) -> Option<(Decision, bool)> {
    let mut stdin = std::io::stdin().lock();
    loop {
        let existing = item.existing.map_or_else(
            || "unknown".to_owned(),
            |e| format!("{}, {}", render::bytes(e.size), stamp(e.mtime)),
        );
        let _ = write!(
            std::io::stdout().lock(),
            "\nconflict: {}\n  source   {}, {}\n  existing {existing}\n  [o]verwrite [s]kip [k]eep both [n]ewer wins, uppercase = all: ",
            item.rel.display(),
            render::bytes(item.size),
            stamp(item.src_mtime),
        );
        let _ = std::io::stdout().lock().flush();
        let mut answer = String::new();
        if stdin.read_line(&mut answer).ok()? == 0 {
            return None;
        }
        if let Some(choice) = parse_choice(&answer) {
            return Some(choice);
        }
    }
}

fn answer_conflict(
    watcher: &mut Watcher,
    client: &mut Client,
    job: JobId,
    item: &ItemView,
) -> Result<(), u8> {
    let (decision, all) = match watcher.sticky {
        Some(decision) => (decision, false),
        None => match ask_conflict(item) {
            Some(choice) => choice,
            None => {
                watcher.interactive = false;
                return Ok(());
            }
        },
    };
    let target = if all {
        watcher.sticky = Some(decision);
        ResolveTarget::AllConflicts
    } else {
        ResolveTarget::Item { item: item.id }
    };
    ask(
        client,
        Command::Resolve {
            job,
            target,
            decision,
        },
    )
    .map(|_| ())
}

fn watch_inner(only: Option<JobId>, interactive: bool) -> Result<u8, u8> {
    let mut control = connect()?;
    let events = connect()?.subscribe().map_err(|e| fail(&e))?;
    let mut watcher = Watcher {
        jobs: jobs_of(&mut control)?
            .into_iter()
            .map(|j| (j.id, j))
            .collect(),
        only,
        tty: std::io::stdout().is_terminal(),
        last_print: None,
        last_state: BTreeMap::new(),
        sticky: None,
        interactive,
    };
    if let Some(id) = only
        && !watcher.jobs.contains_key(&id)
    {
        warn!("xfer: no job {id}");
        return Err(EXIT_USAGE);
    }
    let pending: Vec<JobSummary> = watcher.tracked().into_iter().cloned().collect();
    for job in &pending {
        watcher.show(job);
        if watcher.interactive && job.conflicts > 0 {
            let reply = ask(
                &mut control,
                Command::Items {
                    job: job.id,
                    filter: ItemFilter::Conflicts,
                    offset: 0,
                    limit: 1000,
                },
            )?;
            if let Reply::Items { items, .. } = reply {
                for item in items {
                    answer_conflict(&mut watcher, &mut control, job.id, &item)?;
                }
            }
        }
    }
    let mut events = events;
    loop {
        if watcher.finished() {
            break;
        }
        if watcher.stuck() {
            for job in watcher
                .tracked()
                .into_iter()
                .filter(|j| stuck_on_conflicts(j))
            {
                warn!(
                    "
xfer: job {} has {} conflicts that need a decision (xfer conflicts {}, xfer resolve {} all skip)",
                    job.id, job.conflicts, job.id, job.id
                );
            }
            break;
        }
        let Some(event) = events.next() else {
            warn!(
                "
xfer: the daemon stopped answering"
            );
            return Err(EXIT_UNREACHABLE);
        };
        match event.map_err(|e| fail(&e))? {
            Event::Job { job } => {
                if watcher.only.is_none_or(|id| id == job.id) {
                    watcher.show(&job);
                }
                watcher.jobs.insert(job.id, job);
            }
            Event::JobRemoved { job } => {
                watcher.jobs.remove(&job);
            }
            Event::Conflict { job, item } => {
                if watcher.interactive && watcher.only.is_none_or(|id| id == job) {
                    answer_conflict(&mut watcher, &mut control, job, &item)?;
                }
            }
            Event::Settings { .. } => {}
        }
    }
    let tracked = watcher.tracked();
    if tracked.is_empty() && only.is_some() {
        return Ok(0);
    }
    Ok(exit_for(&tracked))
}
