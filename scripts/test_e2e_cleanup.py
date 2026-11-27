"""Cleanup helpers shared by the loopback end-to-end scripts in tests/ (TR3, TR4)."""
import io
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import urllib.error

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tests'))
import e2e_cleanup  # noqa: E402


class FakeProcess:
    """`wait` raises TimeoutExpired until `exits_after` (None, 'terminate' or 'kill') happened."""

    def __init__(self, exits_after):
        self.exits_after, self.calls, self.returncode = exits_after, [], None

    def poll(self):
        return self.returncode

    def wait(self, timeout=None):
        self.calls.append(('wait', timeout))
        if self.exits_after is None or self.exits_after in [c[0] for c in self.calls]:
            self.returncode = 0
            return 0
        raise subprocess.TimeoutExpired('engine', timeout)

    def terminate(self):
        self.calls.append(('terminate',))

    def kill(self):
        self.calls.append(('kill',))


def refused(code):
    def call():
        raise urllib.error.HTTPError('http://127.0.0.1/api/v1/shutdown', code, 'Conflict', {}, io.BytesIO(b'{}'))
    return call


class ShutdownTests(unittest.TestCase):
    def test_http_refusal_is_reported_and_fails(self):
        lines = []
        with self.assertRaisesRegex(AssertionError, 'HTTP 409'):
            e2e_cleanup.request_shutdown(refused(409), lines.append)
        self.assertTrue(any('409' in line for line in lines))

    def test_lost_connection_is_only_reported(self):
        lines = []
        def call():
            raise ConnectionResetError('engine gone')
        e2e_cleanup.request_shutdown(call, lines.append)
        self.assertTrue(any('ConnectionResetError' in line for line in lines))

    def test_accepted_shutdown_is_silent(self):
        lines = []
        e2e_cleanup.request_shutdown(lambda: {'success': True}, lines.append)
        self.assertEqual(lines, [])


class StopProcessTests(unittest.TestCase):
    def test_exit_in_time_needs_nothing(self):
        proc, lines = FakeProcess(None), []
        e2e_cleanup.stop_process(proc, 'service', lines.append)
        self.assertEqual([c[0] for c in proc.calls], ['wait'])
        self.assertEqual(lines, [])

    def test_timeout_is_traced_then_terminate_then_kill(self):
        proc, lines = FakeProcess('kill'), []
        e2e_cleanup.stop_process(proc, 'service', lines.append)
        self.assertEqual([c[0] for c in proc.calls], ['wait', 'terminate', 'wait', 'kill', 'wait'])
        self.assertEqual(len(lines), 2)
        self.assertTrue(all('service' in line for line in lines))


class CleanupTests(unittest.TestCase):
    def test_every_step_runs_and_failures_are_raised_at_the_end(self):
        ran, lines = [], []
        cleanup = e2e_cleanup.Cleanup(lines.append)
        cleanup.step('shutdown', refused(409))
        cleanup.step('second', lambda: ran.append('second'))
        self.assertEqual(ran, ['second'])
        with self.assertRaisesRegex(AssertionError, 'shutdown'):
            cleanup.finish()

    def test_finish_keeps_the_original_failure(self):
        cleanup = e2e_cleanup.Cleanup(lambda line: None)
        cleanup.step('shutdown', refused(500))
        try:
            try:
                raise ValueError('test failure')
            finally:
                cleanup.finish()  # does not replace the in-flight ValueError
        except ValueError:
            pass


class HistoryRingTests(unittest.TestCase):
    def test_locked_ring_is_retried_three_times_200ms_apart(self):
        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp)
            ring = state / 'history-1.ring'
            ring.write_bytes(b'x')
            failures, sleeps, lines = [PermissionError('locked'), PermissionError('locked')], [], []
            real_unlink = Path.unlink
            def unlink(path, *args, **kwargs):
                if failures:
                    raise failures.pop(0)
                return real_unlink(path, *args, **kwargs)
            original, Path.unlink = Path.unlink, unlink
            try:
                e2e_cleanup.remove_history_rings(state, lines.append, sleep=sleeps.append)
            finally:
                Path.unlink = original
            self.assertFalse(ring.exists())
            self.assertEqual(sleeps, [0.2, 0.2])
            self.assertEqual(lines, [])

    def test_ring_still_locked_after_three_attempts_is_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp)
            (state / 'history-1.ring').write_bytes(b'x')
            attempts, sleeps, lines = [], [], []
            def unlink(path, *args, **kwargs):
                attempts.append(path.name)
                raise PermissionError('locked')
            original, Path.unlink = Path.unlink, unlink
            try:
                e2e_cleanup.remove_history_rings(state, lines.append, sleep=sleeps.append)
            finally:
                Path.unlink = original
            self.assertEqual(len(attempts), 3)
            self.assertEqual(sleeps, [0.2, 0.2])
            self.assertTrue(any('history-1.ring' in line for line in lines))


if __name__ == '__main__':
    unittest.main()
