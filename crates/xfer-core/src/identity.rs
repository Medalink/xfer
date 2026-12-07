use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Identity {
    Windows { root: String, serial: u32 },
    Unix { dev: u64, fstype: i64 },
}

impl Identity {
    pub fn key(&self) -> String {
        match self {
            Identity::Windows { root, serial } => format!("win:{root}:{serial:08x}"),
            Identity::Unix { dev, fstype } => format!("unix:{dev}:{fstype}"),
        }
    }

    pub fn is_network_root(&self) -> bool {
        match self {
            Identity::Windows { root, .. } => root.starts_with("\\\\"),
            Identity::Unix { .. } => false,
        }
    }
}

/// The filesystem identity of the volume holding `path`, after resolving links.
pub fn of(path: &Path) -> io::Result<Identity> {
    let resolved = std::fs::canonicalize(path)?;
    identity_of_resolved(&resolved)
}

/// True when both paths live on the same volume.
pub fn same_volume(a: &Path, b: &Path) -> bool {
    matches!((of(a), of(b)), (Ok(x), Ok(y)) if x == y)
}

#[cfg(windows)]
fn identity_of_resolved(path: &Path) -> io::Result<Identity> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut root = vec![0u16; 1024];
    // SAFETY: `wide` is NUL-terminated and `root` is writable for its stated length.
    let ok = unsafe { GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let len = root.iter().position(|&c| c == 0).unwrap_or(root.len());
    root.truncate(len);
    let mut root_z = root.clone();
    root_z.push(0);
    let mut serial = 0u32;
    // SAFETY: `root_z` is NUL-terminated, `serial` is a valid out pointer and every other out pointer is null.
    let ok = unsafe {
        GetVolumeInformationW(
            root_z.as_ptr(),
            std::ptr::null_mut(),
            0,
            &raw mut serial,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Identity::Windows {
        root: normalize_root(&String::from_utf16_lossy(&root)),
        serial,
    })
}

#[cfg(windows)]
fn normalize_root(root: &str) -> String {
    let lower = root.to_lowercase();
    let plain = if let Some(rest) = lower.strip_prefix("\\\\?\\unc\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = lower.strip_prefix("\\\\?\\") {
        rest.to_owned()
    } else {
        lower
    };
    plain.trim_end_matches('\\').to_owned()
}

#[cfg(unix)]
fn identity_of_resolved(path: &Path) -> io::Result<Identity> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    let dev = std::fs::metadata(path)?.dev();
    let mut raw = path.as_os_str().as_bytes().to_vec();
    raw.push(0);
    // SAFETY: an all-zero `statfs` is a valid value for the kernel to overwrite.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `raw` is NUL-terminated and `stat` is a valid out pointer.
    let rc = unsafe { libc::statfs(raw.as_ptr().cast(), &raw mut stat) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    #[allow(
        trivial_numeric_casts,
        reason = "f_type is i64 on Linux and u32 on macOS"
    )]
    let fstype = stat.f_type as i64;
    Ok(Identity::Unix { dev, fstype })
}
