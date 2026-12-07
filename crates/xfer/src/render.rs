use xfer_core::model::{JobKind, JobState, WaitReason};
use xfer_core::protocol::JobSummary;

#[macro_export]
macro_rules! say {
    ($($arg:tt)*) => {{
        let _ = std::io::Write::write_fmt(&mut std::io::stdout().lock(), format_args!("{}\n", format_args!($($arg)*)));
    }};
}

#[macro_export]
macro_rules! warn {
    ($($arg:tt)*) => {{
        let _ = std::io::Write::write_fmt(&mut std::io::stderr().lock(), format_args!("{}\n", format_args!($($arg)*)));
    }};
}

pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn duration(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
    }
}

pub fn reason(reason: WaitReason) -> &'static str {
    match reason {
        WaitReason::DestinationUnreachable => "destination unreachable",
        WaitReason::SourceUnreachable => "source unreachable",
        WaitReason::DestinationChanged => "destination changed",
        WaitReason::DiskFull => "disk full",
    }
}

pub fn state(job: &JobSummary) -> String {
    match job.state {
        JobState::Waiting { reason: why, .. } => format!("waiting ({})", reason(why)),
        other => other.name().to_owned(),
    }
}

fn percent(job: &JobSummary) -> u64 {
    if job.bytes_total == 0 {
        return (job.files_done * 100)
            .checked_div(job.files_total)
            .unwrap_or(0);
    }
    (job.bytes_done.min(job.bytes_total) as f64 * 100.0 / job.bytes_total as f64) as u64
}

pub fn progress(job: &JobSummary) -> String {
    let mut text = format!(
        "job {} {} {}%  {}/{} files  {}/{}",
        job.id,
        state(job),
        percent(job),
        job.files_done,
        job.files_total,
        bytes(job.bytes_done),
        bytes(job.bytes_total),
    );
    if !job.scan_done {
        text.push('+');
    }
    if job.rate > 0 {
        text.push_str(&format!("  {}/s", bytes(job.rate)));
    }
    if let Some(eta) = job.eta_secs {
        text.push_str(&format!("  eta {}", duration(eta)));
    }
    if job.files_failed > 0 {
        text.push_str(&format!("  {} failed", job.files_failed));
    }
    if job.conflicts > 0 {
        text.push_str(&format!("  {} conflicts", job.conflicts));
    }
    text
}

pub fn line(job: &JobSummary) -> String {
    let kind = match job.kind {
        JobKind::Copy => "copy",
        JobKind::Move => "move",
    };
    let sources = job
        .sources
        .first()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let more = if job.sources.len() > 1 {
        format!(" +{}", job.sources.len() - 1)
    } else {
        String::new()
    };
    format!(
        "{}  {kind}  {sources}{more} -> {}",
        progress(job),
        job.dest.display()
    )
}
