use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const MAX_PARTICIPANTS: usize = 7;
pub const ROOM_CODE_LENGTH: usize = 6;
pub const MIN_ROOM_CODE_LENGTH: usize = 3;
pub const MAX_ROOM_CODE_LENGTH: usize = 20;
pub const MAX_DISPLAY_NAME_LENGTH: usize = 32;
pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_SDP_LENGTH: usize = 64_000;
pub const MAX_ICE_CANDIDATE_LENGTH: usize = 2_048;
pub const MAX_PEER_ID_LENGTH: usize = 128;
pub const MIN_ROOM_PASSWORD_LENGTH: usize = 4;
pub const MAX_ROOM_PASSWORD_LENGTH: usize = 64;

const MAX_PROTOCOL_VERSION: u32 = 9_999;
const MAX_ERROR_CODE_LENGTH: usize = 64;
const MAX_ERROR_MESSAGE_LENGTH: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerInfo {
    pub peer_id: String,
    pub display_name: String,
    pub is_streaming: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SdpType {
    Offer,
    Answer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDescriptionPayload {
    #[serde(rename = "type")]
    pub sdp_type: SdpType,
    pub sdp: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IceCandidatePayload {
    pub candidate: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sdp_mid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sdp_m_line_index: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username_fragment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientMessage {
    CreateRoom {
        #[serde(skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        protocol_version: Option<u32>,
    },
    JoinRoom {
        room_code: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        protocol_version: Option<u32>,
    },
    StreamState {
        is_streaming: bool,
    },
    ReceiverState {
        target_peer_id: String,
        stream_peer_id: String,
        receiving: bool,
    },
    Offer {
        target_peer_id: String,
        stream_peer_id: String,
        sdp: SessionDescriptionPayload,
    },
    Answer {
        target_peer_id: String,
        stream_peer_id: String,
        sdp: SessionDescriptionPayload,
    },
    IceCandidate {
        target_peer_id: String,
        stream_peer_id: String,
        candidate: IceCandidatePayload,
    },
    LeaveRoom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ServerMessage {
    RoomCreated {
        room_code: String,
        peer_id: String,
        display_name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        protocol_version: Option<u32>,
    },
    RoomJoined {
        room_code: String,
        peer_id: String,
        display_name: String,
        peers: Vec<PeerInfo>,
        #[serde(skip_serializing_if = "Option::is_none")]
        protocol_version: Option<u32>,
    },
    PeerJoined {
        peer: PeerInfo,
    },
    PeerLeft {
        peer_id: String,
    },
    PeerStreamState {
        peer_id: String,
        is_streaming: bool,
    },
    ReceiverState {
        from_peer_id: String,
        stream_peer_id: String,
        receiving: bool,
    },
    Offer {
        from_peer_id: String,
        stream_peer_id: String,
        sdp: SessionDescriptionPayload,
    },
    Answer {
        from_peer_id: String,
        stream_peer_id: String,
        sdp: SessionDescriptionPayload,
    },
    IceCandidate {
        from_peer_id: String,
        stream_peer_id: String,
        candidate: IceCandidatePayload,
    },
    Error {
        code: String,
        message: String,
    },
}

fn is_non_empty_str(value: &str) -> bool {
    !value.trim().is_empty()
}

fn is_valid_id(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    if is_non_empty_str(s) && s.len() <= MAX_PEER_ID_LENGTH {
        Some(s.to_owned())
    } else {
        None
    }
}

/// Removes control characters and Unicode bidi/format spoofing characters, then
/// trims and truncates by Unicode scalar value (`char`) to [`MAX_DISPLAY_NAME_LENGTH`].
pub fn sanitize_display_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|&ch| {
            let cp = ch as u32;
            if cp < 0x20 || (0x7F..=0x9F).contains(&cp) {
                return false;
            }
            if cp == 0x200E || cp == 0x200F || cp == 0xFEFF {
                return false;
            }
            if (0x202A..=0x202E).contains(&cp) || (0x2066..=0x2069).contains(&cp) {
                return false;
            }
            true
        })
        .collect();

    cleaned
        .trim()
        .chars()
        .take(MAX_DISPLAY_NAME_LENGTH)
        .collect()
}

/// Returns `true` when the peer version is absent (legacy) or not newer than we support.
pub fn is_supported_protocol_version(version: Option<u32>) -> bool {
    match version {
        None => true,
        Some(v) => v <= PROTOCOL_VERSION,
    }
}

pub fn normalize_room_code(code: &str) -> String {
    code.trim().to_ascii_uppercase()
}

/// Validates a normalized room code against `^[A-Z0-9][A-Z0-9_-]{2,19}$`.
pub fn is_valid_room_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    if bytes.len() < MIN_ROOM_CODE_LENGTH || bytes.len() > MAX_ROOM_CODE_LENGTH {
        return false;
    }
    if !bytes[0].is_ascii_uppercase() && !bytes[0].is_ascii_digit() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// Returns `Ok(None)` when absent, `Ok(Some(v))` when valid, or `Err(())` when malformed.
fn parse_protocol_version(value: Option<&Value>) -> Result<Option<u32>, ()> {
    let Some(val) = value else {
        return Ok(None);
    };
    let Some(num) = val.as_u64() else {
        return Err(());
    };
    if num < 1 || num > u64::from(MAX_PROTOCOL_VERSION) {
        return Err(());
    }
    Ok(Some(num as u32))
}

fn parse_optional_password(value: Option<&Value>) -> Result<Option<String>, ()> {
    let Some(val) = value else {
        return Ok(None);
    };
    let Some(raw) = val.as_str() else {
        return Err(());
    };
    let trimmed = raw.trim();
    let char_len = trimmed.chars().count();
    if !(MIN_ROOM_PASSWORD_LENGTH..=MAX_ROOM_PASSWORD_LENGTH).contains(&char_len) {
        return Err(());
    }
    Ok(Some(trimmed.to_owned()))
}

fn parse_optional_display_name(value: Option<&Value>) -> Result<Option<String>, ()> {
    let Some(val) = value else {
        return Ok(None);
    };
    let Some(raw) = val.as_str() else {
        return Err(());
    };
    let sanitized = sanitize_display_name(raw);
    if sanitized.is_empty() {
        Ok(None)
    } else {
        Ok(Some(sanitized))
    }
}

fn parse_peer_info(value: &Value) -> Option<PeerInfo> {
    let obj = value.as_object()?;
    let peer_id = is_valid_id(obj.get("peerId"))?;
    let display_name = obj.get("displayName")?.as_str()?;
    if !is_non_empty_str(display_name) || display_name.chars().count() > MAX_DISPLAY_NAME_LENGTH {
        return None;
    }
    let is_streaming = obj.get("isStreaming")?.as_bool()?;
    Some(PeerInfo {
        peer_id,
        display_name: display_name.to_owned(),
        is_streaming,
    })
}

fn parse_sdp(value: Option<&Value>, expected_type: SdpType) -> Option<SessionDescriptionPayload> {
    let obj = value?.as_object()?;
    let type_str = obj.get("type")?.as_str()?;
    let actual_type = match type_str {
        "offer" => SdpType::Offer,
        "answer" => SdpType::Answer,
        _ => return None,
    };
    if actual_type != expected_type {
        return None;
    }
    let sdp = obj.get("sdp")?.as_str()?;
    if sdp.is_empty() || sdp.len() > MAX_SDP_LENGTH {
        return None;
    }
    Some(SessionDescriptionPayload {
        sdp_type: actual_type,
        sdp: sdp.to_owned(),
    })
}

fn parse_optional_nullable_string(
    obj: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, ()> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        _ => Err(()),
    }
}

fn parse_optional_nullable_i64(obj: &Map<String, Value>, key: &str) -> Result<Option<i64>, ()> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_i64().map(Some).ok_or(()),
        _ => Err(()),
    }
}

const MAX_ICE_METADATA_LENGTH: usize = 256;

fn parse_ice_candidate(value: Option<&Value>) -> Option<IceCandidatePayload> {
    let obj = value?.as_object()?;
    let candidate = obj.get("candidate")?.as_str()?;
    if candidate.len() > MAX_ICE_CANDIDATE_LENGTH {
        return None;
    }
    let sdp_mid = parse_optional_nullable_string(obj, "sdpMid").ok()?;
    if sdp_mid
        .as_ref()
        .is_some_and(|s| s.len() > MAX_ICE_METADATA_LENGTH)
    {
        return None;
    }
    let sdp_m_line_index = parse_optional_nullable_i64(obj, "sdpMLineIndex").ok()?;
    let username_fragment = parse_optional_nullable_string(obj, "usernameFragment").ok()?;
    if username_fragment
        .as_ref()
        .is_some_and(|s| s.len() > MAX_ICE_METADATA_LENGTH)
    {
        return None;
    }

    Some(IceCandidatePayload {
        candidate: candidate.to_owned(),
        sdp_mid,
        sdp_m_line_index,
        username_fragment,
    })
}

/// Validates and parses a raw JSON string into a typed [`ClientMessage`].
/// Returns `None` if the JSON is malformed or does not match the protocol.
pub fn parse_client_message(raw: &str) -> Option<ClientMessage> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let obj = parsed.as_object()?;
    let msg_type = obj.get("type")?.as_str()?;

    match msg_type {
        "create-room" => {
            let display_name = parse_optional_display_name(obj.get("displayName")).ok()?;
            let password = parse_optional_password(obj.get("password")).ok()?;
            let protocol_version = parse_protocol_version(obj.get("protocolVersion")).ok()?;
            Some(ClientMessage::CreateRoom {
                display_name,
                password,
                protocol_version,
            })
        }
        "leave-room" => Some(ClientMessage::LeaveRoom),
        "join-room" => {
            let raw_room_code = obj.get("roomCode")?.as_str()?;
            let room_code = normalize_room_code(raw_room_code);
            if !is_valid_room_code(&room_code) {
                return None;
            }
            let display_name = parse_optional_display_name(obj.get("displayName")).ok()?;
            let password = parse_optional_password(obj.get("password")).ok()?;
            let protocol_version = parse_protocol_version(obj.get("protocolVersion")).ok()?;
            Some(ClientMessage::JoinRoom {
                room_code,
                display_name,
                password,
                protocol_version,
            })
        }
        "stream-state" => {
            let is_streaming = obj.get("isStreaming")?.as_bool()?;
            Some(ClientMessage::StreamState { is_streaming })
        }
        "receiver-state" => {
            let target_peer_id = is_valid_id(obj.get("targetPeerId"))?;
            let stream_peer_id = is_valid_id(obj.get("streamPeerId"))?;
            let receiving = obj.get("receiving")?.as_bool()?;
            Some(ClientMessage::ReceiverState {
                target_peer_id,
                stream_peer_id,
                receiving,
            })
        }
        "offer" => {
            let target_peer_id = is_valid_id(obj.get("targetPeerId"))?;
            let stream_peer_id = is_valid_id(obj.get("streamPeerId"))?;
            let sdp = parse_sdp(obj.get("sdp"), SdpType::Offer)?;
            Some(ClientMessage::Offer {
                target_peer_id,
                stream_peer_id,
                sdp,
            })
        }
        "answer" => {
            let target_peer_id = is_valid_id(obj.get("targetPeerId"))?;
            let stream_peer_id = is_valid_id(obj.get("streamPeerId"))?;
            let sdp = parse_sdp(obj.get("sdp"), SdpType::Answer)?;
            Some(ClientMessage::Answer {
                target_peer_id,
                stream_peer_id,
                sdp,
            })
        }
        "ice-candidate" => {
            let target_peer_id = is_valid_id(obj.get("targetPeerId"))?;
            let stream_peer_id = is_valid_id(obj.get("streamPeerId"))?;
            let candidate = parse_ice_candidate(obj.get("candidate"))?;
            Some(ClientMessage::IceCandidate {
                target_peer_id,
                stream_peer_id,
                candidate,
            })
        }
        _ => None,
    }
}

/// Validates and parses a raw JSON string into a typed [`ServerMessage`].
/// Returns `None` if the JSON is malformed or does not match the protocol.
pub fn parse_server_message(raw: &str) -> Option<ServerMessage> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let obj = parsed.as_object()?;
    let msg_type = obj.get("type")?.as_str()?;

    match msg_type {
        "room-created" => {
            let room_code = obj.get("roomCode")?.as_str()?;
            if !is_non_empty_str(room_code) {
                return None;
            }
            let peer_id = is_valid_id(obj.get("peerId"))?;
            let display_name = obj.get("displayName")?.as_str()?;
            if !is_non_empty_str(display_name) {
                return None;
            }
            let protocol_version = parse_protocol_version(obj.get("protocolVersion")).ok()?;
            Some(ServerMessage::RoomCreated {
                room_code: room_code.to_owned(),
                peer_id,
                display_name: display_name.to_owned(),
                protocol_version,
            })
        }
        "room-joined" => {
            let room_code = obj.get("roomCode")?.as_str()?;
            if !is_non_empty_str(room_code) {
                return None;
            }
            let peer_id = is_valid_id(obj.get("peerId"))?;
            let display_name = obj.get("displayName")?.as_str()?;
            if !is_non_empty_str(display_name) {
                return None;
            }
            let peers_arr = obj.get("peers")?.as_array()?;
            if peers_arr.len() > MAX_PARTICIPANTS {
                return None;
            }
            let peers = peers_arr
                .iter()
                .map(parse_peer_info)
                .collect::<Option<Vec<_>>>()?;
            let protocol_version = parse_protocol_version(obj.get("protocolVersion")).ok()?;
            Some(ServerMessage::RoomJoined {
                room_code: room_code.to_owned(),
                peer_id,
                display_name: display_name.to_owned(),
                peers,
                protocol_version,
            })
        }
        "peer-joined" => {
            let peer = parse_peer_info(obj.get("peer")?)?;
            Some(ServerMessage::PeerJoined { peer })
        }
        "peer-left" => {
            let peer_id = is_valid_id(obj.get("peerId"))?;
            Some(ServerMessage::PeerLeft { peer_id })
        }
        "peer-stream-state" => {
            let peer_id = is_valid_id(obj.get("peerId"))?;
            let is_streaming = obj.get("isStreaming")?.as_bool()?;
            Some(ServerMessage::PeerStreamState {
                peer_id,
                is_streaming,
            })
        }
        "receiver-state" => {
            let from_peer_id = is_valid_id(obj.get("fromPeerId"))?;
            let stream_peer_id = is_valid_id(obj.get("streamPeerId"))?;
            let receiving = obj.get("receiving")?.as_bool()?;
            Some(ServerMessage::ReceiverState {
                from_peer_id,
                stream_peer_id,
                receiving,
            })
        }
        "offer" => {
            let from_peer_id = is_valid_id(obj.get("fromPeerId"))?;
            let stream_peer_id = is_valid_id(obj.get("streamPeerId"))?;
            let sdp = parse_sdp(obj.get("sdp"), SdpType::Offer)?;
            Some(ServerMessage::Offer {
                from_peer_id,
                stream_peer_id,
                sdp,
            })
        }
        "answer" => {
            let from_peer_id = is_valid_id(obj.get("fromPeerId"))?;
            let stream_peer_id = is_valid_id(obj.get("streamPeerId"))?;
            let sdp = parse_sdp(obj.get("sdp"), SdpType::Answer)?;
            Some(ServerMessage::Answer {
                from_peer_id,
                stream_peer_id,
                sdp,
            })
        }
        "ice-candidate" => {
            let from_peer_id = is_valid_id(obj.get("fromPeerId"))?;
            let stream_peer_id = is_valid_id(obj.get("streamPeerId"))?;
            let candidate = parse_ice_candidate(obj.get("candidate"))?;
            Some(ServerMessage::IceCandidate {
                from_peer_id,
                stream_peer_id,
                candidate,
            })
        }
        "error" => {
            let code = obj.get("code")?.as_str()?;
            if !is_non_empty_str(code) || code.len() > MAX_ERROR_CODE_LENGTH {
                return None;
            }
            let message = obj.get("message")?.as_str()?;
            if !is_non_empty_str(message) || message.len() > MAX_ERROR_MESSAGE_LENGTH {
                return None;
            }
            Some(ServerMessage::Error {
                code: code.to_owned(),
                message: message.to_owned(),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_display_name_strips_control_and_bidi_and_preserves_emoji() {
        let dirty = "  \u{202E}Link\u{0000}\u{200E}🎮\u{2066}  ";
        assert_eq!(sanitize_display_name(dirty), "Link🎮");

        let long_emoji = "😀".repeat(40);
        let sanitized = sanitize_display_name(&long_emoji);
        assert_eq!(sanitized.chars().count(), MAX_DISPLAY_NAME_LENGTH);
    }

    #[test]
    fn room_code_normalization_and_validation() {
        assert_eq!(normalize_room_code("  abc-12 "), "ABC-12");
        assert!(is_valid_room_code("ABC123"));
        assert!(is_valid_room_code("A_B-9"));
        assert!(!is_valid_room_code("AB"));
        assert!(!is_valid_room_code("-ABC"));
        assert!(!is_valid_room_code("A".repeat(21).as_str()));
        assert!(!is_valid_room_code("ABC$12"));
    }

    #[test]
    fn client_messages_round_trip_wire_format() {
        let messages = vec![
            ClientMessage::CreateRoom {
                display_name: Some("Alice".into()),
                password: Some("secret1".into()),
                protocol_version: Some(1),
            },
            ClientMessage::JoinRoom {
                room_code: "XYZ123".into(),
                display_name: None,
                password: None,
                protocol_version: Some(1),
            },
            ClientMessage::StreamState { is_streaming: true },
            ClientMessage::ReceiverState {
                target_peer_id: "peer-1".into(),
                stream_peer_id: "peer-1".into(),
                receiving: false,
            },
            ClientMessage::Offer {
                target_peer_id: "peer-2".into(),
                stream_peer_id: "peer-1".into(),
                sdp: SessionDescriptionPayload {
                    sdp_type: SdpType::Offer,
                    sdp: "v=0\r\n".into(),
                },
            },
            ClientMessage::Answer {
                target_peer_id: "peer-1".into(),
                stream_peer_id: "peer-1".into(),
                sdp: SessionDescriptionPayload {
                    sdp_type: SdpType::Answer,
                    sdp: "v=0\r\n".into(),
                },
            },
            ClientMessage::IceCandidate {
                target_peer_id: "peer-2".into(),
                stream_peer_id: "peer-1".into(),
                candidate: IceCandidatePayload {
                    candidate: "candidate:1 1 udp 2122260223 127.0.0.1 50000 typ host".into(),
                    sdp_mid: Some("0".into()),
                    sdp_m_line_index: Some(0),
                    username_fragment: None,
                },
            },
            ClientMessage::LeaveRoom,
        ];

        for msg in messages {
            let json = serde_json::to_string(&msg).expect("serialize client message");
            let parsed = parse_client_message(&json).expect("parse serialized client message");
            assert_eq!(parsed, msg);
        }
    }

    #[test]
    fn server_messages_round_trip_wire_format() {
        let messages = vec![
            ServerMessage::RoomCreated {
                room_code: "ABC234".into(),
                peer_id: "p1".into(),
                display_name: "Participante 1".into(),
                protocol_version: Some(1),
            },
            ServerMessage::RoomJoined {
                room_code: "ABC234".into(),
                peer_id: "p2".into(),
                display_name: "Bob".into(),
                peers: vec![PeerInfo {
                    peer_id: "p1".into(),
                    display_name: "Alice".into(),
                    is_streaming: true,
                }],
                protocol_version: Some(1),
            },
            ServerMessage::PeerJoined {
                peer: PeerInfo {
                    peer_id: "p3".into(),
                    display_name: "Carol".into(),
                    is_streaming: false,
                },
            },
            ServerMessage::PeerLeft {
                peer_id: "p3".into(),
            },
            ServerMessage::PeerStreamState {
                peer_id: "p1".into(),
                is_streaming: false,
            },
            ServerMessage::ReceiverState {
                from_peer_id: "p2".into(),
                stream_peer_id: "p1".into(),
                receiving: false,
            },
            ServerMessage::Offer {
                from_peer_id: "p1".into(),
                stream_peer_id: "p1".into(),
                sdp: SessionDescriptionPayload {
                    sdp_type: SdpType::Offer,
                    sdp: "v=0".into(),
                },
            },
            ServerMessage::Answer {
                from_peer_id: "p2".into(),
                stream_peer_id: "p1".into(),
                sdp: SessionDescriptionPayload {
                    sdp_type: SdpType::Answer,
                    sdp: "v=0".into(),
                },
            },
            ServerMessage::IceCandidate {
                from_peer_id: "p1".into(),
                stream_peer_id: "p1".into(),
                candidate: IceCandidatePayload {
                    candidate: String::new(),
                    sdp_mid: None,
                    sdp_m_line_index: None,
                    username_fragment: None,
                },
            },
            ServerMessage::Error {
                code: "INVALID_PASSWORD".into(),
                message: "Senha inválida".into(),
            },
        ];

        for msg in messages {
            let json = serde_json::to_string(&msg).expect("serialize server message");
            let parsed = parse_server_message(&json).expect("parse serialized server message");
            assert_eq!(parsed, msg);
        }
    }

    #[test]
    fn wire_json_matches_typescript_schema_names() {
        let json = r#"{"type":"join-room","roomCode":" ab12cd ","displayName":"  Ana\u202E ","password":" 1234 ","protocolVersion":1}"#;
        let parsed = parse_client_message(json).expect("valid join-room");
        assert_eq!(
            parsed,
            ClientMessage::JoinRoom {
                room_code: "AB12CD".into(),
                display_name: Some("Ana".into()),
                password: Some("1234".into()),
                protocol_version: Some(1),
            }
        );

        let serialized = serde_json::to_string(&ServerMessage::PeerStreamState {
            peer_id: "p1".into(),
            is_streaming: true,
        })
        .unwrap();
        assert!(serialized.contains(r#""type":"peer-stream-state""#));
        assert!(serialized.contains(r#""peerId":"p1""#));
        assert!(serialized.contains(r#""isStreaming":true"#));
    }

    #[test]
    fn rejects_invalid_and_oversized_payloads() {
        assert!(parse_client_message("not json").is_none());
        assert!(parse_client_message("[]").is_none());
        assert!(parse_client_message(r#"{"type":"unknown"}"#).is_none());

        // Short / too long password
        assert!(parse_client_message(r#"{"type":"create-room","password":"123"}"#).is_none());
        let long_pw = "a".repeat(MAX_ROOM_PASSWORD_LENGTH + 1);
        assert!(parse_client_message(&format!(
            r#"{{"type":"create-room","password":"{long_pw}"}}"#
        ))
        .is_none());

        // Invalid protocolVersion
        assert!(parse_client_message(r#"{"type":"create-room","protocolVersion":0}"#).is_none());
        assert!(parse_client_message(r#"{"type":"create-room","protocolVersion":1.5}"#).is_none());
        assert!(
            parse_client_message(r#"{"type":"create-room","protocolVersion":10000}"#).is_none()
        );

        // Oversized SDP
        let big_sdp = "x".repeat(MAX_SDP_LENGTH + 1);
        assert!(parse_client_message(&format!(
            r#"{{"type":"offer","targetPeerId":"p2","streamPeerId":"p1","sdp":{{"type":"offer","sdp":"{big_sdp}"}}}}"#
        ))
        .is_none());

        // Mismatched SDP type
        assert!(parse_client_message(
            r#"{"type":"offer","targetPeerId":"p2","streamPeerId":"p1","sdp":{"type":"answer","sdp":"v=0"}}"#
        )
        .is_none());

        // Oversized ICE candidate
        let big_ice = "x".repeat(MAX_ICE_CANDIDATE_LENGTH + 1);
        assert!(parse_client_message(&format!(
            r#"{{"type":"ice-candidate","targetPeerId":"p2","streamPeerId":"p1","candidate":{{"candidate":"{big_ice}"}}}}"#
        ))
        .is_none());

        // Oversized peer ID
        let big_id = "p".repeat(MAX_PEER_ID_LENGTH + 1);
        assert!(
            parse_server_message(&format!(r#"{{"type":"peer-left","peerId":"{big_id}"}}"#))
                .is_none()
        );

        // Too many peers in room-joined
        let peers_json: Vec<String> = (0..=MAX_PARTICIPANTS)
            .map(|i| format!(r#"{{"peerId":"p{i}","displayName":"P{i}","isStreaming":false}}"#))
            .collect();
        assert!(parse_server_message(&format!(
            r#"{{"type":"room-joined","roomCode":"ABC123","peerId":"me","displayName":"Me","peers":[{}]}}"#,
            peers_json.join(",")
        ))
        .is_none());
    }
}
