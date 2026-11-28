"""Argument, configuration and verdict rules of scripts/bench.py (AGY I24)."""
import contextlib
import io
import unittest

import bench

MAX_DELAY_MS = 600_000  # crates/core/src/config.rs


class BenchRulesTests(unittest.TestCase):
    def parse(self, *argv):
        with contextlib.redirect_stderr(io.StringIO()):
            return bench.parse_args(list(argv))

    def test_delay_must_be_between_1_and_600_seconds(self):
        for delay in ("0", "601", "-5"):
            with self.subTest(delay=delay), self.assertRaises(SystemExit):
                self.parse("--delay", delay, "--duration", "900")
        self.assertEqual(self.parse("--delay", "600", "--duration", "615").delay, 600)
        self.assertEqual(self.parse("--delay", "1", "--duration", "16").delay, 1)

    def test_buffer_never_exceeds_the_engine_maximum(self):
        # A config.json above MAX_DELAY_MS is quarantined and the engine starts on defaults.
        for delay in (1, 30, 570, 571, 600):
            with self.subTest(delay=delay):
                buffer_ms = bench.preferences(delay, 256 * 1024 * 1024)["buffer_ms"]
                self.assertLessEqual(buffer_ms, MAX_DELAY_MS)
                self.assertGreaterEqual(buffer_ms, delay * 1000)

    def test_route_ports_are_distinct(self):
        ports = bench.free_ports(16)
        self.assertEqual(len(ports), 16)
        self.assertEqual(len(set(ports)), 16)

    def test_failed_publisher_or_empty_steady_window_fails_the_run(self):
        steady = [{"t": 40.0}]
        self.assertIsNone(bench.verdict([0, 0], steady))
        self.assertIn("publisher", bench.verdict([0, 1], steady))
        self.assertIn("publisher", bench.verdict([None], steady))
        self.assertIn("steady", bench.verdict([0], []))


if __name__ == "__main__":
    unittest.main()
