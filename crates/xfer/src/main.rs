mod cmd;
mod render;

use std::path::PathBuf;
use std::process::ExitCode;
use std::str::FromStr;

use clap::{Args, Parser, Subcommand, ValueEnum};
use xfer_core::model::{Decision, ItemFilter, JobKind, Verify};

#[derive(Parser)]
#[command(name = "xfer", version, about = "Fast, resumable file transfers")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum VerifyArg {
    Size,
    Hash,
}

impl From<VerifyArg> for Verify {
    fn from(arg: VerifyArg) -> Verify {
        match arg {
            VerifyArg::Size => Verify::Size,
            VerifyArg::Hash => Verify::Hash,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum ConflictArg {
    Ask,
    Overwrite,
    Skip,
    KeepBoth,
    Newer,
}

impl ConflictArg {
    pub fn decision(self) -> Option<Decision> {
        match self {
            ConflictArg::Ask => None,
            ConflictArg::Overwrite => Some(Decision::Overwrite),
            ConflictArg::Skip => Some(Decision::Skip),
            ConflictArg::KeepBoth => Some(Decision::KeepBoth),
            ConflictArg::Newer => Some(Decision::OverwriteIfNewer),
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum DecisionArg {
    Overwrite,
    Skip,
    KeepBoth,
    Newer,
}

impl From<DecisionArg> for Decision {
    fn from(arg: DecisionArg) -> Decision {
        match arg {
            DecisionArg::Overwrite => Decision::Overwrite,
            DecisionArg::Skip => Decision::Skip,
            DecisionArg::KeepBoth => Decision::KeepBoth,
            DecisionArg::Newer => Decision::OverwriteIfNewer,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum FilterArg {
    All,
    Conflicts,
    Failed,
    Active,
}

impl From<FilterArg> for ItemFilter {
    fn from(arg: FilterArg) -> ItemFilter {
        match arg {
            FilterArg::All => ItemFilter::All,
            FilterArg::Conflicts => ItemFilter::Conflicts,
            FilterArg::Failed => ItemFilter::Failed,
            FilterArg::Active => ItemFilter::Active,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Target {
    All,
    Job(i64),
}

impl FromStr for Target {
    type Err = String;

    fn from_str(text: &str) -> Result<Target, String> {
        if text.eq_ignore_ascii_case("all") {
            return Ok(Target::All);
        }
        text.parse::<i64>()
            .map(Target::Job)
            .map_err(|_| format!("{text:?} is not a job number or \"all\""))
    }
}

#[derive(Args)]
pub struct Transfer {
    /// Sources followed by the destination folder.
    #[arg(required = true, num_args = 2..)]
    pub paths: Vec<PathBuf>,
    #[arg(long, value_enum)]
    pub verify: Option<VerifyArg>,
    #[arg(long, value_enum, default_value = "ask")]
    pub on_conflict: ConflictArg,
    /// Treat a destination file with the same size and modified time (within 2 s) as a conflict instead of skipping it.
    #[arg(long)]
    pub no_skip_identical: bool,
    /// Stay attached until the job finishes.
    #[arg(long)]
    pub wait: bool,
}

#[derive(Args)]
pub struct AddArgs {
    #[arg(long)]
    pub list_file: PathBuf,
    #[arg(long)]
    pub dest: PathBuf,
    #[arg(
        long,
        conflicts_with = "move_files",
        required_unless_present = "move_files"
    )]
    pub copy: bool,
    #[arg(long = "move", id = "move_files")]
    pub move_files: bool,
}

#[derive(Args)]
pub struct SettingsArgs {
    /// Bytes per second shared by all transfers, or "off".
    #[arg(long)]
    pub bandwidth: Option<String>,
    #[arg(long)]
    pub small_workers: Option<u32>,
    #[arg(long)]
    pub large_workers: Option<u32>,
    #[arg(long, value_enum)]
    pub verify_copies: Option<VerifyArg>,
    /// Skip destination files with the same size and modified time (within 2 s) in new jobs.
    #[arg(long)]
    pub skip_identical: Option<bool>,
}

#[derive(Args)]
pub struct PromptArgs {
    #[arg(long, conflicts_with = "move_files")]
    pub copy: bool,
    #[arg(long = "move", id = "move_files")]
    pub move_files: bool,
    #[arg(required = true, num_args = 1..)]
    pub paths: Vec<PathBuf>,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum IntegrateAction {
    Install,
    Uninstall,
    Status,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Copy files and folders into a destination folder.
    Copy(Transfer),
    /// Move files and folders into a destination folder; sources are deleted after a verified copy.
    Move(Transfer),
    /// Queue the paths listed in a file (used by the shell hooks).
    Add(AddArgs),
    /// Copy, or move when they were cut, the files on the clipboard into a folder.
    Paste {
        dest: PathBuf,
    },
    /// Open the desktop app's destination prompt for these paths (used by the Finder and file manager hooks).
    Prompt(PromptArgs),
    /// Install, remove or report the file manager hooks and the daemon autostart.
    Integrate {
        #[arg(value_enum)]
        action: IntegrateAction,
    },
    /// List jobs.
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// Show live progress until the job (or every active job) finishes.
    Watch {
        job: Option<i64>,
    },
    Pause {
        target: Target,
    },
    Resume {
        target: Target,
    },
    Cancel {
        target: Target,
    },
    /// Probe a waiting job now and requeue failed items.
    Retry {
        target: Target,
    },
    /// List the items of a job that wait for a decision.
    Conflicts {
        job: i64,
        #[arg(long)]
        json: bool,
    },
    /// List the items of a job.
    Items {
        job: i64,
        #[arg(long, value_enum, default_value = "all")]
        filter: FilterArg,
        #[arg(long)]
        json: bool,
    },
    /// Decide a conflict: an item number or "all".
    Resolve {
        job: i64,
        item: String,
        #[arg(value_enum)]
        decision: DecisionArg,
    },
    /// Show or change settings.
    Settings(SettingsArgs),
    /// Checkpoint every job and stop the daemon; unfinished jobs resume when it starts again.
    Stop,
    /// Run the daemon in this process.
    Serve,
    Version,
}

pub const EXIT_FAILED: u8 = 1;
pub const EXIT_USAGE: u8 = 2;
pub const EXIT_UNREACHABLE: u8 = 3;
pub const EXIT_CANCELLED: u8 = 4;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let code = match cli.command {
        Cmd::Copy(args) => cmd::transfer(JobKind::Copy, &args),
        Cmd::Move(args) => cmd::transfer(JobKind::Move, &args),
        Cmd::Add(args) => cmd::add(&args),
        Cmd::Paste { dest } => cmd::paste(&dest),
        Cmd::Prompt(args) => cmd::prompt(&args),
        Cmd::Integrate { action } => cmd::integrate(action),
        Cmd::Ls { json } => cmd::ls(json),
        Cmd::Watch { job } => cmd::watch(job, false),
        Cmd::Pause { target } => cmd::control(target, cmd::Control::Pause),
        Cmd::Resume { target } => cmd::control(target, cmd::Control::Resume),
        Cmd::Cancel { target } => cmd::control(target, cmd::Control::Cancel),
        Cmd::Retry { target } => cmd::control(target, cmd::Control::Retry),
        Cmd::Conflicts { job, json } => cmd::items(job, ItemFilter::Conflicts, json),
        Cmd::Items { job, filter, json } => cmd::items(job, filter.into(), json),
        Cmd::Resolve {
            job,
            item,
            decision,
        } => cmd::resolve(job, &item, decision.into()),
        Cmd::Settings(args) => cmd::settings(&args),
        Cmd::Stop => cmd::stop(),
        Cmd::Serve => cmd::serve(),
        Cmd::Version => cmd::version(),
    };
    ExitCode::from(code)
}
