//! Drives `xfer-integrate` by hand: `hooks_cli install|status <absolute xfer path>`, `hooks_cli uninstall`,
//! `hooks_cli clipboard`. Stands in for the `xfer integrate` and `xfer paste` commands while verifying a system.

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

fn say(line: &str) {
    let _ = writeln!(std::io::stdout(), "{line}");
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let outcome = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["install", exe] => xfer_integrate::install(Path::new(exe)).map(|()| say("installed")),
        ["uninstall"] => xfer_integrate::uninstall().map(|()| say("uninstalled")),
        ["status", exe] => {
            for hook in xfer_integrate::status(Path::new(exe)) {
                say(&format!(
                    "{:<4} {:<34} {}",
                    if hook.installed { "yes" } else { "no" },
                    hook.name,
                    hook.detail
                ));
            }
            Ok(())
        }
        ["clipboard"] => xfer_integrate::clipboard_files().map(|(op, paths)| {
            say(&format!("{op:?}"));
            for path in paths {
                say(&path.display().to_string());
            }
        }),
        _ => {
            say(
                "usage: hooks_cli install <xfer path> | uninstall | status <xfer path> | clipboard",
            );
            return ExitCode::from(2);
        }
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "error: {error}");
            ExitCode::FAILURE
        }
    }
}
