//! Stands in for `xfer.exe` in the drag-drop harness: appends the raw command line, the parsed arguments and the list
//! file's contents to `argv.log` beside itself. It copies and moves nothing.

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use std::io::Write;

    use windows::Win32::System::Environment::GetCommandLineW;

    // SAFETY: GetCommandLineW returns the process-lifetime, NUL-terminated command line.
    let raw = unsafe { GetCommandLineW().to_string() }.unwrap_or_default();
    let args: Vec<String> = std::env::args().collect();
    let list = args
        .iter()
        .position(|arg| arg == "--list-file")
        .and_then(|at| args.get(at + 1))
        .map(|path| {
            std::fs::read_to_string(path).unwrap_or_else(|error| format!("<unreadable: {error}>"))
        })
        .unwrap_or_default();
    let log = std::env::current_exe()?.with_file_name("argv.log");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
    writeln!(file, "raw: {raw}")?;
    for (index, arg) in args.iter().enumerate() {
        writeln!(file, "argv[{index}]: {arg}")?;
    }
    writeln!(file, "list file:\n{list}---")
}

#[cfg(not(windows))]
fn main() {}
