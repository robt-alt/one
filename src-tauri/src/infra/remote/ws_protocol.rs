use base64::Engine;
use rand::RngExt;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::infra::remote::ws_bus::BroadcastEnvelope;

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(25);
pub const MAX_WS_FRAME_BYTES: usize = 8 * 1024 * 1024;

/// Compute the RFC 6455 `Sec-WebSocket-Accept` handshake response key using pure-Rust SHA-1.
pub fn compute_accept_key(sec_websocket_key: &str) -> String {
    let mut input = Vec::with_capacity(sec_websocket_key.len() + WS_GUID.len());
    input.extend_from_slice(sec_websocket_key.trim().as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    let digest = sha1_digest(&input);
    base64::engine::general_purpose::STANDARD.encode(digest)
}

/// Run an authenticated RFC 6455 event stream loop directly over an upgraded `TcpStream`.
/// - Filters space-scoped events strictly to `subscribed_space` (D91 multi-client isolation).
/// - Accepts live `{"action":"subscribe_space","space_id":"..."}` frames to switch subscription.
/// - Emits an explicit `resync_required` frame whenever the broadcast channel lags (A205/A267).
pub async fn serve_ws_stream(
    stream: TcpStream,
    initial_unread: Vec<u8>,
    rx: broadcast::Receiver<Arc<BroadcastEnvelope>>,
    subscribed_space: Option<String>,
) {
    serve_ws_stream_with_cancel(
        stream,
        initial_unread,
        rx,
        subscribed_space,
        CancellationToken::new(),
    )
    .await;
}

/// Cancellable RFC 6455 event stream loop so `CoreRuntime` shutdown cleanly closes all active
/// WebSocket sessions before calling `Database::try_close()`.
pub async fn serve_ws_stream_with_cancel(
    mut stream: TcpStream,
    initial_unread: Vec<u8>,
    mut rx: broadcast::Receiver<Arc<BroadcastEnvelope>>,
    mut subscribed_space: Option<String>,
    cancel: CancellationToken,
) {
    let mut ping_ticker = tokio::time::interval(HEARTBEAT_INTERVAL);
    ping_ticker.tick().await; // consume immediate first tick

    let mut read_buf = initial_unread;
    let mut tmp = [0u8; 4096];

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = stream.write_all(&encode_frame(0x8, &[])).await;
                break;
            }
            recv = rx.recv() => {
                match recv {
                    Ok(env) => {
                        if let (Some(sub), Some(ev_space)) =
                            (subscribed_space.as_deref(), env.space_id.as_deref())
                        {
                            if !sub.is_empty() && !ev_space.is_empty() && sub != ev_space {
                                continue;
                            }
                        }
                        let frame = encode_frame(0x1, env.json.as_bytes());
                        if stream.write_all(&frame).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::debug!("[remote:ws] client lagged by {} events; requesting resync", skipped);
                        let resync_space = subscribed_space.clone().unwrap_or_default();
                        let resync_json = serde_json::json!({
                            "event": "resync_required",
                            "data": {
                                "space_id": resync_space,
                                "reason": format!("ws_lagged:{skipped}")
                            }
                        })
                        .to_string();
                        let frame = encode_frame(0x1, resync_json.as_bytes());
                        if stream.write_all(&frame).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            _ = ping_ticker.tick() => {
                let ping = encode_frame(0x9, b"one");
                if stream.write_all(&ping).await.is_err() {
                    break;
                }
            }
            read_res = stream.read(&mut tmp) => {
                match read_res {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        read_buf.extend_from_slice(&tmp[..n]);
                        while let Some(frame) = try_decode_frame(&mut read_buf) {
                            match frame.opcode {
                                0x8 => {
                                    let _ = stream.write_all(&encode_frame(0x8, &[])).await;
                                    return;
                                }
                                0x9 => {
                                    let pong = encode_frame(0xA, &frame.payload);
                                    if stream.write_all(&pong).await.is_err() {
                                        return;
                                    }
                                }
                                0x1 => {
                                    if let Ok(text) = std::str::from_utf8(&frame.payload) {
                                        if text.contains("\"ping\"") {
                                            let pong = encode_frame(0x1, br#"{"event":"pong"}"#);
                                            if stream.write_all(&pong).await.is_err() {
                                                return;
                                            }
                                        } else if text.contains("subscribe_space") {
                                            if let Ok(val) = serde_json::from_str::<serde_json::Value>(text) {
                                                if let Some(next_sp) = val
                                                    .get("space_id")
                                                    .or_else(|| val.get("spaceId"))
                                                    .and_then(|v| v.as_str())
                                                    .map(str::trim)
                                                    .filter(|s| !s.is_empty())
                                                {
                                                    subscribed_space = Some(next_sp.to_string());
                                                }
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        if read_buf.len() > MAX_WS_FRAME_BYTES {
                            break;
                        }
                    }
                }
            }
        }
    }
}

pub struct DecodedFrame {
    pub opcode: u8,
    pub payload: Vec<u8>,
}

/// Encode an unmasked RFC 6455 frame (server -> client).
pub fn encode_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let len = payload.len();
    let mut out = Vec::with_capacity(len + 10);
    out.push(0x80 | (opcode & 0x0F));
    if len < 126 {
        out.push(len as u8);
    } else if len < 65536 {
        out.push(126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

/// Encode a masked RFC 6455 frame (required by RFC 6455 §5.1 for client -> server traffic).
pub fn encode_masked_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let len = payload.len();
    let mut rng = rand::rng();
    let mask = [
        rng.random::<u8>(),
        rng.random::<u8>(),
        rng.random::<u8>(),
        rng.random::<u8>(),
    ];
    let mut out = Vec::with_capacity(len + 14);
    out.push(0x80 | (opcode & 0x0F));
    if len < 126 {
        out.push(0x80 | (len as u8));
    } else if len < 65536 {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    for (i, &b) in payload.iter().enumerate() {
        out.push(b ^ mask[i & 3]);
    }
    out
}

pub fn try_decode_frame(buf: &mut Vec<u8>) -> Option<DecodedFrame> {
    if buf.len() < 2 {
        return None;
    }
    let opcode = buf[0] & 0x0F;
    let masked = (buf[1] & 0x80) != 0;
    let mut payload_len = (buf[1] & 0x7F) as usize;
    let mut offset = 2usize;

    if payload_len == 126 {
        if buf.len() < offset + 2 {
            return None;
        }
        payload_len = u16::from_be_bytes([buf[offset], buf[offset + 1]]) as usize;
        offset += 2;
    } else if payload_len == 127 {
        if buf.len() < offset + 8 {
            return None;
        }
        let raw = u64::from_be_bytes([
            buf[offset],
            buf[offset + 1],
            buf[offset + 2],
            buf[offset + 3],
            buf[offset + 4],
            buf[offset + 5],
            buf[offset + 6],
            buf[offset + 7],
        ]);
        if raw > MAX_WS_FRAME_BYTES as u64 {
            buf.clear();
            return None;
        }
        payload_len = raw as usize;
        offset += 8;
    }

    let mask_key = if masked {
        if buf.len() < offset + 4 {
            return None;
        }
        let key = [
            buf[offset],
            buf[offset + 1],
            buf[offset + 2],
            buf[offset + 3],
        ];
        offset += 4;
        Some(key)
    } else {
        None
    };

    if buf.len() < offset + payload_len {
        return None;
    }

    let mut payload = buf[offset..offset + payload_len].to_vec();
    if let Some(key) = mask_key {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= key[i & 3];
        }
    }
    buf.drain(..offset + payload_len);
    Some(DecodedFrame { opcode, payload })
}

/// FIPS 180-4 SHA-1 used exclusively for RFC 6455 `Sec-WebSocket-Accept` handshake keys.
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in msg.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

#[cfg(test)]
#[path = "ws_protocol_tests.rs"]
mod tests;
