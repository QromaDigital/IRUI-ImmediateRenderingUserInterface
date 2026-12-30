//! Loopback TCP client for the IRUI automation protocol (`IRUI_AUTOMATION=1`).
//!
//! Shared by both the `irui` CLI (`inspect --attach`, `tree --attach`,
//! `screenshot --attach`) and the `irui mcp` stdio server.

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const READ_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

fn time_left(deadline: Instant) -> Result<Duration, String> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|remaining| !remaining.is_zero())
        .ok_or_else(|| "timed out waiting for the attached app".into())
}

/// A running IRUI app reached over its loopback automation endpoint.
pub(super) struct Remote {
    pub(super) addr: SocketAddr,
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl Remote {
    pub(super) fn connect(addr: &str) -> Result<Self, String> {
        let addrs: Vec<SocketAddr> = addr
            .to_socket_addrs()
            .map_err(|e| format!("cannot resolve {addr:?}: {e}"))?
            .filter(|a| a.ip().is_loopback())
            .collect();
        let stream = TcpStream::connect_timeout(
            addrs
                .first()
                .ok_or("attach only connects to loopback addresses, e.g. 127.0.0.1:PORT")?,
            Duration::from_secs(5),
        )
        .map_err(|e| format!("cannot connect to {addr}: {e}"))?;
        stream
            .set_read_timeout(Some(READ_TIMEOUT))
            .map_err(|e| e.to_string())?;
        let addr = stream.peer_addr().map_err(|e| e.to_string())?;
        let writer = stream.try_clone().map_err(|e| e.to_string())?;
        Ok(Self {
            addr,
            reader: BufReader::new(stream),
            writer,
        })
    }

    pub(super) fn request(&mut self, req: &Value) -> Result<Value, String> {
        self.exchange(req, None)
    }

    /// A failed timed request leaves the stream out of sync. The caller must
    /// close it so later requests cannot consume a delayed reply.
    pub(super) fn request_before(
        &mut self,
        req: &Value,
        deadline: Instant,
    ) -> Result<Value, String> {
        let response = self.exchange(req, Some(deadline))?;
        self.writer
            .set_write_timeout(None)
            .map_err(|e| e.to_string())?;
        self.reader
            .get_ref()
            .set_read_timeout(Some(READ_TIMEOUT))
            .map_err(|e| e.to_string())?;
        Ok(response)
    }

    fn exchange(&mut self, req: &Value, deadline: Option<Instant>) -> Result<Value, String> {
        let mut line = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        line.push(b'\n');
        if let Some(deadline) = deadline {
            self.writer
                .set_write_timeout(Some(time_left(deadline)?))
                .map_err(|e| e.to_string())?;
        }
        self.writer
            .write_all(&line)
            .map_err(|e| format!("app connection lost: {e}"))?;
        let mut buf = Vec::new();
        if let Some(deadline) = deadline {
            loop {
                self.reader
                    .get_ref()
                    .set_read_timeout(Some(time_left(deadline)?))
                    .map_err(|e| e.to_string())?;
                let chunk = self
                    .reader
                    .fill_buf()
                    .map_err(|e| format!("app did not answer: {e}"))?;
                if chunk.is_empty() {
                    return Err("the app closed the automation connection".into());
                }
                let newline = chunk.iter().position(|byte| *byte == b'\n');
                let consumed = newline.map_or(chunk.len(), |index| index + 1);
                if buf.len().saturating_add(consumed) > MAX_RESPONSE_BYTES {
                    return Err("automation response exceeded maximum size".into());
                }
                buf.extend_from_slice(&chunk[..consumed]);
                self.reader.consume(consumed);
                if newline.is_some() {
                    break;
                }
            }
        } else if self
            .reader
            .read_until(b'\n', &mut buf)
            .map_err(|e| format!("app did not answer: {e}"))?
            == 0
        {
            return Err("the app closed the automation connection".into());
        }
        serde_json::from_slice(&buf).map_err(|e| format!("bad reply from app: {e}"))
    }

    pub(super) fn command(&mut self, req: &Value) -> Result<Value, String> {
        let reply = self.request(req)?;
        if reply["ok"] == true {
            Ok(reply)
        } else {
            Err(reply["error"]
                .as_str()
                .unwrap_or("request failed")
                .to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn a_delayed_app_reply_cannot_extend_the_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let app = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            std::thread::sleep(Duration::from_millis(400));
            let _ = stream.write_all(b"{\"ok\":true}\n");
        });
        let mut remote = Remote::connect(&address.to_string()).unwrap();
        let deadline = Instant::now() + Duration::from_millis(40);
        assert!(remote
            .request_before(&serde_json::json!({"cmd":"tree"}), deadline)
            .is_err());
        drop(remote);
        app.join().unwrap();
    }
}
