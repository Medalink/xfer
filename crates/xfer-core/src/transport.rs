use std::io;
use std::path::Path;

use interprocess::local_socket::Name;

#[cfg(windows)]
pub fn socket_name(data_dir: &Path) -> io::Result<Name<'static>> {
    use interprocess::local_socket::{GenericNamespaced, ToNsName};

    let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".to_owned());
    let user: String = user
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    let name = if std::env::var_os(crate::paths::DATA_DIR_ENV).is_some() {
        let tag = xxhash_rust::xxh3::xxh3_64(data_dir.to_string_lossy().to_lowercase().as_bytes());
        format!("xfer-{user}-{tag:016x}")
    } else {
        format!("xfer-{user}")
    };
    name.to_ns_name::<GenericNamespaced>()
}

#[cfg(unix)]
pub fn socket_name(data_dir: &Path) -> io::Result<Name<'static>> {
    use interprocess::local_socket::{GenericFilePath, ToFsName};

    data_dir.join("xfer.sock").to_fs_name::<GenericFilePath>()
}

/// One side of a split connection: both sides share the stream, reads and writes go through `&Stream`.
pub struct Half(std::sync::Arc<interprocess::local_socket::Stream>);

impl io::Read for Half {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::Read::read(&mut &*self.0, buf)
    }
}

impl io::Write for Half {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        io::Write::write(&mut &*self.0, buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        io::Write::flush(&mut &*self.0)
    }
}

pub fn split(stream: interprocess::local_socket::Stream) -> (Half, Half) {
    let shared = std::sync::Arc::new(stream);
    (Half(std::sync::Arc::clone(&shared)), Half(shared))
}
