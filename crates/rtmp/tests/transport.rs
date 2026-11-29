//! Coalesced writes, configurable partial-message budget, ACK sequence wrap.
use bytes::Bytes;
use open_delay_rtmp::{
    encode_message, AckTracker, ChunkDecoder, ChunkReader, ChunkWriter, Error, Message,
    DEFAULT_MAX_PARTIAL_BYTES,
};
use std::{
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::AsyncWrite;

/// Records every `poll_write` call and accepts all bytes at once.
#[derive(Default)]
struct CountingWriter {
    writes: usize,
    bytes: Vec<u8>,
}
impl AsyncWrite for CountingWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.writes += 1;
        self.bytes.extend_from_slice(buf);
        Poll::Ready(Ok(buf.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

fn message(csid: u32, timestamp: u32, len: usize) -> Message {
    Message {
        csid,
        timestamp,
        type_id: 9,
        stream_id: 1,
        payload: Bytes::from((0..len).map(|i| i as u8).collect::<Vec<_>>()),
    }
}

#[tokio::test]
async fn multi_chunk_message_is_written_in_a_single_call() {
    for (value, chunk) in [
        (message(6, 1000, 1000), 128u32),
        (message(6, 0x01ff_ffff, 1000), 128), // extended timestamp on every chunk
        (message(400, 5, 70_000), 4096),      // 3-byte basic header
        (message(6, 5, 10), 128),             // single chunk
    ] {
        let mut writer = ChunkWriter::new(CountingWriter::default());
        writer.set_chunk_size(chunk).unwrap();
        writer.write_message(&value).await.unwrap();
        writer.write_message(&value).await.unwrap();
        let sent = writer.bytes_sent;
        let inner = writer.into_inner();
        assert_eq!(inner.writes, 2, "one write per message");
        let expected = encode_message(&value, chunk).unwrap();
        assert_eq!(inner.bytes, [expected.clone(), expected].concat());
        assert_eq!(sent, inner.bytes.len() as u64);
    }
}

#[test]
fn partial_message_budget_defaults_to_32_mib() {
    assert_eq!(DEFAULT_MAX_PARTIAL_BYTES, 32 * 1024 * 1024);
    assert_eq!(
        ChunkDecoder::new().max_partial_bytes(),
        DEFAULT_MAX_PARTIAL_BYTES
    );
}

#[test]
fn partial_message_budget_is_configurable_per_decoder() {
    // A 1000-byte message in 128-byte chunks, never completed.
    let bytes = encode_message(&message(6, 0, 1000), 128).unwrap();
    let partial = &bytes[..bytes.len() - 10];

    let mut roomy = ChunkDecoder::new();
    roomy.feed(partial).unwrap();
    assert!(roomy.next_message().unwrap().is_none());

    let mut tight = ChunkDecoder::with_max_partial_bytes(512);
    assert_eq!(tight.max_partial_bytes(), 512);
    // Raw input above the budget is refused before buffering.
    assert!(matches!(tight.feed(&[0; 513]), Err(Error::Limit(_))));
    let mut tight = ChunkDecoder::with_max_partial_bytes(512);
    let mut failed = false;
    for piece in partial.chunks(64) {
        if tight.feed(piece).is_err() {
            failed = true;
            break;
        }
        match tight.next_message() {
            Ok(None) => {}
            Err(Error::Limit(_)) => {
                failed = true;
                break;
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(tight.buffered_bytes() <= 512);
    }
    assert!(failed, "assembled payload must not exceed 512 bytes");

    let mut set = ChunkDecoder::new();
    set.set_max_partial_bytes(4096);
    set.feed(&bytes).unwrap();
    assert_eq!(set.next_message().unwrap().unwrap().payload.len(), 1000);
}

/// A large keyframe (4K) well above 4 MiB must pass the LAN budget.
#[tokio::test]
async fn lan_budget_accepts_a_large_keyframe() {
    let value = message(6, 0, 6 * 1024 * 1024);
    let bytes = encode_message(&value, 128).unwrap();
    let mut reader =
        ChunkReader::with_max_partial_bytes(&bytes[..], open_delay_rtmp::LAN_MAX_PARTIAL_BYTES);
    assert_eq!(reader.read_message().await.unwrap(), value);
}

#[tokio::test]
async fn small_budget_accepts_individually_fitting_messages() {
    let value = message(6, 0, 200);
    let bytes = encode_message(&value, 128).unwrap().repeat(3);
    let mut reader = ChunkReader::with_max_partial_bytes(&bytes[..], 256);
    for _ in 0..3 {
        assert_eq!(reader.read_message().await.unwrap(), value);
    }
}

#[tokio::test]
async fn chunk_reader_applies_the_configured_budget() {
    let bytes = encode_message(&message(6, 0, 2000), 128).unwrap();
    let mut reader = ChunkReader::with_max_partial_bytes(&bytes[..], 1024);
    assert!(matches!(reader.read_message().await, Err(Error::Limit(_))));
    let mut reader = ChunkReader::new(&bytes[..]);
    reader.set_max_partial_bytes(4096);
    assert_eq!(reader.read_message().await.unwrap().payload.len(), 2000);
}

#[test]
fn acknowledgement_sequence_wraps_modulo_2_pow_32() {
    let mut ack = AckTracker::new(10);
    let boundary = 1u64 << 32;
    assert_eq!(ack.poll(boundary - 4), Some(u32::MAX - 3));
    assert_eq!(ack.poll(boundary + 5), None);
    assert_eq!(ack.poll(boundary + 6), Some(6));
    assert_eq!(ack.poll(boundary + 15), None);
    assert_eq!(ack.poll(boundary + 16), Some(16));
    assert_eq!(AckTracker::sequence_number(u32::MAX as u64 + 1), 0);
    assert_eq!(AckTracker::sequence_number(u32::MAX as u64), u32::MAX);
    let message = AckTracker::acknowledgement(7);
    assert_eq!(message.type_id, open_delay_rtmp::ACKNOWLEDGEMENT);
    assert_eq!(&message.payload[..], &7u32.to_be_bytes());
}

#[test]
fn acknowledgement_window_zero_disables_and_can_change() {
    let mut ack = AckTracker::new(0);
    assert_eq!(ack.poll(u64::MAX / 2), None);
    ack.set_window(10);
    assert_eq!(ack.window(), 10);
    assert_eq!(ack.poll(u64::MAX / 2), Some((u64::MAX / 2) as u32));
    assert_eq!(ack.poll(u64::MAX / 2 + 4), None);
    assert_eq!(
        ack.poll(u64::MAX / 2 + 10),
        Some((u64::MAX / 2 + 10) as u32)
    );
}

/// An Enhanced RTMP server states its codecs in the connect properties
/// object; the plain result is unchanged.
#[test]
fn connect_result_carries_extra_enhanced_properties() {
    use open_delay_rtmp::amf0::{self, Value};
    let plain = amf0::command(&open_delay_rtmp::connect_result(1.0).unwrap()).unwrap();
    let extended = amf0::command(
        &open_delay_rtmp::connect_result_with(1.0, vec![("capsEx".to_owned(), Value::Number(4.0))])
            .unwrap(),
    )
    .unwrap();
    assert_eq!(plain.arguments[1], extended.arguments[1]);
    assert_eq!(plain.arguments[0].get("capsEx"), None);
    assert_eq!(
        extended.arguments[0].get("capsEx"),
        Some(&Value::Number(4.0))
    );
    assert_eq!(
        extended.arguments[0].get("fmsVer"),
        plain.arguments[0].get("fmsVer")
    );
}
