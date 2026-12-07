use std::path::{Path, PathBuf};
use std::process::Command;

use crate::files::{self, Hook, Part};
use crate::text::{desktop_exec, exe_text, sh_quote, systemd_exec, uri_list_paths};
use crate::{ClipboardOp, Error, HookStatus};

const GNOME_FILES: &str = "x-special/gnome-copied-files";
const URI_LIST: &str = "text/uri-list";
const KDE_CUT: &str = "application/x-kde-cutselection";
const PLACEHOLDER_EXE: &str = "/usr/bin/xfer";
const EMPTY_CLIPBOARD_MESSAGES: [&str; 2] = ["Nothing is copied", "target TARGETS not available"];

struct Dirs {
    home: PathBuf,
    data: PathBuf,
    config: PathBuf,
}

impl Dirs {
    fn from_env() -> Result<Self, Error> {
        let absolute = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let home = absolute("HOME").ok_or_else(|| {
            Error::os(
                "find the home folder",
                "HOME is not set to an absolute path",
            )
        })?;
        let data = absolute("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        let config = absolute("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        Ok(Self { home, data, config })
    }

    fn anchors(&self) -> Vec<PathBuf> {
        vec![self.home.clone(), self.data.clone(), self.config.clone()]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Autostart {
    Systemd,
    Xdg,
}

fn preferred_autostart() -> Autostart {
    if Path::new("/run/systemd/system").is_dir() {
        Autostart::Systemd
    } else {
        Autostart::Xdg
    }
}

fn nautilus_script(exe: &str) -> String {
    format!(
        "#!/bin/bash\n\
         dest=${{NAUTILUS_SCRIPT_SELECTED_FILE_PATHS%%$'\\n'*}}\n\
         if [ -z \"$dest\" ] || [ ! -d \"$dest\" ]; then\n\
         \x20 uri=${{NAUTILUS_SCRIPT_CURRENT_URI#file://}}\n\
         \x20 dest=$(printf '%b' \"${{uri//%/\\\\x}}\")\n\
         fi\n\
         exec {} paste \"$dest\"\n",
        sh_quote(exe)
    )
}

fn dolphin_paste_menu(exe: &str) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Service\n\
         Name=Paste with xfer\n\
         X-KDE-ServiceTypes=KonqPopupMenu/Plugin\n\
         MimeType=inode/directory;\n\
         Actions=xferPaste;\n\
         \n\
         [Desktop Action xferPaste]\n\
         Name=Paste with xfer\n\
         Icon=edit-paste\n\
         Exec={} paste %f\n",
        desktop_exec(exe)
    )
}

fn dolphin_transfer_menu(exe: &str) -> String {
    let program = desktop_exec(exe);
    format!(
        "[Desktop Entry]\n\
         Type=Service\n\
         Name=Copy or move with xfer\n\
         X-KDE-ServiceTypes=KonqPopupMenu/Plugin\n\
         MimeType=all/allfiles;inode/directory;\n\
         Actions=xferCopyTo;xferMoveTo;\n\
         \n\
         [Desktop Action xferCopyTo]\n\
         Name=Copy to with xfer\n\
         Icon=edit-copy\n\
         Exec={program} prompt --copy %F\n\
         \n\
         [Desktop Action xferMoveTo]\n\
         Name=Move to with xfer\n\
         Icon=go-jump\n\
         Exec={program} prompt --move %F\n"
    )
}

fn open_with_entry(exe: &str) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Xfer\n\
         Exec={} prompt %F\n\
         Terminal=false\n\
         Categories=Utility;FileTools;\n\
         MimeType=inode/directory;\n",
        desktop_exec(exe)
    )
}

fn systemd_unit(exe: &str) -> String {
    format!(
        "[Unit]\n\
         Description=Xfer file transfer daemon\n\
         \n\
         [Service]\n\
         ExecStart={} serve\n\
         Restart=on-failure\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        systemd_exec(exe)
    )
}

fn xdg_autostart_entry(exe: &str) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Xfer daemon\n\
         Exec={} serve\n\
         Terminal=false\n\
         NoDisplay=true\n\
         X-GNOME-Autostart-enabled=true\n",
        desktop_exec(exe)
    )
}

fn single(name: &str, path: PathBuf, content: String, executable: bool) -> Hook {
    Hook {
        name: name.to_owned(),
        root: path.clone(),
        parts: vec![Part::file(path, content, executable)],
    }
}

fn base_hooks(exe: &str, dirs: &Dirs) -> Vec<Hook> {
    vec![
        single(
            "Nautilus script",
            dirs.data.join("nautilus/scripts/Paste with xfer"),
            nautilus_script(exe),
            true,
        ),
        single(
            "Dolphin paste menu",
            dirs.data.join("kio/servicemenus/xfer-paste.desktop"),
            dolphin_paste_menu(exe),
            true,
        ),
        single(
            "Dolphin copy and move menu",
            dirs.data.join("kio/servicemenus/xfer-transfer.desktop"),
            dolphin_transfer_menu(exe),
            true,
        ),
        single(
            "Open With entry",
            dirs.data.join("applications/xfer.desktop"),
            open_with_entry(exe),
            false,
        ),
    ]
}

fn autostart_hook(exe: &str, dirs: &Dirs, kind: Autostart) -> Hook {
    match kind {
        Autostart::Systemd => {
            let unit = dirs.config.join("systemd/user/xfer.service");
            let link = dirs
                .config
                .join("systemd/user/default.target.wants/xfer.service");
            Hook {
                name: "Autostart (systemd user unit)".to_owned(),
                root: unit.clone(),
                parts: vec![
                    Part::file(unit.clone(), systemd_unit(exe), false),
                    Part::Link {
                        path: link,
                        target: unit,
                    },
                ],
            }
        }
        Autostart::Xdg => single(
            "Autostart (XDG autostart entry)",
            dirs.config.join("autostart/xfer-daemon.desktop"),
            xdg_autostart_entry(exe),
            false,
        ),
    }
}

fn other(kind: Autostart) -> Autostart {
    match kind {
        Autostart::Systemd => Autostart::Xdg,
        Autostart::Xdg => Autostart::Systemd,
    }
}

pub(crate) fn install(exe: &Path) -> Result<(), Error> {
    let exe = exe_text(exe)?;
    let dirs = Dirs::from_env()?;
    let kind = preferred_autostart();
    for hook in base_hooks(&exe, &dirs)
        .iter()
        .chain([&autostart_hook(&exe, &dirs, kind)])
    {
        files::install(hook)?;
    }
    files::remove(&autostart_hook(&exe, &dirs, other(kind)), &dirs.anchors())
}

pub(crate) fn uninstall() -> Result<(), Error> {
    let dirs = Dirs::from_env()?;
    let anchors = dirs.anchors();
    let hooks = base_hooks(PLACEHOLDER_EXE, &dirs).into_iter().chain([
        autostart_hook(PLACEHOLDER_EXE, &dirs, Autostart::Systemd),
        autostart_hook(PLACEHOLDER_EXE, &dirs, Autostart::Xdg),
    ]);
    hooks
        .into_iter()
        .try_for_each(|hook| files::remove(&hook, &anchors))
}

pub(crate) fn status(exe: &Path) -> Vec<HookStatus> {
    let (exe, dirs) = match (exe_text(exe), Dirs::from_env()) {
        (Ok(exe), Ok(dirs)) => (exe, dirs),
        (Err(error), _) | (_, Err(error)) => {
            return vec![HookStatus {
                name: "setup".to_owned(),
                installed: false,
                detail: error.to_string(),
            }];
        }
    };
    let autostart = autostart_hook(&exe, &dirs, preferred_autostart());
    base_hooks(&exe, &dirs)
        .iter()
        .chain([&autostart])
        .map(files::status)
        .collect()
}

enum Backend {
    WlPaste,
    Xclip,
}

impl Backend {
    fn detect() -> Result<Self, Error> {
        let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        if set("WAYLAND_DISPLAY") {
            Ok(Self::WlPaste)
        } else if set("DISPLAY") {
            Ok(Self::Xclip)
        } else {
            Err(Error::os(
                "read the clipboard",
                "there is no graphical session (neither WAYLAND_DISPLAY nor DISPLAY is set)",
            ))
        }
    }

    fn run(&self, args: &[&str]) -> Result<Vec<u8>, Error> {
        let (tool, hint) = match self {
            Self::WlPaste => ("wl-paste", "install wl-clipboard"),
            Self::Xclip => ("xclip", "install xclip"),
        };
        let output =
            Command::new(tool)
                .args(args)
                .output()
                .map_err(|error| match error.kind() {
                    std::io::ErrorKind::NotFound => Error::MissingTool { tool, hint },
                    _ => Error::ToolFailed {
                        tool,
                        detail: error.to_string(),
                    },
                })?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(Error::ToolFailed {
                tool,
                detail: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            })
        }
    }

    fn types(&self) -> Result<Vec<String>, Error> {
        let listing = match self {
            Self::WlPaste => self.run(&["--list-types"])?,
            Self::Xclip => self.run(&["-selection", "clipboard", "-t", "TARGETS", "-o"])?,
        };
        Ok(String::from_utf8_lossy(&listing)
            .lines()
            .map(|line| line.trim().to_owned())
            .collect())
    }

    fn read(&self, mime: &str) -> Result<String, Error> {
        let body = match self {
            Self::WlPaste => self.run(&["--no-newline", "--type", mime])?,
            Self::Xclip => self.run(&["-selection", "clipboard", "-t", mime, "-o"])?,
        };
        Ok(String::from_utf8_lossy(&body).into_owned())
    }
}

pub(crate) fn clipboard_files() -> Result<(ClipboardOp, Vec<PathBuf>), Error> {
    let backend = Backend::detect()?;
    let types = match backend.types() {
        Err(Error::ToolFailed { detail, .. })
            if EMPTY_CLIPBOARD_MESSAGES
                .iter()
                .any(|message| detail.contains(message)) =>
        {
            return Err(Error::NoFiles);
        }
        other => other?,
    };
    let (op, paths) = clipboard_paths(&types, |mime| backend.read(mime))?;
    if paths.is_empty() {
        Err(Error::NoFiles)
    } else {
        Ok((op, paths))
    }
}

fn clipboard_paths(
    types: &[String],
    mut read: impl FnMut(&str) -> Result<String, Error>,
) -> Result<(ClipboardOp, Vec<PathBuf>), Error> {
    let has = |mime: &str| types.iter().any(|offered| offered == mime);
    if has(GNOME_FILES) {
        let body = read(GNOME_FILES)?;
        let (verb, uris) = body.split_once('\n').unwrap_or((body.as_str(), ""));
        let op = if verb.trim().eq_ignore_ascii_case("cut") {
            ClipboardOp::Move
        } else {
            ClipboardOp::Copy
        };
        return Ok((op, uri_list_paths(uris)));
    }
    if has(URI_LIST) {
        let paths = uri_list_paths(&read(URI_LIST)?);
        let cut = has(KDE_CUT) && read(KDE_CUT)?.trim() == "1";
        return Ok((
            if cut {
                ClipboardOp::Move
            } else {
                ClipboardOp::Copy
            },
            paths,
        ));
    }
    Ok((ClipboardOp::Copy, Vec::new()))
}
