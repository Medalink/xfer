use std::io::Write;

fn main() -> std::io::Result<()> {
    writeln!(std::io::stdout(), "Xfer {}", env!("CARGO_PKG_VERSION"))
}
