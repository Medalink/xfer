//! Runs install, status and uninstall against a redirected `HKEY_CURRENT_USER` and dumps the registry between steps.
//!
//! The probe points this process's `HKCU` at the scratch key `HKCU\Software\XferHooksScratch` with
//! `RegOverridePredefKey`, so the code under test uses the real registry API and Explorer never sees an entry that
//! points at a scratch DLL. Child processes (`reg query`) see the real `HKCU` and print the redirected tree.
//!
//! Usage: `win_registry_probe <dir that holds xfer.exe and xfer_shell.dll>`

#[cfg(windows)]
mod probe {
    use std::io::Write;
    use std::path::Path;
    use std::process::Command;

    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, RegCloseKey, RegCreateKeyExW,
        RegDeleteTreeW, RegOverridePredefKey,
    };
    use windows::core::{PCWSTR, w};

    macro_rules! say {
        ($($arg:tt)*) => {{
            let _ = writeln!(std::io::stdout(), $($arg)*);
        }};
    }

    fn dump(label: &str) {
        let output = Command::new("reg")
            .args(["query", r"HKCU\Software\XferHooksScratch", "/s"])
            .output();
        let text = output.map_or_else(
            |error| error.to_string(),
            |out| String::from_utf8_lossy(&out.stdout).into_owned(),
        );
        say!(
            "--- {label}: reg query HKCU\\Software\\XferHooksScratch /s ---\n{}",
            text.trim_end()
        );
    }

    fn show_status(label: &str, exe: &Path) {
        say!("--- {label}: status ---");
        for hook in xfer_integrate::status(exe) {
            say!(
                "{:<5} {:<36} {}",
                if hook.installed { "yes" } else { "no" },
                hook.name,
                hook.detail
            );
        }
    }

    pub(crate) fn run(dir: &Path) -> Result<(), String> {
        let exe = dir.join("xfer.exe");
        let dll = dir.join("xfer_shell.dll");
        let parked = dir.join("xfer_shell.dll.parked");
        std::fs::rename(&dll, &parked).map_err(|error| format!("park the DLL: {error}"))?;

        let mut scratch = HKEY::default();
        // SAFETY: the key name is a static NUL-terminated string and `scratch` receives the opened key.
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                w!(r"Software\XferHooksScratch"),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut scratch,
                None,
            )
        }
        .ok()
        .map_err(|error| format!("create scratch key: {error}"))?;
        // SAFETY: `scratch` is an open key; the override lasts until it is cleared below.
        unsafe { RegOverridePredefKey(HKEY_CURRENT_USER, Some(scratch)) }
            .ok()
            .map_err(|error| format!("override HKCU: {error}"))?;

        let outcome = (|| {
            show_status("before install", &exe);
            say!("--- install without xfer_shell.dll beside xfer.exe ---");
            say!(
                "install -> {:?}",
                xfer_integrate::install(&exe).map_err(|error| error.to_string())
            );
            dump("after the refused install");
            std::fs::rename(&parked, &dll).map_err(|error| format!("restore the DLL: {error}"))?;

            say!("--- install ---");
            xfer_integrate::install(&exe).map_err(|error| error.to_string())?;
            dump("after install");
            show_status("after install", &exe);
            let first = Command::new("reg")
                .args(["query", r"HKCU\Software\XferHooksScratch", "/s"])
                .output()
                .map_err(|e| e.to_string())?;
            xfer_integrate::install(&exe).map_err(|error| error.to_string())?;
            let second = Command::new("reg")
                .args(["query", r"HKCU\Software\XferHooksScratch", "/s"])
                .output()
                .map_err(|e| e.to_string())?;
            say!(
                "second install changed the registry: {}",
                first.stdout != second.stdout
            );

            say!("--- uninstall ---");
            xfer_integrate::uninstall().map_err(|error| error.to_string())?;
            dump("after uninstall");
            show_status("after uninstall", &exe);
            xfer_integrate::uninstall().map_err(|error| format!("second uninstall: {error}"))?;
            say!("second uninstall: ok");
            Ok::<(), String>(())
        })();

        // SAFETY: clearing the override first, then deleting the scratch tree through the real HKCU.
        unsafe {
            let _ = RegOverridePredefKey(HKEY_CURRENT_USER, None);
            let _ = RegCloseKey(scratch);
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, w!(r"Software\XferHooksScratch"));
        }
        if parked.exists() {
            let _ = std::fs::rename(&parked, &dll);
        }
        outcome
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    let Some(dir) = std::env::args_os().nth(1) else {
        let _ =
            std::io::Write::write_all(&mut std::io::stderr(), b"usage: win_registry_probe <dir>\n");
        return std::process::ExitCode::from(2);
    };
    match probe::run(std::path::Path::new(&dir)) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            let _ = std::io::Write::write_all(
                &mut std::io::stderr(),
                format!("probe failed: {error}\n").as_bytes(),
            );
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() {}
