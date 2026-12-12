//! Minimal client for the Codex app-server daemon's control socket.
//!
//! A terminal Codex session runs its threads inside the shared daemon
//! (`codex app-server --listen unix://`), which speaks JSON-RPC over a
//! WebSocket on `~/.codex/app-server-control/app-server-control.sock`. Any
//! client that joins a thread there can start or steer a turn, and the
//! terminal shows that turn exactly like one typed at its prompt.

#![cfg(unix)]

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const CALL_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_FRAME: u64 = 16 * 1024 * 1024;

fn control_socket() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".codex")))
        .unwrap_or_default()
        .join("app-server-control")
        .join("app-server-control.sock")
}

pub fn daemon_available() -> bool {
    control_socket().exists()
}

struct Connection {
    stream: UnixStream,
    buffer: Vec<u8>,
    next_id: u64,
}

impl Connection {
    fn open() -> Result<Self, String> {
        let path = control_socket();
        crate::agents::own_socket(&path)?;
        let mut stream = UnixStream::connect(&path).map_err(|error| {
            format!(
                "Codex's app-server daemon is not reachable ({}): {error}",
                path.display()
            )
        })?;
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .map_err(|error| error.to_string())?;
        let key = base64(&random_bytes::<16>());
        let request = format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|error| error.to_string())?;
        let mut connection = Self {
            stream,
            buffer: Vec::new(),
            next_id: 1,
        };
        let deadline = Instant::now() + CALL_TIMEOUT;
        let header_end = loop {
            if let Some(end) = connection.buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                break end;
            }
            connection.fill(deadline)?;
        };
        let header = String::from_utf8_lossy(&connection.buffer[..header_end]).to_string();
        connection.buffer.drain(..header_end + 4);
        if !header.starts_with("HTTP/1.1 101") {
            return Err(format!(
                "Codex's daemon refused the connection: {}",
                header.lines().next().unwrap_or_default()
            ));
        }
        connection.call(
            "initialize",
            json!({ "clientInfo": { "name": "consilium", "title": "Consilium", "version": env!("CARGO_PKG_VERSION") } }),
        )?;
        connection.send(&json!({ "method": "initialized" }))?;
        Ok(connection)
    }

    fn fill(&mut self, deadline: Instant) -> Result<(), String> {
        let mut chunk = [0u8; 64 * 1024];
        loop {
            if Instant::now() > deadline {
                return Err("Codex's daemon did not answer in time.".to_string());
            }
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err("Codex's daemon closed the connection.".to_string()),
                Ok(read) => {
                    self.buffer.extend_from_slice(&chunk[..read]);
                    return Ok(());
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
    }

    fn take(&mut self, count: usize, deadline: Instant) -> Result<Vec<u8>, String> {
        while self.buffer.len() < count {
            self.fill(deadline)?;
        }
        Ok(self.buffer.drain(..count).collect())
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mut frame = vec![0x80 | opcode];
        let length = payload.len();
        if length < 126 {
            frame.push(0x80 | length as u8);
        } else if length < 65_536 {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(length as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(length as u64).to_be_bytes());
        }
        let mask = random_bytes::<4>();
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(i, byte)| byte ^ mask[i % 4]),
        );
        self.stream
            .write_all(&frame)
            .map_err(|error| error.to_string())
    }

    fn send(&mut self, message: &Value) -> Result<(), String> {
        self.send_frame(0x1, message.to_string().as_bytes())
    }

    /// Reads the next complete text message, answering pings on the way.
    fn receive(&mut self, deadline: Instant) -> Result<Value, String> {
        let mut message = Vec::new();
        loop {
            let head = self.take(2, deadline)?;
            let (fin, opcode) = (head[0] & 0x80 != 0, head[0] & 0x0f);
            let masked = head[1] & 0x80 != 0;
            let mut length = u64::from(head[1] & 0x7f);
            if length == 126 {
                let bytes = self.take(2, deadline)?;
                length = u64::from(u16::from_be_bytes([bytes[0], bytes[1]]));
            } else if length == 127 {
                let bytes = self.take(8, deadline)?;
                length = u64::from_be_bytes(bytes.try_into().expect("eight bytes"));
            }
            // A message may come in many frames; the cap holds for the whole.
            if length.saturating_add(message.len() as u64) > MAX_FRAME {
                return Err("Codex's daemon sent an oversized message.".to_string());
            }
            let mask = if masked {
                Some(self.take(4, deadline)?)
            } else {
                None
            };
            let mut payload = self.take(length as usize, deadline)?;
            if let Some(mask) = mask {
                for (i, byte) in payload.iter_mut().enumerate() {
                    *byte ^= mask[i % 4];
                }
            }
            match opcode {
                0x8 => return Err("Codex's daemon closed the connection.".to_string()),
                0x9 => self.send_frame(0xA, &payload)?,
                0xA => {}
                0x0..=0x2 => {
                    message.extend_from_slice(&payload);
                    if fin {
                        return serde_json::from_slice(&message).map_err(|error| {
                            format!("Codex's daemon sent unreadable JSON: {error}")
                        });
                    }
                }
                _ => {}
            }
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({ "id": id, "method": method, "params": params }))?;
        let deadline = Instant::now() + CALL_TIMEOUT;
        loop {
            let message = self.receive(deadline)?;
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue; // notifications for this or other threads
            }
            if let Some(error) = message.get("error") {
                let text = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                return Err(format!("Codex: {text}"));
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.send_frame(0x8, &[]);
    }
}

/// Joins `thread_id` and returns the id of its running turn, if any.
fn join(connection: &mut Connection, thread_id: &str) -> Result<Option<String>, String> {
    let resumed = connection.call(
        "thread/resume",
        json!({ "threadId": thread_id, "excludeTurns": true }),
    )?;
    if resumed
        .pointer("/thread/canAcceptDirectInput")
        .and_then(Value::as_bool)
        == Some(false)
    {
        return Err(
            "This Codex thread does not accept direct input (its parent agent drives it)."
                .to_string(),
        );
    }
    let active = resumed
        .pointer("/thread/status/type")
        .and_then(Value::as_str)
        == Some("active");
    if !active {
        return Ok(None);
    }
    let turns = connection.call(
        "thread/turns/list",
        json!({ "threadId": thread_id, "limit": 3 }),
    )?;
    Ok(turns
        .get("data")
        .and_then(Value::as_array)
        .and_then(|turns| {
            turns
                .iter()
                .find(|turn| turn.get("status").and_then(Value::as_str) == Some("inProgress"))
        })
        .and_then(|turn| turn.get("id").and_then(Value::as_str))
        .map(str::to_string))
}

/// Sends a user message to a Codex thread: a new turn when it is idle, or a
/// steer of the running turn when it is busy.
pub fn send_to_thread(thread_id: &str, text: &str) -> Result<String, String> {
    let mut connection = Connection::open()?;
    let input = json!([{ "type": "text", "text": text }]);
    match join(&mut connection, thread_id)? {
        Some(turn_id) => {
            connection.call(
                "turn/steer",
                json!({ "threadId": thread_id, "expectedTurnId": turn_id, "input": input }),
            )?;
            Ok("Added to Codex's running turn.".to_string())
        }
        None => {
            connection.call(
                "turn/start",
                json!({ "threadId": thread_id, "input": input }),
            )?;
            Ok("Sent to Codex; it shows in its terminal too.".to_string())
        }
    }
}

pub fn interrupt_thread(thread_id: &str) -> Result<String, String> {
    let mut connection = Connection::open()?;
    match join(&mut connection, thread_id)? {
        Some(turn_id) => {
            connection.call(
                "turn/interrupt",
                json!({ "threadId": thread_id, "turnId": turn_id }),
            )?;
            Ok("Interrupted Codex's running turn.".to_string())
        }
        None => Ok("Codex is not running a turn.".to_string()),
    }
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .is_err()
    {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
            .to_le_bytes();
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = seed[i % seed.len()];
        }
    }
    bytes
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard_alphabet() {
        assert_eq!(base64(b"the sample nonce"), "dGhlIHNhbXBsZSBub25jZQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
    }

    /// Sends a real message to the Codex thread named by
    /// CONSILIUM_TEST_CODEX_THREAD. Point it only at a throwaway thread.
    #[test]
    #[ignore]
    fn live_send_to_thread() {
        let thread =
            std::env::var("CONSILIUM_TEST_CODEX_THREAD").expect("set CONSILIUM_TEST_CODEX_THREAD");
        let result = send_to_thread(
            &thread,
            "Reply with exactly the word RUST and nothing else.",
        );
        println!("{result:?}");
        assert!(result.is_ok());
    }
}
