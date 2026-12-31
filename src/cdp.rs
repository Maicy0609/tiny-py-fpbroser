//! A minimal Chrome `DevTools` Protocol client over a hand-rolled WebSocket.
//!
//! CDP needs exactly one thing from WebSocket: text messages, possibly
//! fragmented, on a loopback connection. Implementing that directly (RFC
//! 6455 client framing, masked sends, ping/pong) keeps the dependency list
//! at JSON + HTTPS instead of pulling in a WebSocket stack.

use crate::platform;
use serde_json::{Value, json};
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::time::{Duration, Instant};

const OP_CONTINUATION: u8 = 0x0;
const OP_TEXT: u8 = 0x1;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

fn base64(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// One client frame: FIN set, masked, as RFC 6455 requires of clients.
fn encode_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x80 | opcode);
    let len = payload.len();
    if len < 126 {
        frame.push(0x80 | u8::try_from(len).unwrap_or(125));
    } else if len <= 0xFFFF {
        frame.push(0x80 | 0x7E);
        frame.extend_from_slice(&u16::try_from(len).unwrap_or(u16::MAX).to_be_bytes());
    } else {
        frame.push(0x80 | 0x7F);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    frame
}

/// A parsed server frame: (fin, opcode, payload, bytes consumed).
fn decode_frame(buf: &[u8]) -> Option<(bool, u8, Vec<u8>, usize)> {
    if buf.len() < 2 {
        return None;
    }
    let fin = buf[0] & 0x80 != 0;
    let opcode = buf[0] & 0x0F;
    let masked = buf[1] & 0x80 != 0;
    let mut offset = 2;
    let len = match buf[1] & 0x7F {
        126 => {
            if buf.len() < offset + 2 {
                return None;
            }
            let len = u16::from_be_bytes([buf[offset], buf[offset + 1]]) as usize;
            offset += 2;
            len
        }
        127 => {
            if buf.len() < offset + 8 {
                return None;
            }
            let len = usize::try_from(u64::from_be_bytes(buf[offset..offset + 8].try_into().ok()?))
                .unwrap_or(usize::MAX);
            offset += 8;
            len
        }
        len => len as usize,
    };
    let mask = if masked {
        if buf.len() < offset + 4 {
            return None;
        }
        let mask = [
            buf[offset],
            buf[offset + 1],
            buf[offset + 2],
            buf[offset + 3],
        ];
        offset += 4;
        Some(mask)
    } else {
        None
    };
    if buf.len() < offset + len {
        return None;
    }
    let mut payload = buf[offset..offset + len].to_vec();
    if let Some(mask) = mask {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[i % 4];
        }
    }
    Some((fin, opcode, payload, offset + len))
}

struct Ws {
    stream: TcpStream,
    buffer: Vec<u8>,
    fragments: Vec<u8>,
}

impl Ws {
    fn connect(url: &str) -> crate::Res<Self> {
        // ws://127.0.0.1:<port>/devtools/browser/<id>
        let rest = url
            .strip_prefix("ws://")
            .ok_or_else(|| format!("unsupported DevTools URL: {url}"))?;
        let (authority, path) = rest
            .find('/')
            .map_or((rest, "/"), |i| (&rest[..i], &rest[i..]));
        let mut stream = TcpStream::connect(authority)
            .map_err(|exc| format!("could not connect to Chrome DevTools: {exc}"))?;
        stream.set_nodelay(true).ok();
        let mut key = [0u8; 16];
        platform::random_bytes(&mut key);
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {authority}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
            base64(&key)
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|exc| format!("DevTools handshake failed: {exc}"))?;
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            if let Some(pos) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            let n = stream
                .read(&mut chunk)
                .map_err(|exc| format!("DevTools handshake failed: {exc}"))?;
            if n == 0 {
                return Err("DevTools handshake failed: connection closed".to_owned());
            }
            buffer.extend_from_slice(&chunk[..n]);
            if buffer.len() > 64 * 1024 {
                return Err("DevTools handshake failed: oversized response".to_owned());
            }
        };
        let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
        if !head.starts_with("HTTP/1.1 101") {
            return Err(format!(
                "DevTools handshake failed: {}",
                head.lines().next().unwrap_or("")
            ));
        }
        buffer.drain(..header_end);
        Ok(Self {
            stream,
            buffer,
            fragments: Vec::new(),
        })
    }

    fn send_text(&mut self, text: &str) -> crate::Res<()> {
        let mut mask = [0u8; 4];
        platform::random_bytes(&mut mask);
        self.stream
            .write_all(&encode_frame(OP_TEXT, text.as_bytes(), mask))
            .map_err(|exc| format!("DevTools send failed: {exc}"))
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> crate::Res<()> {
        let mut mask = [0u8; 4];
        platform::random_bytes(&mut mask);
        self.stream
            .write_all(&encode_frame(opcode, payload, mask))
            .map_err(|exc| format!("DevTools send failed: {exc}"))
    }

    /// Next complete text message, or `None` when `timeout` passes first.
    fn recv_text(&mut self, timeout: Duration) -> crate::Res<Option<String>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some((fin, opcode, payload, consumed)) = decode_frame(&self.buffer) {
                self.buffer.drain(..consumed);
                match opcode {
                    OP_TEXT | OP_CONTINUATION => {
                        self.fragments.extend_from_slice(&payload);
                        if fin {
                            let message = String::from_utf8_lossy(&self.fragments).into_owned();
                            self.fragments.clear();
                            return Ok(Some(message));
                        }
                    }
                    OP_PING => self.send_frame(OP_PONG, &payload)?,
                    OP_CLOSE => return Err("Chrome closed the DevTools connection".to_owned()),
                    _ => {}
                }
                continue;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            self.stream
                .set_read_timeout(Some(remaining))
                .map_err(|exc| exc.to_string())?;
            let mut chunk = vec![0u8; 64 * 1024];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err("Chrome closed the DevTools connection".to_owned()),
                Ok(n) => self.buffer.extend_from_slice(&chunk[..n]),
                Err(exc)
                    if matches!(
                        exc.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }
                Err(exc) => return Err(format!("DevTools receive failed: {exc}")),
            }
        }
    }
}

/// CDP connection: request/response by id, events queued for the caller.
pub struct Cdp {
    ws: Ws,
    next_id: u64,
    events: Vec<Value>,
}

impl Cdp {
    pub fn connect(url: &str) -> crate::Res<Self> {
        Ok(Self {
            ws: Ws::connect(url)?,
            next_id: 1,
            events: Vec::new(),
        })
    }

    /// Call a CDP method, on the browser session or a target session.
    /// Events arriving while waiting are queued for [`Cdp::next_event`].
    pub fn call(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> crate::Res<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let mut message = json!({"id": id, "method": method});
        message["params"] = params;
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        self.ws.send_text(&message.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!("DevTools call {method} timed out"));
            }
            let Some(text) = self.ws.recv_text(remaining)? else {
                return Err(format!("DevTools call {method} timed out"));
            };
            let value: Value = serde_json::from_str(&text)
                .map_err(|exc| format!("DevTools sent invalid JSON: {exc}"))?;
            if value["id"].as_u64() == Some(id) {
                if let Some(error) = value.get("error") {
                    return Err(format!(
                        "{method} failed: {}",
                        error["message"].as_str().unwrap_or("unknown error")
                    ));
                }
                return Ok(value["result"].clone());
            }
            if value.get("method").is_some() {
                self.events.push(value);
            }
        }
    }

    /// Next queued or incoming event, waiting up to `timeout`.
    pub fn next_event(&mut self, timeout: Duration) -> crate::Res<Option<Value>> {
        if !self.events.is_empty() {
            return Ok(Some(self.events.remove(0)));
        }
        let Some(text) = self.ws.recv_text(timeout)? else {
            return Ok(None);
        };
        let value: Value = serde_json::from_str(&text)
            .map_err(|exc| format!("DevTools sent invalid JSON: {exc}"))?;
        if value.get("method").is_some() {
            Ok(Some(value))
        } else {
            Ok(None) // a stray response; nothing is waiting for it
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn frame_round_trip_all_lengths() {
        for len in [0usize, 5, 125, 126, 1000, 70_000] {
            let payload = vec![0xABu8; len];
            let frame = encode_frame(OP_TEXT, &payload, [1, 2, 3, 4]);
            // Client frames are masked; decode must unmask.
            assert_eq!(frame[1] & 0x80, 0x80);
            let (fin, opcode, decoded, consumed) = decode_frame(&frame).unwrap();
            assert!(fin);
            assert_eq!(opcode, OP_TEXT);
            assert_eq!(decoded, payload);
            assert_eq!(consumed, frame.len());
            // A truncated frame is not an error, just incomplete.
            if len > 0 {
                assert!(decode_frame(&frame[..frame.len() - 1]).is_none());
            }
        }
    }

    #[test]
    fn decode_unmasked_server_frame() {
        // "Hi" as Chrome would send it: FIN+text, unmasked.
        let (fin, opcode, payload, consumed) = decode_frame(&[0x81, 0x02, b'H', b'i']).unwrap();
        assert!(fin);
        assert_eq!(opcode, OP_TEXT);
        assert_eq!(payload, b"Hi");
        assert_eq!(consumed, 4);
    }
}
