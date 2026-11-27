"""Cleanup steps shared by the loopback end-to-end scripts (TR3, TR4).

A refused graceful shutdown fails the run; only a lost connection (the engine is already gone)
is tolerated. Every wait that times out is reported before escalating to terminate, then kill.
"""
import subprocess
import sys
import time
import urllib.error


def request_shutdown(call, report=print):
    """Ask the engine to stop. `call` performs the POST; raises AssertionError on an HTTP refusal."""
    try:
        call()
    except urllib.error.HTTPError as error:  # an OSError subclass: must come first
        report(f'Graceful shutdown refused: HTTP {error.code}')
        raise AssertionError(f'Graceful shutdown refused (HTTP {error.code})') from None
    except OSError as error:
        report(f'Graceful shutdown request interrupted (engine gone?): {type(error).__name__}')


def stop_process(proc, name, report=print, wait=5, grace=5):
    """Wait for `proc`; on timeout report it, terminate, and kill if it still does not exit."""
    try:
        proc.wait(timeout=wait)
        return
    except subprocess.TimeoutExpired:
        report(f'{name} still running after {wait} s: terminating')
    proc.terminate()
    try:
        proc.wait(timeout=grace)
        return
    except subprocess.TimeoutExpired:
        report(f'{name} still running after terminate: killing')
    proc.kill()
    proc.wait(timeout=grace)


def remove_history_rings(state, report=print, attempts=3, delay=.2, sleep=time.sleep):
    # The engine removes its ring on a graceful stop; a killed one leaves it, and Windows may
    # hold it briefly after the process exits. Only this run's state directory, only ring files.
    for ring in state.glob('history-*.ring'):
        for attempt in range(1, attempts + 1):
            try:
                ring.unlink()
                break
            except FileNotFoundError:
                break
            except OSError as error:
                if attempt == attempts:
                    report(f'History ring not removed: {ring.name} {type(error).__name__}')
                else:
                    sleep(delay)


class Cleanup:
    """Runs each cleanup step in its own try; `finish()` fails the run if a step failed,
    unless another exception is already propagating (that one is kept)."""

    def __init__(self, report=print):
        self.report, self.errors = report, []

    def step(self, label, function, *args, **kwargs):
        try:
            function(*args, **kwargs)
        except Exception as error:  # report, keep cleaning up
            self.report(f'Cleanup step {label} failed: {type(error).__name__}: {error}')
            self.errors.append(f'{label}: {type(error).__name__}: {error}')

    def finish(self):
        if self.errors and sys.exc_info()[1] is None:
            raise AssertionError('Cleanup failed: ' + '; '.join(self.errors))
