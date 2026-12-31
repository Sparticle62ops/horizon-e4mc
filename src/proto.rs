//! Exact 1:1 of quiclime's src/proto.rs (the relay's control messages,
//! {"kind": "..."} JSON), plus the length framing both sides use: the Java
//! client's ControlMessageCodec writes a varint length prefix, and quiclime's
//! server loop reads the same (netty.rs read_varint + read_exact).

use serde::{Deserialize, Serialize};

// java: QuiclimeSession.ControlMessageCodec serverbound messages.
#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "kind")]
#[serde(rename_all = "snake_case")]
pub enum ServerboundControlMessage {
    ProbeCapabilities,
    RequestDomainAssignment,
    DialtoneRegisterTicket { ticket: String },
}

// java: QuiclimeSession.ControlMessageCodec clientbound messages.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "kind")]
#[serde(rename_all = "snake_case")]
pub enum ClientboundControlMessage {
    UnknownMessage,
    HasCapabilities { caps: Vec<String> },
    DomainAssignmentComplete { domain: String },
    RequestMessageBroadcast { message: String },
    TicketRegistered,
}

// java: QuiclimeSession.writeVarInt (ByteBuf) — Minecraft varint, little-endian 7-bit groups.
pub fn write_varint(out: &mut Vec<u8>, mut value: u32) {
    while (value & 0xffffff80) != 0 {
        out.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

// quiclime netty.rs read_varint, bounded like the Java decoder's single-byte
// read: the control messages never exceed a 5-byte varint (32-bit lengths).
pub fn read_varint(bytes: &[u8]) -> Option<(u32, usize)> {
    let mut value: u32 = 0;
    let mut read = 0usize;
    for (i, byte) in bytes.iter().enumerate() {
        if i >= 5 {
            return None;
        }
        value |= ((byte & 0x7f) as u32) << (7 * i);
        read += 1;
        if byte & 0x80 == 0 {
            return Some((value, read));
        }
    }
    None
}

// java: ControlMessageCodec.encode — varint-prefixed JSON.
pub fn encode_frame(message: &ServerboundControlMessage) -> Vec<u8> {
    let json = serde_json::to_vec(message).unwrap_or_default();
    let mut frame = Vec::with_capacity(json.len() + 5);
    write_varint(&mut frame, json.len() as u32);
    frame.extend_from_slice(&json);
    frame
}

// quiclime main.rs recv loop + java decode: read a varint, then that many JSON bytes.
// quinn is native-build-only (SDK contract: wasm mods have no raw-quic path).
#[cfg(not(target_arch = "wasm32"))]
pub async fn decode_frame(
    recv: &mut quinn::RecvStream,
) -> Result<ClientboundControlMessage, String> {
    let mut head = [0u8; 5];
    let mut got = 0usize;
    while got < 5 {
        let read = recv
            .read(&mut head[got..])
            .await
            .map_err(|e| format!("control read failed: {e}"))?;
        match read {
            Some(n) => {
                if n == 0 {
                    return Err("control stream closed".into());
                }
                got += n;
            }
            None => return Err("control stream closed".into()),
        }
        if let Some((len, _used)) = read_varint(&head[..got]) {
            if len > 262_144 {
                return Err("control frame too large".into());
            }
            let mut body = vec![0u8; len as usize];
            recv.read_exact(&mut body)
                .await
                .map_err(|e| format!("control read failed: {e}"))?;
            return serde_json::from_slice(&body)
                .map_err(|e| format!("invalid control message: {e}"));
        }
        if got == 5 {
            return Err("varint overflow".into());
        }
    }
    Err("varint overflow".into())
}
