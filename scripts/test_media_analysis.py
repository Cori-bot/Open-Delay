"""Packet analysis of the loopback E2E scripts (AGY I25, Mineur 11)."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tests'))
import media_analysis as ma  # noqa: E402

FRAME = 1 / 30


def packet(index, dts, payload):
    return {'stream_index': index, 'dts_time': f'{dts:.6f}', 'data_hash': f'SHA256:{payload}'}


def av1_like(index=0, seconds=4):
    """Unique frames plus a repeated 5-byte show_existing_frame payload (SVT-AV1)."""
    packets = []
    for n in range(int(seconds * 30)):
        packets.append(packet(index, n * FRAME, 'hidden' if n % 2 else f'frame{n}'))
    return packets


class MatchingTests(unittest.TestCase):
    def test_identical_payloads_are_resolved_by_continuity(self):
        source = av1_like()
        # Replay: the capture restarts 1 s back in the source (a delay seek on a keyframe).
        capture = [packet(0, round(p_out, 6), p['data_hash'][7:]) for p_out, p in
                   zip((n * FRAME for n in range(200)), source[:60] + source[30:120])]
        result = ma.match_payloads(source, capture)
        self.assertEqual(result['unmatched'], 0)
        self.assertEqual(result['ambiguous'], 0)
        mapped = [m['source'] for m in result['mappings'][0]]
        self.assertEqual(len(mapped), 150)
        self.assertAlmostEqual(mapped[61], 31 * FRAME, places=3)

    def test_repeated_payload_without_continuity_stays_ambiguous(self):
        source = av1_like()
        capture = [packet(0, 0.0, 'hidden')]
        self.assertEqual(ma.match_payloads(source, capture)['ambiguous'], 1)

    def test_streams_are_matched_by_stream_index_not_by_type(self):
        # Two renditions of the same type: a payload of track 1 is not a match for track 0.
        source = [packet(0, 0.0, 'a'), packet(1, 0.0, 'b')]
        capture = [packet(0, 0.0, 'b'), packet(1, 0.0, 'b')]
        result = ma.match_payloads(source, capture)
        self.assertEqual(result['unmatched'], 1)
        self.assertEqual(list(result['mappings']), [1])

    def test_duplicate_dts_are_reported(self):
        packets = [packet(0, 0.0, 'a'), packet(1, 0.0, 'b'), packet(0, 0.033, 'c'), packet(0, 0.033, 'd'), packet(0, 0.02, 'e')]
        self.assertEqual(ma.dts_order(packets), {'regressions': 1, 'non_increasing': 2})


class PanicTests(unittest.TestCase):
    def timeline(self, panic_wait, delayed_after_panic):
        """Delay 3 s, dump at wall 15 s (instant), panic at wall 21 s; output DTS ~ wall."""
        video, out, src = [], 0.0, 0.0
        def emit(until_out, step=FRAME):
            nonlocal out, src
            while out < until_out - 1e-9:
                video.append({'output': round(out, 3), 'source': round(src, 3)})
                out += step
                src += step
        emit(8.0)
        src -= 3  # delay seek
        emit(15.0)
        src += 2  # dump: instant
        emit(21.0 + (panic_wait if delayed_after_panic else 0))
        src += 1 + (0 if delayed_after_panic else panic_wait)  # back to the live keyframe
        emit(27.0)
        return video

    def test_panic_without_delayed_output_passes(self):
        video = self.timeline(panic_wait=.8, delayed_after_panic=False)
        dump, panic = ma.forward_jumps(video)
        self.assertLessEqual(ma.delayed_after_command(dump, 15.0, panic, 21.0), .05)

    def test_panic_that_behaves_like_go_live_is_detected(self):
        video = self.timeline(panic_wait=.8, delayed_after_panic=True)
        dump, panic = ma.forward_jumps(video)
        self.assertGreater(ma.delayed_after_command(dump, 15.0, panic, 21.0), .7)


if __name__ == '__main__':
    unittest.main()
