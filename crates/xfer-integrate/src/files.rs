use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::{Error, HookStatus};

pub(crate) enum Part {
    File {
        path: PathBuf,
        content: Vec<u8>,
        executable: bool,
    },
    Link {
        path: PathBuf,
        target: PathBuf,
    },
}

impl Part {
    pub(crate) fn file(path: PathBuf, content: impl Into<Vec<u8>>, executable: bool) -> Self {
        Self::File {
            path,
            content: content.into(),
            executable,
        }
    }

    fn path(&self) -> &Path {
        match self {
            Self::File { path, .. } | Self::Link { path, .. } => path,
        }
    }
}

pub(crate) struct Hook {
    pub(crate) name: String,
    pub(crate) root: PathBuf,
    pub(crate) parts: Vec<Part>,
}

pub(crate) fn install(hook: &Hook) -> Result<(), Error> {
    for part in &hook.parts {
        match part {
            Part::File {
                path,
                content,
                executable,
            } => write_file(path, content, *executable)?,
            Part::Link { path, target } => write_link(path, target)?,
        }
    }
    Ok(())
}

pub(crate) fn status(hook: &Hook) -> HookStatus {
    let problem = hook.parts.iter().find_map(|part| match part {
        Part::File {
            path,
            content,
            executable,
        } => file_problem(path, content, *executable),
        Part::Link { path, target } => link_problem(path, target),
    });
    HookStatus {
        name: hook.name.clone(),
        installed: problem.is_none(),
        detail: problem.unwrap_or_else(|| hook.root.display().to_string()),
    }
}

pub(crate) fn remove(hook: &Hook, anchors: &[PathBuf]) -> Result<(), Error> {
    for part in &hook.parts {
        let path = part.path();
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(Error::io("remove", path, error)),
        }
    }
    for part in &hook.parts {
        prune_empty_parents(part.path(), anchors);
    }
    Ok(())
}

fn prune_empty_parents(path: &Path, anchors: &[PathBuf]) {
    let mut dir = path.parent();
    while let Some(current) = dir {
        if anchors.iter().any(|anchor| anchor == current) || fs::remove_dir(current).is_err() {
            return;
        }
        dir = current.parent();
    }
}

fn write_file(path: &Path, content: &[u8], executable: bool) -> Result<(), Error> {
    if file_problem(path, content, executable).is_none() {
        return Ok(());
    }
    let parent = path
        .parent()
        .ok_or_else(|| Error::os("create", format!("{} has no parent folder", path.display())))?;
    fs::create_dir_all(parent).map_err(|error| Error::io("create folder", parent, error))?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let staging = parent.join(format!(".{name}.xfer-tmp"));
    let written = (|| {
        let mut file = fs::File::create(&staging)?;
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        set_executable(&staging, executable)?;
        fs::rename(&staging, path)
    })();
    written.map_err(|error| {
        let _ = fs::remove_file(&staging);
        Error::io("write", path, error)
    })
}

fn write_link(path: &Path, target: &Path) -> Result<(), Error> {
    if link_problem(path, target).is_none() {
        return Ok(());
    }
    let parent = path
        .parent()
        .ok_or_else(|| Error::os("create", format!("{} has no parent folder", path.display())))?;
    fs::create_dir_all(parent).map_err(|error| Error::io("create folder", parent, error))?;
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(Error::io("replace", path, error)),
    }
    symlink(target, path).map_err(|error| Error::io("link", path, error))
}

fn file_problem(path: &Path, content: &[u8], executable: bool) -> Option<String> {
    match fs::read(path) {
        Ok(found) if found != content => Some(format!("outdated: {}", path.display())),
        Ok(_) if executable && !is_executable(path) => {
            Some(format!("not executable: {}", path.display()))
        }
        Ok(_) => None,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            Some(format!("missing: {}", path.display()))
        }
        Err(error) => Some(format!("unreadable: {}: {error}", path.display())),
    }
}

fn link_problem(path: &Path, target: &Path) -> Option<String> {
    match fs::read_link(path) {
        Ok(found) if found == target => None,
        Ok(_) => Some(format!("outdated: {}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            Some(format!("missing: {}", path.display()))
        }
        Err(_) => Some(format!("not a link: {}", path.display())),
    }
}

#[cfg(unix)]
fn set_executable(path: &Path, executable: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(
        path,
        fs::Permissions::from_mode(if executable { 0o755 } else { 0o644 }),
    )
}

#[cfg(not(unix))]
fn set_executable(_path: &Path, _executable: bool) -> std::io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    true
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn symlink(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        ErrorKind::Unsupported,
        "symbolic links are not used on this operating system",
    ))
}
