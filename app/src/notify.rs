use tauri::AppHandle;
use tauri_plugin_notification::NotificationExt;
use xfer_core::model::{JobKind, JobState};
use xfer_core::protocol::JobSummary;

pub struct Note {
    title: String,
    body: String,
}

fn items(count: usize) -> String {
    format!("{count} {}", if count == 1 { "item" } else { "items" })
}

fn folder_name(job: &JobSummary) -> String {
    job.dest.file_name().map_or_else(
        || job.dest.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The notification for a job that has just reached Done or DoneWithErrors; none for any other state.
pub fn finished(job: &JobSummary) -> Option<Note> {
    let verb = match job.kind {
        JobKind::Copy => "Copied",
        JobKind::Move => "Moved",
    };
    let moved = format!(
        "{verb} {} to {}",
        items(job.sources.len()),
        folder_name(job)
    );
    match job.state {
        JobState::Done => Some(Note {
            title: moved,
            body: job.dest.display().to_string(),
        }),
        JobState::DoneWithErrors => Some(Note {
            title: format!(
                "Finished with {} failed {}",
                job.files_failed,
                if job.files_failed == 1 {
                    "file"
                } else {
                    "files"
                }
            ),
            body: moved,
        }),
        _ => None,
    }
}

pub fn show(app: &AppHandle, note: &Note) {
    let _ = app
        .notification()
        .builder()
        .title(&note.title)
        .body(&note.body)
        .show();
}
