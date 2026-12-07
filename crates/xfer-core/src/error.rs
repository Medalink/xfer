use std::io;

use crate::model::WaitReason;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Source,
    Destination,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    Wait(WaitReason),
    RetryInPlace,
    Permanent,
}

#[cfg(windows)]
mod codes {
    pub const TRANSIENT: &[i32] = &[53, 55, 59, 64, 67, 121, 1231, 1236, 21];
    pub const FULL: &[i32] = &[112, 39];
    pub const BUSY: &[i32] = &[32, 33];
    pub const NOT_FOUND: &[i32] = &[2, 3];
    pub const CROSS_DEVICE: &[i32] = &[17];
    pub const EXISTS: &[i32] = &[80, 183];
}

#[cfg(unix)]
mod codes {
    pub const TRANSIENT: &[i32] = &[
        libc::EIO,
        libc::ENOTCONN,
        libc::EHOSTDOWN,
        libc::EHOSTUNREACH,
        libc::ETIMEDOUT,
        libc::ESTALE,
        libc::ECONNRESET,
        libc::ENETDOWN,
        libc::ENETUNREACH,
        libc::ECONNABORTED,
    ];
    pub const FULL: &[i32] = &[libc::ENOSPC, libc::EDQUOT];
    pub const BUSY: &[i32] = &[libc::EBUSY];
    pub const NOT_FOUND: &[i32] = &[libc::ENOENT];
    pub const CROSS_DEVICE: &[i32] = &[libc::EXDEV];
    pub const EXISTS: &[i32] = &[libc::EEXIST];
}

fn has(err: &io::Error, list: &[i32]) -> bool {
    err.raw_os_error().is_some_and(|code| list.contains(&code))
}

/// Classifies an I/O error once. `missing_dir_is_ours` marks an ENOENT under a directory this job created.
pub fn classify(err: &io::Error, side: Side, missing_dir_is_ours: bool) -> ErrorClass {
    let transient = has(err, codes::TRANSIENT)
        || (missing_dir_is_ours
            && side == Side::Destination
            && (err.kind() == io::ErrorKind::NotFound || has(err, codes::NOT_FOUND)));
    if transient {
        return ErrorClass::Wait(match side {
            Side::Source => WaitReason::SourceUnreachable,
            Side::Destination => WaitReason::DestinationUnreachable,
        });
    }
    if has(err, codes::FULL) || err.kind() == io::ErrorKind::StorageFull {
        return ErrorClass::Wait(WaitReason::DiskFull);
    }
    if has(err, codes::BUSY) {
        return ErrorClass::RetryInPlace;
    }
    ErrorClass::Permanent
}

pub fn is_not_found(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::NotFound || has(err, codes::NOT_FOUND)
}

pub fn is_already_exists(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::AlreadyExists || has(err, codes::EXISTS)
}

pub fn is_cross_device(err: &io::Error) -> bool {
    has(err, codes::CROSS_DEVICE)
}

pub fn is_unsupported(err: &io::Error) -> bool {
    #[cfg(unix)]
    let os = has(
        err,
        &[libc::ENOSYS, libc::EINVAL, libc::ENOTSUP, libc::EOPNOTSUPP],
    );
    #[cfg(not(unix))]
    let os = false;
    os || err.kind() == io::ErrorKind::Unsupported
}

pub fn invalid_name(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::InvalidFilename
}

#[derive(Debug)]
pub enum CopyError {
    Io { err: io::Error, side: Side },
    Stopped,
    SourceChanged,
    Mismatch,
    Rejected(String),
}

impl CopyError {
    pub fn dest(err: io::Error) -> CopyError {
        CopyError::Io {
            err,
            side: Side::Destination,
        }
    }

    pub fn source(err: io::Error) -> CopyError {
        CopyError::Io {
            err,
            side: Side::Source,
        }
    }
}

impl std::fmt::Display for CopyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CopyError::Io {
                err,
                side: Side::Source,
            } => write!(f, "source: {err}"),
            CopyError::Io {
                err,
                side: Side::Destination,
            } => write!(f, "destination: {err}"),
            CopyError::Stopped => f.write_str("stopped"),
            CopyError::SourceChanged => f.write_str("the source changed while it was copied"),
            CopyError::Rejected(reason) => f.write_str(reason),
            CopyError::Mismatch => f.write_str("the copy does not match the source (hash differs)"),
        }
    }
}

impl std::error::Error for CopyError {}
