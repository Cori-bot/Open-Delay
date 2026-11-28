//! RTMP Aggregate messages (type 22): FLV-tagged sub-messages.
use open_delay_rtmp::{self as rtmp, Message};

fn tag(type_id: u8, timestamp: u32, payload: &[u8], back_pointer: Option<u32>) -> Vec<u8> {
    let size = payload.len() as u32;
    let mut tag = vec![type_id];
    tag.extend_from_slice(&size.to_be_bytes()[1..]);
    tag.extend_from_slice(&timestamp.to_be_bytes()[1..]);
    tag.push((timestamp >> 24) as u8);
    tag.extend_from_slice(&[0, 0, 0]);
    tag.extend_from_slice(payload);
    tag.extend_from_slice(&back_pointer.unwrap_or(11 + size).to_be_bytes());
    tag
}

fn aggregate(timestamp: u32, payload: Vec<u8>) -> Message {
    Message {
        csid: 5,
        timestamp,
        type_id: rtmp::AGGREGATE,
        stream_id: 1,
        payload: payload.into(),
    }
}

#[test]
fn aggregate_is_split_on_the_message_clock() {
    // Tag clock starts at 0x0100_0010 (extended byte used): only the
    // differences to the first tag count, on the aggregate's own timestamp.
    let mut payload = tag(rtmp::VIDEO, 0x0100_0010, &[0x17, 1, 0, 0, 0, 9], None);
    payload.extend(tag(rtmp::AUDIO, 0x0100_0025, &[0xaf, 1, 7], None));
    payload.extend(tag(rtmp::DATA_AMF0, 0x0100_0030, &[2, 0, 1, b'x'], None));
    let parts = rtmp::split_aggregate(&aggregate(5000, payload)).unwrap();
    let summary: Vec<(u8, u32, Vec<u8>)> = parts
        .iter()
        .map(|part| (part.type_id, part.timestamp, part.payload.to_vec()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (rtmp::VIDEO, 5000, vec![0x17, 1, 0, 0, 0, 9]),
            (rtmp::AUDIO, 5021, vec![0xaf, 1, 7]),
            (rtmp::DATA_AMF0, 5032, vec![2, 0, 1, b'x']),
        ]
    );
    assert!(parts
        .iter()
        .all(|part| part.stream_id == 1 && part.csid == 5));
}

#[test]
fn malformed_aggregates_are_refused() {
    let good = tag(rtmp::VIDEO, 0, &[0x17, 1, 0, 0, 0], None);
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("truncated header", good[..7].to_vec()),
        ("truncated body", good[..good.len() - 6].to_vec()),
        ("missing back pointer", good[..good.len() - 4].to_vec()),
        (
            "wrong back pointer",
            tag(rtmp::VIDEO, 0, &[0x17, 1, 0, 0, 0], Some(3)),
        ),
        ("nested aggregate", tag(rtmp::AGGREGATE, 0, &good, None)),
        (
            "command inside",
            tag(rtmp::COMMAND_AMF0, 0, &[2, 0, 0], None),
        ),
        ("empty sub-message", tag(rtmp::AUDIO, 0, &[], None)),
    ];
    for (name, payload) in cases {
        assert!(
            rtmp::split_aggregate(&aggregate(0, payload)).is_err(),
            "{name} accepted"
        );
    }
}

/// SR5: an aggregate carries at most 1024 sub-messages; one more is refused
/// with an explicit resource-limit error instead of a huge allocation.
#[test]
fn aggregate_sub_messages_are_capped() {
    let one = tag(rtmp::AUDIO, 0, &[0xaf, 1], None);
    let at_limit: Vec<u8> = one.iter().copied().cycle().take(one.len() * 1024).collect();
    assert_eq!(
        rtmp::split_aggregate(&aggregate(0, at_limit))
            .unwrap()
            .len(),
        1024
    );
    let over: Vec<u8> = one.iter().copied().cycle().take(one.len() * 1025).collect();
    let error = rtmp::split_aggregate(&aggregate(0, over)).unwrap_err();
    assert!(matches!(error, rtmp::Error::Limit(_)), "{error}");
    assert!(error.to_string().contains("1024"), "{error}");
}
