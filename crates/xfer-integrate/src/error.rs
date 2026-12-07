use std::fmt;
use std::path::PathBuf;

#[derive(Debug)]
pub enum Error {
    Io {
        action: String,
        path: PathBuf,
        source: std::io::Error,
    },
    Os {
        action: String,
        detail: String,
    },
    MissingTool {
        tool: &'static str,
        hint: &'static str,
    },
    ToolFailed {
        tool: &'static str,
        detail: String,
    },
    NoFiles,
    BadExe(PathBuf),
    MissingShellDll(PathBuf),
    Unsupported,
}

impl Error {
    pub(crate) fn io(action: &str, path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            action: action.to_owned(),
            path: path.into(),
            source,
        }
    }

    pub(crate) fn os(action: &str, detail: impl fmt::Display) -> Self {
        Self::Os {
            action: action.to_owned(),
            detail: detail.to_string(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                action,
                path,
                source,
            } => write!(f, "{action} {}: {source}", path.display()),
            Self::Os { action, detail } => write!(f, "{action}: {detail}"),
            Self::MissingTool { tool, hint } => write!(f, "{tool} is not installed; {hint}"),
            Self::ToolFailed { tool, detail } => write!(f, "{tool} failed: {detail}"),
            Self::NoFiles => f.write_str("the clipboard holds no files"),
            Self::BadExe(path) => {
                write!(f, "{} is not a usable xfer executable path", path.display())
            }
            Self::MissingShellDll(path) => write!(
                f,
                "{} is missing; build or install xfer_shell.dll beside xfer.exe",
                path.display()
            ),
            Self::Unsupported => {
                f.write_str("shell integration is not available on this operating system")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
