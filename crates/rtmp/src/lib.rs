//! Independent RTMP framing. No target application code is included.
mod ack;
pub mod amf0;
mod chunk;
mod handshake;

pub use ack::AckTracker;
pub use chunk::{
    encode_message, ChunkDecoder, ChunkReader, ChunkWriter, Message, DEFAULT_MAX_PARTIAL_BYTES,
    LAN_MAX_PARTIAL_BYTES,
};
pub use handshake::{client_handshake, server_handshake};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("RTMP I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid RTMP data: {0}")]
    Protocol(&'static str),
    #[error("RTMP resource limit: {0}")]
    Limit(&'static str),
    #[error("invalid AMF0: {0}")]
    Amf(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;

pub const SET_CHUNK_SIZE: u8 = 1;
pub const ABORT: u8 = 2;
pub const ACKNOWLEDGEMENT: u8 = 3;
pub const USER_CONTROL: u8 = 4;
pub const WINDOW_ACK_SIZE: u8 = 5;
pub const SET_PEER_BANDWIDTH: u8 = 6;
pub const AUDIO: u8 = 8;
pub const VIDEO: u8 = 9;
pub const DATA_AMF3: u8 = 15;
pub const COMMAND_AMF3: u8 = 17;
pub const DATA_AMF0: u8 = 18;
pub const COMMAND_AMF0: u8 = 20;
pub const AGGREGATE: u8 = 22;

/// SR5: sub-messages one Aggregate may carry (OBS sends none; FMS-era
/// servers group a few frames).
pub const MAX_AGGREGATE_PARTS: usize = 1024;

/// Splits an Aggregate message (type 22) into its sub-messages.
///
/// The payload is a sequence of FLV tags: an 11-byte header (type, UI24
/// size, UI24 timestamp + UI8 extension, UI24 stream id), the body, then a
/// UI32 PreviousTagSize equal to `11 + size`. Sub-message timestamps keep
/// their offset to the first tag, on the aggregate's own timestamp; they
/// take the aggregate's chunk stream and message stream. Only audio, video
/// and AMF data are valid sub-messages; anything else, a truncated tag, a
/// wrong back pointer or an empty aggregate is a protocol error; more than
/// [`MAX_AGGREGATE_PARTS`] sub-messages is a resource-limit error.
pub fn split_aggregate(message: &Message) -> Result<Vec<Message>> {
    let payload = &message.payload;
    let mut parts = Vec::new();
    let mut position = 0usize;
    let mut first = None;
    while position < payload.len() {
        if parts.len() == MAX_AGGREGATE_PARTS {
            return Err(Error::Limit(
                "aggregate carries more than 1024 sub-messages",
            ));
        }
        let header = payload
            .get(position..position + 11)
            .ok_or(Error::Protocol("truncated aggregate tag header"))?;
        let type_id = header[0];
        let size = u32::from_be_bytes([0, header[1], header[2], header[3]]);
        let timestamp = u32::from_be_bytes([header[7], header[4], header[5], header[6]]);
        if !matches!(type_id, AUDIO | VIDEO | DATA_AMF0 | DATA_AMF3) {
            return Err(Error::Protocol("unsupported aggregate sub-message type"));
        }
        if size == 0 {
            return Err(Error::Protocol("empty aggregate sub-message"));
        }
        let body = position + 11;
        let end = body + size as usize;
        let back = payload
            .get(end..end + 4)
            .ok_or(Error::Protocol("truncated aggregate tag"))?;
        if u32::from_be_bytes([back[0], back[1], back[2], back[3]]) != 11 + size {
            return Err(Error::Protocol("aggregate back pointer mismatch"));
        }
        let origin = *first.get_or_insert(timestamp);
        parts.push(Message {
            csid: message.csid,
            timestamp: message
                .timestamp
                .wrapping_add(timestamp.wrapping_sub(origin)),
            type_id,
            stream_id: message.stream_id,
            payload: payload.slice(body..end),
        });
        position = end + 4;
    }
    if parts.is_empty() {
        return Err(Error::Protocol("empty aggregate"));
    }
    Ok(parts)
}

/// A protocol control message on CSID 2 and message stream 0.
pub fn control(type_id: u8, payload: impl Into<bytes::Bytes>) -> Message {
    Message {
        csid: 2,
        timestamp: 0,
        type_id,
        stream_id: 0,
        payload: payload.into(),
    }
}

pub fn user_control(event: u16, value: u32) -> Message {
    let mut bytes = Vec::with_capacity(6);
    bytes.extend_from_slice(&event.to_be_bytes());
    bytes.extend_from_slice(&value.to_be_bytes());
    control(USER_CONTROL, bytes)
}

/// AMF0 command helpers. `arguments` includes the command object (usually Null).
pub fn command_message(
    name: &str,
    transaction_id: f64,
    stream_id: u32,
    arguments: Vec<amf0::Value>,
) -> Result<Message> {
    let mut values = vec![
        amf0::Value::String(name.into()),
        amf0::Value::Number(transaction_id),
    ];
    values.extend(arguments);
    Ok(Message {
        csid: 3,
        timestamp: 0,
        type_id: COMMAND_AMF0,
        stream_id,
        payload: amf0::encode(&values)?.into(),
    })
}

pub fn connect_result(transaction_id: f64) -> Result<Message> {
    connect_result_with(transaction_id, Vec::new())
}

/// `connect` result whose properties object also carries `extra` fields,
/// e.g. the Enhanced RTMP `videoFourCcInfoMap` / `capsEx` a server states.
pub fn connect_result_with(
    transaction_id: f64,
    extra: Vec<(String, amf0::Value)>,
) -> Result<Message> {
    use amf0::Value as V;
    let mut properties = vec![
        ("fmsVer".to_owned(), V::String("FMS/3,5,7,7009".into())),
        ("capabilities".to_owned(), V::Number(31.0)),
    ];
    properties.extend(extra);
    command_message(
        "_result",
        transaction_id,
        0,
        vec![
            V::Object(properties),
            V::object([
                ("level", V::String("status".into())),
                ("code", V::String("NetConnection.Connect.Success".into())),
                ("description", V::String("Connection succeeded".into())),
                ("objectEncoding", V::Number(0.0)),
            ]),
        ],
    )
}

pub fn create_stream_result(transaction_id: f64, stream_id: u32) -> Result<Message> {
    command_message(
        "_result",
        transaction_id,
        0,
        vec![amf0::Value::Null, amf0::Value::Number(stream_id as f64)],
    )
}

pub fn on_status(stream_id: u32, code: &str, description: &str) -> Result<Message> {
    use amf0::Value as V;
    command_message(
        "onStatus",
        0.0,
        stream_id,
        vec![
            V::Null,
            V::object([
                (
                    "level",
                    V::String(
                        if code.ends_with("Failed")
                            || code.ends_with("BadName")
                            || code.ends_with("Rejected")
                        {
                            "error"
                        } else {
                            "status"
                        }
                        .into(),
                    ),
                ),
                ("code", V::String(code.into())),
                ("description", V::String(description.into())),
            ]),
        ],
    )
}
