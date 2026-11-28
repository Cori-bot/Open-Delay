"""Pure packet analysis shared by the loopback E2E scripts (AGY I25, Mineur 11).

Packets are ffprobe `-show_packets -show_data_hash` entries
({stream_index, dts_time, data_hash, ...}); a mapping is {output, source}: the
DTS of a captured packet and the DTS of the identical payload in the fixture.
"""
import collections

# Half a 30 fps frame: DTS are millisecond-rounded, consecutive frames 33 ms apart.
CONTINUITY_S = .012
JUMP_S = .3


def dts_order(packets):
    """Per stream_index: DTS regressions (<) and non-increasing DTS (<=, duplicates included)."""
    last, regressions, non_increasing = {}, 0, 0
    for packet in packets:
        index, dts = packet['stream_index'], float(packet['dts_time'])
        if index in last:
            regressions += dts < last[index]
            non_increasing += dts <= last[index]
        last[index] = dts
    return {'regressions': regressions, 'non_increasing': non_increasing}


def match_payloads(source_packets, capture_packets, tolerance=CONTINUITY_S):
    """Map every captured packet to its source DTS, stream by stream (stream_index).

    A payload repeated in the source (SVT-AV1 emits identical 5-byte
    show_existing_frame packets) is resolved by continuity: the candidate that
    continues the previous mapping of the same stream (same output and source
    DTS step). Cuts land on keyframes, whose payloads are unique, so a repeated
    payload always follows a mapping of its own segment. A repeated payload
    without exactly one continuous candidate stays ambiguous.
    """
    source = collections.defaultdict(list)
    for packet in source_packets:
        source[(packet['stream_index'], packet['data_hash'])].append(float(packet['dts_time']))
    mappings = collections.defaultdict(list)
    unmatched = ambiguous = resolved = 0
    for packet in capture_packets:
        index, dts = packet['stream_index'], float(packet['dts_time'])
        candidates = source.get((index, packet['data_hash']), [])
        if not candidates:
            unmatched += 1
            continue
        if len(candidates) > 1:
            previous = mappings[index][-1] if mappings[index] else None
            predicted = None if previous is None else previous['source'] + dts - previous['output']
            candidates = [] if predicted is None else [c for c in candidates if abs(c - predicted) <= tolerance]
            if len(candidates) != 1:
                ambiguous += 1
                continue
            resolved += 1
        mappings[index].append({'output': dts, 'source': candidates[0]})
    return {'mappings': mappings, 'unmatched': unmatched, 'ambiguous': ambiguous, 'resolved_repeated': resolved}


def forward_jumps(video, threshold=JUMP_S):
    """(before, after) pairs where the source jumps forward: dump, panic, return to live."""
    return [(a, b) for a, b in zip(video, video[1:]) if b['source'] - a['source'] > threshold]


def delayed_after_command(dump_jump, dump_sent_s, panic_jump, panic_sent_s):
    """Seconds of delayed output emitted after the panic command (K6: about 0).

    Output DTS advance with wall time while delayed packets flow; the dump is
    executed at once (its keyframe is already in history), so its last delayed
    packet calibrates output time against the command clock. A panic that kept
    the delayed segment running until the live keyframe (go_live semantics)
    puts its last delayed packet that wait later than the command.
    """
    offset = dump_jump[0]['output'] - dump_sent_s
    return panic_jump[0]['output'] - (panic_sent_s + offset)
