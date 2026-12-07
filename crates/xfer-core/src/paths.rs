use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const DATA_DIR_ENV: &str = "XFER_DATA_DIR";

/// Where the journal, lock, socket and log live. `XFER_DATA_DIR` replaces the default location.
pub fn data_dir() -> io::Result<PathBuf> {
    if let Some(dir) = std::env::var_os(DATA_DIR_ENV).filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    default_data_dir()
}

#[cfg(windows)]
fn default_data_dir() -> io::Result<PathBuf> {
    env_dir("LOCALAPPDATA").map(|p| p.join("xfer"))
}

#[cfg(target_os = "macos")]
fn default_data_dir() -> io::Result<PathBuf> {
    env_dir("HOME").map(|p| p.join("Library").join("Application Support").join("xfer"))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn default_data_dir() -> io::Result<PathBuf> {
    match env_dir("XDG_DATA_HOME") {
        Ok(dir) => Ok(dir.join("xfer")),
        Err(_) => env_dir("HOME").map(|p| p.join(".local").join("share").join("xfer")),
    }
}

fn env_dir(name: &str) -> io::Result<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{name} is not set")))
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The path as the journal stores it: raw bytes on Unix, little-endian UTF-16 units on Windows.
pub fn encode_path(path: &Path) -> Vec<u8> {
    encode_os(path.as_os_str())
}

pub fn decode_path(bytes: &[u8]) -> PathBuf {
    PathBuf::from(decode_os(bytes))
}

#[cfg(unix)]
fn encode_os(text: &std::ffi::OsStr) -> Vec<u8> {
    std::os::unix::ffi::OsStrExt::as_bytes(text).to_vec()
}

#[cfg(unix)]
fn decode_os(bytes: &[u8]) -> OsString {
    std::os::unix::ffi::OsStringExt::from_vec(bytes.to_vec())
}

#[cfg(windows)]
fn encode_os(text: &std::ffi::OsStr) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2);
    for unit in std::os::windows::ffi::OsStrExt::encode_wide(text) {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

#[cfg(windows)]
fn decode_os(bytes: &[u8]) -> OsString {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    std::os::windows::ffi::OsStringExt::from_wide(&units)
}

#[derive(Serialize)]
#[serde(untagged)]
enum WireRef<'a> {
    Text(&'a str),
    Bytes { bytes: String },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireOwned {
    Text(String),
    Bytes { bytes: String },
}

fn to_wire(path: &Path) -> WireRef<'_> {
    match path.to_str() {
        Some(text) => WireRef::Text(text),
        None => WireRef::Bytes {
            bytes: STANDARD.encode(encode_path(path)),
        },
    }
}

fn from_wire<E: serde::de::Error>(wire: WireOwned) -> Result<PathBuf, E> {
    match wire {
        WireOwned::Text(text) => Ok(PathBuf::from(text)),
        WireOwned::Bytes { bytes } => STANDARD
            .decode(bytes)
            .map(|raw| decode_path(&raw))
            .map_err(E::custom),
    }
}

/// `#[serde(with = "wire_path")]` for one path: a string, or `{ "bytes": base64 }` when not valid Unicode.
pub mod wire_path {
    use super::{Path, PathBuf, WireOwned, from_wire, to_wire};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        to_wire(path).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        from_wire(WireOwned::deserialize(deserializer)?)
    }
}

/// `#[serde(with = "wire_paths")]` for a list of paths.
pub mod wire_paths {
    use super::{PathBuf, WireOwned, from_wire, to_wire};
    use serde::ser::SerializeSeq;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(paths: &[PathBuf], serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(paths.len()))?;
        for path in paths {
            seq.serialize_element(&to_wire(path))?;
        }
        seq.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<PathBuf>, D::Error> {
        Vec::<WireOwned>::deserialize(deserializer)?
            .into_iter()
            .map(from_wire)
            .collect()
    }
}

pub fn serialize_path<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    to_wire(path).serialize(serializer)
}

pub fn deserialize_path<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
    from_wire(WireOwned::deserialize(deserializer)?)
}

/// The directory name a source root gets under the destination.
pub fn root_name(path: &Path) -> OsString {
    if let Some(name) = path.file_name() {
        return name.to_os_string();
    }
    let text = path.to_string_lossy();
    let cleaned: String = text
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    OsString::from(if cleaned.is_empty() {
        "root".to_owned()
    } else {
        cleaned
    })
}

pub fn part_path(dest: &Path, item: i64) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(dest.file_name().unwrap_or_default());
    name.push(format!(".xfer-{item}"));
    dest.with_file_name(name)
}
