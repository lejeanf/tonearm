//! One connection to MPD: connect, greeting, password, commands, command lists and `idle`.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::time::timeout;

use super::protocol::{
    ACK_PASSWORD, ACK_PERMISSION, AckError, Line, MAX_LINE, ProtoError, Response, ResponseBuilder,
    Step, Subsystem, parse_greeting, parse_idle, parse_line, quote,
};
use crate::secrets::Secret;

/// Connecting, the greeting and each line of a reply must arrive within this.
pub const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// While idle, a silent connection is probed this often (`noidle`), so a wedged MPD is noticed.
pub const IDLE_PROBE: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum MpdError {
    Io(std::io::Error),
    Timeout,
    /// MPD closed the connection.
    Closed,
    Proto(ProtoError),
    /// MPD answered `ACK`: the command failed, the connection is fine.
    Ack(AckError),
    /// The password was refused, or the connection lacks a permission.
    Auth(String),
    /// This build has no such transport (a unix socket on a non-unix system).
    Unsupported(&'static str),
}

impl MpdError {
    /// The connection is still usable after this error.
    pub fn is_command_failure(&self) -> bool {
        matches!(self, Self::Ack(_))
    }
}

impl fmt::Display for MpdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Timeout => f.write_str("MPD did not answer in time"),
            Self::Closed => f.write_str("MPD closed the connection"),
            Self::Proto(e) => write!(f, "{e}"),
            Self::Ack(a) => write!(f, "{a}"),
            Self::Auth(m) => write!(f, "{m}"),
            Self::Unsupported(w) => write!(f, "{w}"),
        }
    }
}

impl std::error::Error for MpdError {}

impl From<std::io::Error> for MpdError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<ProtoError> for MpdError {
    fn from(e: ProtoError) -> Self {
        Self::Proto(e)
    }
}

/// The largest binary chunk accepted from MPD (its `binarylimit` defaults to 8 KiB; clients may
/// raise it to at most a few MiB).
pub const MAX_BINARY_CHUNK: usize = 4 * 1024 * 1024;

/// One chunk of a binary reply (`albumart`, `readpicture`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryChunk {
    /// Size of the whole file.
    pub size: u64,
    pub data: Vec<u8>,
}

/// Where MPD listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// The normal case: MPD's unix socket.
    Unix(PathBuf),
    /// `host:port`. A test and development option; the installer never enables MPD's TCP.
    Tcp(String),
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unix(p) => write!(f, "{}", p.display()),
            Self::Tcp(a) => f.write_str(a),
        }
    }
}

type Reader = BufReader<Box<dyn AsyncRead + Send + Unpin>>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

pub struct Conn {
    reader: Reader,
    writer: Writer,
    version: (u32, u32, u32),
    line: Vec<u8>,
}

impl fmt::Debug for Conn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Conn")
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

impl Conn {
    /// Connect, check the greeting and send the password when there is one.
    pub async fn connect(endpoint: &Endpoint, password: Option<&Secret>) -> Result<Self, MpdError> {
        let (r, w): (Box<dyn AsyncRead + Send + Unpin>, Writer) = match endpoint {
            Endpoint::Tcp(addr) => {
                let tcp = timeout(IO_TIMEOUT, tokio::net::TcpStream::connect(addr))
                    .await
                    .map_err(|_| MpdError::Timeout)??;
                // Small commands and replies: do not wait to coalesce them.
                let _ = tcp.set_nodelay(true);
                let (r, w) = tcp.into_split();
                (Box::new(r), Box::new(w))
            }
            #[cfg(unix)]
            Endpoint::Unix(path) => {
                let unix = timeout(IO_TIMEOUT, tokio::net::UnixStream::connect(path))
                    .await
                    .map_err(|_| MpdError::Timeout)??;
                let (r, w) = unix.into_split();
                (Box::new(r), Box::new(w))
            }
            #[cfg(not(unix))]
            Endpoint::Unix(_) => {
                return Err(MpdError::Unsupported(
                    "unix sockets are not available on this system",
                ));
            }
        };
        let mut conn = Self {
            reader: BufReader::new(r),
            writer: w,
            version: (0, 0, 0),
            line: Vec::new(),
        };
        let greeting = conn.read_line(IO_TIMEOUT).await?;
        conn.version = parse_greeting(&greeting)?;
        if let Some(pw) = password {
            // The password is never part of an error message.
            let line = format!("password {}", quote(pw.expose())?);
            match conn.command(&line).await {
                Ok(_) => {}
                Err(MpdError::Ack(a)) if a.code == ACK_PASSWORD || a.code == ACK_PERMISSION => {
                    return Err(MpdError::Auth("MPD refused the password".into()));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(conn)
    }

    pub fn version(&self) -> (u32, u32, u32) {
        self.version
    }

    /// One line without its `\n`, at most [`MAX_LINE`] bytes, within `limit`.
    async fn read_line(&mut self, limit: Duration) -> Result<Vec<u8>, MpdError> {
        self.line.clear();
        let mut total = 0usize;
        loop {
            let chunk = timeout(limit, self.reader.fill_buf())
                .await
                .map_err(|_| MpdError::Timeout)??;
            if chunk.is_empty() {
                return Err(MpdError::Closed);
            }
            match chunk.iter().position(|&b| b == b'\n') {
                Some(i) => {
                    total += i;
                    if total > MAX_LINE {
                        return Err(ProtoError::LineTooLong.into());
                    }
                    self.line.extend_from_slice(&chunk[..i]);
                    self.reader.consume(i + 1);
                    return Ok(std::mem::take(&mut self.line));
                }
                None => {
                    let n = chunk.len();
                    total += n;
                    if total > MAX_LINE {
                        return Err(ProtoError::LineTooLong.into());
                    }
                    self.line.extend_from_slice(chunk);
                    self.reader.consume(n);
                }
            }
        }
    }

    async fn send(&mut self, text: &str) -> Result<(), MpdError> {
        timeout(IO_TIMEOUT, async {
            self.writer.write_all(text.as_bytes()).await?;
            self.writer.flush().await
        })
        .await
        .map_err(|_| MpdError::Timeout)??;
        Ok(())
    }

    /// Read until `OK` or `ACK`. `list_OK` lines are collected into `parts`.
    async fn read_reply(
        &mut self,
        limit: Duration,
        parts: &mut Vec<Response>,
    ) -> Result<Response, MpdError> {
        let mut builder = ResponseBuilder::new();
        loop {
            let line = self.read_line(limit).await?;
            match builder.push_line(&line)? {
                Step::More => {}
                Step::ListOk(r) => parts.push(r),
                Step::Done(r) => return Ok(r),
                Step::Failed(a) => return Err(MpdError::Ack(a)),
            }
        }
    }

    /// Send one command line (already quoted) and read its reply.
    pub async fn command(&mut self, line: &str) -> Result<Response, MpdError> {
        debug_assert!(!line.contains('\n'));
        self.send(&format!("{line}\n")).await?;
        let mut parts = Vec::new();
        let r = self.read_reply(IO_TIMEOUT, &mut parts).await?;
        if parts.is_empty() {
            Ok(r)
        } else {
            Err(ProtoError::Unexpected("list_OK outside a command list".into()).into())
        }
    }

    /// A command whose reply carries binary data (`albumart URI OFFSET`, `readpicture URI
    /// OFFSET`): `size: N` (and other pairs), `binary: M`, M raw bytes, a newline and `OK`.
    /// `None` when MPD answers `OK` without data (`readpicture` of a file without a picture).
    pub async fn binary_command(&mut self, line: &str) -> Result<Option<BinaryChunk>, MpdError> {
        debug_assert!(!line.contains('\n'));
        self.send(&format!("{line}\n")).await?;
        let mut size: Option<u64> = None;
        loop {
            let raw = self.read_line(IO_TIMEOUT).await?;
            if let Some(n) = raw.strip_prefix(b"binary: ") {
                let n: usize = std::str::from_utf8(n)
                    .ok()
                    .and_then(|t| t.parse().ok())
                    .ok_or_else(|| ProtoError::BadValue {
                        key: "binary",
                        value: String::from_utf8_lossy(n).into_owned(),
                    })?;
                if n > MAX_BINARY_CHUNK {
                    return Err(ProtoError::ResponseTooLarge.into());
                }
                let mut data = vec![0u8; n];
                timeout(IO_TIMEOUT, self.reader.read_exact(&mut data))
                    .await
                    .map_err(|_| MpdError::Timeout)??;
                // The data ends with a newline of its own, then `OK`.
                let end = self.read_line(IO_TIMEOUT).await?;
                if !end.is_empty() {
                    return Err(ProtoError::Unexpected("binary data too long".into()).into());
                }
                let ok = self.read_line(IO_TIMEOUT).await?;
                return match parse_line(&ok)? {
                    Line::Ok => Ok(Some(BinaryChunk {
                        size: size.unwrap_or(n as u64),
                        data,
                    })),
                    _ => Err(ProtoError::Unexpected("no OK after binary data".into()).into()),
                };
            }
            match parse_line(&raw)? {
                Line::Ok => return Ok(None),
                Line::Ack(a) => return Err(MpdError::Ack(a)),
                Line::ListOk => {
                    return Err(
                        ProtoError::Unexpected("list_OK outside a command list".into()).into(),
                    );
                }
                Line::Pair(k, v) => {
                    if k == "size" {
                        size = Some(v.parse().map_err(|_| ProtoError::BadValue {
                            key: "size",
                            value: v.to_owned(),
                        })?);
                    }
                }
            }
        }
    }

    /// Run several commands atomically (MPD handles a list without serving anyone else in
    /// between): one reply per command, in order. The first failing command fails the list.
    pub async fn command_list(&mut self, lines: &[&str]) -> Result<Vec<Response>, MpdError> {
        let mut text = String::from("command_list_ok_begin\n");
        for l in lines {
            debug_assert!(!l.contains('\n'));
            text.push_str(l);
            text.push('\n');
        }
        text.push_str("command_list_end\n");
        self.send(&text).await?;
        let mut parts = Vec::new();
        let last = self.read_reply(IO_TIMEOUT, &mut parts).await?;
        // With `command_list_ok_begin` every command ends in `list_OK`; the final `OK` carries
        // nothing.
        if !last.pairs.is_empty() || parts.len() != lines.len() {
            return Err(ProtoError::Unexpected("command list reply does not match".into()).into());
        }
        Ok(parts)
    }

    /// Wait for a change (`idle`). Returns the changed subsystems; an empty list means the
    /// periodic probe found nothing. Errors mean the connection is lost.
    pub async fn idle(&mut self) -> Result<Vec<Subsystem>, MpdError> {
        self.send("idle\n").await?;
        let mut parts = Vec::new();
        // Wait for the first byte without consuming anything: cancel-safe, so the probe can
        // interrupt it.
        let ready = match timeout(IDLE_PROBE, self.reader.fill_buf()).await {
            Ok(Ok([])) => return Err(MpdError::Closed),
            Ok(Ok(_)) => true,
            Ok(Err(e)) => return Err(e.into()),
            Err(_) => false,
        };
        if !ready {
            // Quiet for a while: leave idle mode (and learn whether MPD is still there).
            self.send("noidle\n").await?;
        }
        let r = self.read_reply(IO_TIMEOUT, &mut parts).await?;
        Ok(parse_idle(&r)?)
    }
}
