//! Host <-> Rust Protobuf-over-local-socket framing for protocol v1.

use std::io::{Read, Write};

use prost::Message;
use thiserror::Error;

pub const PROTOCOL_VERSION: u32 = 1;
pub const MIN_SUPPORTED_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, PartialEq, Message)]
pub struct Error {
    #[prost(string, tag = "1")]
    pub code: String,
    #[prost(string, tag = "2")]
    pub message: String,
    #[prost(string, tag = "3")]
    pub user_message_key: String,
    #[prost(string, tag = "4")]
    pub details_json: String,
    #[prost(bool, tag = "5")]
    pub retryable: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct HandshakeRequest {
    #[prost(uint32, tag = "1")]
    pub protocol_version: u32,
    #[prost(string, tag = "2")]
    pub client_version: String,
    #[prost(string, tag = "3")]
    pub session_token: String,
    #[prost(string, repeated, tag = "4")]
    pub capabilities: Vec<String>,
    #[prost(uint32, tag = "5")]
    pub min_supported_version: u32,
    #[prost(string, tag = "6")]
    pub request_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct HandshakeAck {
    #[prost(uint32, tag = "1")]
    pub protocol_version: u32,
    #[prost(string, tag = "2")]
    pub host_version: String,
    #[prost(string, tag = "3")]
    pub kicad_version: String,
    #[prost(string, repeated, tag = "4")]
    pub capabilities: Vec<String>,
    #[prost(uint32, tag = "5")]
    pub min_supported_version: u32,
    #[prost(bool, tag = "6")]
    pub accepted: bool,
    #[prost(message, optional, tag = "7")]
    pub error: Option<Error>,
    #[prost(string, tag = "8")]
    pub request_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct PingRequest {
    #[prost(string, tag = "1")]
    pub request_id: String,
    #[prost(uint64, tag = "2")]
    pub nonce: u64,
}

#[derive(Clone, PartialEq, Message)]
pub struct PingResponse {
    #[prost(string, tag = "1")]
    pub request_id: String,
    #[prost(uint64, tag = "2")]
    pub nonce: u64,
    #[prost(int64, tag = "3")]
    pub host_unix_millis: i64,
}

#[derive(Clone, PartialEq, Message)]
pub struct CancelRequest {
    #[prost(string, tag = "1")]
    pub request_id: String,
    #[prost(string, tag = "2")]
    pub target_request_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetKiCadContextRequest {
    #[prost(string, tag = "1")]
    pub request_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetKiCadContextResponse {
    #[prost(string, tag = "1")]
    pub request_id: String,
    #[prost(string, tag = "2")]
    pub kicad_version: String,
    #[prost(string, tag = "3")]
    pub editor: String,
    #[prost(string, tag = "4")]
    pub project_path: String,
    #[prost(string, tag = "5")]
    pub document_path: String,
    #[prost(string, tag = "6")]
    pub document_uuid: String,
    #[prost(string, tag = "7")]
    pub sheet_path: String,
    #[prost(string, repeated, tag = "8")]
    pub selected_footprints_json: Vec<String>,
    #[prost(string, repeated, tag = "9")]
    pub capabilities: Vec<String>,
    #[prost(bool, tag = "10")]
    pub project_writable: bool,
    #[prost(message, optional, tag = "11")]
    pub error: Option<Error>,
}

#[derive(Clone, PartialEq, Message)]
pub struct OperationResult {
    #[prost(string, tag = "1")]
    pub request_id: String,
    #[prost(bool, tag = "2")]
    pub ok: bool,
    #[prost(message, optional, tag = "3")]
    pub error: Option<Error>,
    #[prost(string, repeated, tag = "4")]
    pub affected_ids: Vec<String>,
    #[prost(string, tag = "5")]
    pub payload_json: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct BridgeEvent {
    #[prost(string, tag = "1")]
    pub event_id: String,
    #[prost(oneof = "bridge_event::Body", tags = "10, 11, 12, 13")]
    pub body: Option<bridge_event::Body>,
}

pub mod bridge_event {
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Body {
        #[prost(string, tag = "10")]
        KicadBusy(String),
        #[prost(string, tag = "11")]
        TokenChanged(String),
        #[prost(string, tag = "12")]
        BoardChanged(String),
        #[prost(string, tag = "13")]
        ShutdownRequested(String),
    }
}

#[derive(Debug, Error)]
pub enum FrameError {
    #[error("本地桥 I/O 错误：{0}")]
    Io(#[from] std::io::Error),
    #[error("本地桥帧大小 {actual} 超过上限 {limit}")]
    TooLarge { actual: usize, limit: usize },
    #[error("本地桥帧为空")]
    EmptyFrame,
    #[error("本地桥 Protobuf 解码/编码失败：{0}")]
    Codec(#[from] prost::DecodeError),
    #[error("本地桥 Protobuf 编码失败：{0}")]
    Encode(#[from] prost::EncodeError),
}

pub fn encode_frame<M: Message>(message: &M) -> Result<Vec<u8>, FrameError> {
    let payload = message.encode_to_vec();
    if payload.len() > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge {
            actual: payload.len(),
            limit: MAX_FRAME_BYTES,
        });
    }
    let mut frame = Vec::with_capacity(payload.len() + 4);
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

pub fn write_frame<W: Write, M: Message>(writer: &mut W, message: &M) -> Result<(), FrameError> {
    writer.write_all(&encode_frame(message)?)?;
    writer.flush()?;
    Ok(())
}

pub fn read_frame<R: Read, M: Message + Default>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<M, FrameError> {
    let limit = max_bytes.min(MAX_FRAME_BYTES);
    let mut header = [0_u8; 4];
    reader.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 {
        return Err(FrameError::EmptyFrame);
    }
    if length > limit {
        return Err(FrameError::TooLarge {
            actual: length,
            limit,
        });
    }
    let mut payload = vec![0_u8; length];
    reader.read_exact(&mut payload)?;
    Ok(M::decode(payload.as_slice())?)
}

/// Validate the Rust client's first frame without revealing whether a token
/// comparison failed in detail (the caller logs a stable code instead).
pub fn validate_handshake(
    request: &HandshakeRequest,
    expected_token: &str,
    host_version: &str,
    kicad_version: &str,
    capabilities: &[String],
) -> HandshakeAck {
    let reject = |code: &str, message: &str| HandshakeAck {
        protocol_version: PROTOCOL_VERSION,
        host_version: host_version.to_owned(),
        kicad_version: kicad_version.to_owned(),
        capabilities: capabilities.to_vec(),
        min_supported_version: MIN_SUPPORTED_VERSION,
        accepted: false,
        error: Some(Error {
            code: code.to_owned(),
            message: message.to_owned(),
            user_message_key: String::new(),
            details_json: String::new(),
            retryable: false,
        }),
        request_id: request.request_id.clone(),
    };
    if request.protocol_version < MIN_SUPPORTED_VERSION
        || request.protocol_version > PROTOCOL_VERSION
        || request.min_supported_version > PROTOCOL_VERSION
    {
        return reject(
            "E_PROTO_VERSION",
            "bridge protocol version is not supported",
        );
    }
    // Constant-time comparison avoids turning the local handshake into a token
    // oracle.  Equal length is not required for the result.
    let expected = expected_token.as_bytes();
    let supplied = request.session_token.as_bytes();
    let mut diff = (expected.len() ^ supplied.len()) as u8;
    for index in 0..expected.len().max(supplied.len()) {
        let a = expected.get(index).copied().unwrap_or(0);
        let b = supplied.get(index).copied().unwrap_or(0);
        diff |= a ^ b;
    }
    if diff != 0 {
        return reject("E_PROTO_TOKEN_MISMATCH", "bridge session token mismatch");
    }
    HandshakeAck {
        protocol_version: PROTOCOL_VERSION,
        host_version: host_version.to_owned(),
        kicad_version: kicad_version.to_owned(),
        capabilities: capabilities.to_vec(),
        min_supported_version: MIN_SUPPORTED_VERSION,
        accepted: true,
        error: None,
        request_id: request.request_id.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_round_trip_and_reject_overflow() {
        let request = HandshakeRequest {
            protocol_version: 1,
            client_version: "0.1.0".into(),
            session_token: "secret".into(),
            capabilities: vec!["ping".into()],
            min_supported_version: 1,
            request_id: "r1".into(),
        };
        let frame = encode_frame(&request).unwrap();
        assert_eq!(&frame[..4], &(frame.len() as u32 - 4).to_be_bytes());
        let decoded: HandshakeRequest = read_frame(&mut &frame[..], MAX_FRAME_BYTES).unwrap();
        assert_eq!(decoded, request);
        assert!(matches!(
            read_frame::<_, HandshakeRequest>(&mut &frame[..], 2).unwrap_err(),
            FrameError::TooLarge { .. }
        ));
        assert!(matches!(
            read_frame::<_, HandshakeRequest>(&mut &[0, 0, 0, 0][..], MAX_FRAME_BYTES).unwrap_err(),
            FrameError::EmptyFrame
        ));
        assert!(matches!(
            read_frame::<_, HandshakeRequest>(&mut &[0, 0, 0, 5, 1][..], MAX_FRAME_BYTES)
                .unwrap_err(),
            FrameError::Io(_)
        ));
    }

    #[test]
    fn handshake_accepts_only_matching_token_and_protocol() {
        let base = HandshakeRequest {
            protocol_version: 1,
            client_version: "0.1.0".into(),
            session_token: "secret".into(),
            capabilities: vec![],
            min_supported_version: 1,
            request_id: "r1".into(),
        };
        let ok = validate_handshake(&base, "secret", "0.1.0", "11.0", &["ping".into()]);
        assert!(ok.accepted);
        assert_eq!(ok.protocol_version, 1);
        let wrong = validate_handshake(&base, "other", "0.1.0", "11.0", &[]);
        assert!(!wrong.accepted);
        assert_eq!(wrong.error.unwrap().code, "E_PROTO_TOKEN_MISMATCH");
        let mut high = base.clone();
        high.protocol_version = 99;
        let rejected = validate_handshake(&high, "secret", "0.1.0", "11.0", &[]);
        assert_eq!(rejected.error.unwrap().code, "E_PROTO_VERSION");
    }

    #[test]
    fn event_oneof_and_operation_result_round_trip() {
        let event = BridgeEvent {
            event_id: "e1".into(),
            body: Some(bridge_event::Body::KicadBusy("dialog".into())),
        };
        let bytes = event.encode_to_vec();
        assert_eq!(BridgeEvent::decode(bytes.as_slice()).unwrap(), event);
        let result = OperationResult {
            request_id: "x".into(),
            ok: false,
            error: Some(Error {
                code: "E_IPC_BUSY".into(),
                message: "m".into(),
                user_message_key: "busy".into(),
                details_json: "{}".into(),
                retryable: true,
            }),
            affected_ids: vec![],
            payload_json: "{}".into(),
        };
        let decoded = OperationResult::decode(result.encode_to_vec().as_slice()).unwrap();
        assert_eq!(decoded, result);
    }
}
