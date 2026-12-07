use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command as Process, Stdio};
use std::time::{Duration, Instant};

use interprocess::local_socket::Stream;
use interprocess::local_socket::traits::Stream as _;

use crate::paths::data_dir;
use crate::protocol::{Command, Event, Reply, Request, Response, ServerLine};
use crate::transport::{Half, socket_name, split};

const SPAWN_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum ClientError {
    Unreachable(String),
    Io(std::io::Error),
    Protocol(String),
    Server(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Unreachable(why) => write!(f, "the xfer daemon is not reachable: {why}"),
            ClientError::Io(err) => write!(f, "connection to the xfer daemon failed: {err}"),
            ClientError::Protocol(why) => {
                write!(f, "unexpected answer from the xfer daemon: {why}")
            }
            ClientError::Server(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<std::io::Error> for ClientError {
    fn from(err: std::io::Error) -> ClientError {
        ClientError::Io(err)
    }
}

/// One connection to the daemon. Requests run one at a time; `subscribe` turns the connection into an event stream.
pub struct Client {
    reader: BufReader<Half>,
    sender: Half,
    next_id: u64,
    daemon_version: String,
}

fn connect_once() -> Result<Stream, ClientError> {
    let dir = data_dir().map_err(|e| ClientError::Unreachable(e.to_string()))?;
    let name = socket_name(&dir).map_err(|e| ClientError::Unreachable(e.to_string()))?;
    Stream::connect(name).map_err(|e| ClientError::Unreachable(e.to_string()))
}

#[cfg(windows)]
fn detach(process: &mut Process, breakaway: bool) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let mut flags = CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    if breakaway {
        flags |= CREATE_BREAKAWAY_FROM_JOB;
    }
    process.creation_flags(flags);
}

#[cfg(unix)]
fn detach(process: &mut Process, _breakaway: bool) {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe and touches no memory of the forked child.
    unsafe {
        process.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
}

#[cfg(windows)]
fn keep_std_handles_private() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle returns a handle of this process or an invalid value that the next call rejects.
        let handle = unsafe { GetStdHandle(which) };
        // SAFETY: clearing the inherit flag on a handle value changes nothing else about it.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

#[cfg(unix)]
fn keep_std_handles_private() {}

fn spawn_daemon(exe: &Path) -> Result<(), ClientError> {
    keep_std_handles_private();
    for breakaway in [true, false] {
        let mut process = Process::new(exe);
        process
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        detach(&mut process, breakaway);
        match process.spawn() {
            Ok(_) => return Ok(()),
            Err(err) if !breakaway => {
                return Err(ClientError::Unreachable(format!(
                    "cannot start {}: {err}",
                    exe.display()
                )));
            }
            Err(_) => {}
        }
    }
    Ok(())
}

impl Client {
    /// Connects to a running daemon without starting one.
    pub fn connect() -> Result<Client, ClientError> {
        Client::handshake(connect_once()?)
    }

    /// Connects, starting `exe serve` detached and windowless first when no daemon answers.
    pub fn connect_or_spawn(exe: &Path) -> Result<Client, ClientError> {
        if let Ok(stream) = connect_once() {
            return Client::handshake(stream);
        }
        spawn_daemon(exe)?;
        let started = Instant::now();
        loop {
            match connect_once() {
                Ok(stream) => return Client::handshake(stream),
                Err(err) if started.elapsed() >= SPAWN_WAIT => return Err(err),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    fn handshake(stream: Stream) -> Result<Client, ClientError> {
        let (recv, sender) = split(stream);
        let mut client = Client {
            reader: BufReader::new(recv),
            sender,
            next_id: 1,
            daemon_version: String::new(),
        };
        let reply = client.request(Command::Hello {
            client: "xfer".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        })?;
        if let Reply::Hello { version } = reply {
            client.daemon_version = version;
        }
        Ok(client)
    }

    pub fn daemon_version(&self) -> &str {
        &self.daemon_version
    }

    fn send(&mut self, cmd: Command) -> Result<u64, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let line = serde_json::to_string(&Request { id, cmd })
            .map_err(|e| ClientError::Protocol(e.to_string()))?;
        self.sender.write_all(line.as_bytes())?;
        self.sender.write_all(b"\n")?;
        self.sender.flush()?;
        Ok(id)
    }

    fn read_line(&mut self) -> Result<ServerLine, ClientError> {
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Err(ClientError::Unreachable(
                "the daemon closed the connection".into(),
            ));
        }
        serde_json::from_str(line.trim()).map_err(|e| ClientError::Protocol(e.to_string()))
    }

    /// Sends one command and waits for its answer. Events that arrive meanwhile are dropped.
    pub fn request(&mut self, cmd: Command) -> Result<Reply, ClientError> {
        let id = self.send(cmd)?;
        loop {
            match self.read_line()? {
                ServerLine::Event(_) => {}
                ServerLine::Response(Response::Ok { id: got, result }) if got == id => {
                    return Ok(result);
                }
                ServerLine::Response(Response::Err { id: got, error }) if got == id || got == 0 => {
                    return Err(ClientError::Server(error));
                }
                ServerLine::Response(_) => {}
            }
        }
    }

    /// Consumes the connection and returns the daemon's events as a blocking iterator that ends when the daemon closes it.
    pub fn subscribe(mut self) -> Result<Events, ClientError> {
        self.request(Command::Subscribe)?;
        Ok(Events { client: self })
    }
}

pub struct Events {
    client: Client,
}

impl Iterator for Events {
    type Item = Result<Event, ClientError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            return match self.client.read_line() {
                Ok(ServerLine::Event(line)) => Some(Ok(line.event)),
                Ok(ServerLine::Response(_)) => continue,
                Err(ClientError::Unreachable(_)) => None,
                Err(err) => Some(Err(err)),
            };
        }
    }
}
