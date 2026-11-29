"""Measure protection after a source reconnect with FFmpeg on loopback.

Each source packet is timestamped as the paced FLV fixture is fed to FFmpeg.
The receiving FFmpeg writes FLV packets to a flushed pipe. Payload hashes link
those packets to the source clock independently of RTMP timestamp rebasing.
Manual qualification of the engine (needs FFmpeg/ffprobe and a built open-delay-service); not run in CI.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import datetime
import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
from threading import Event
import time
import urllib.request

sys.path.insert(0, str(Path(__file__).resolve().parent))  # also when loaded by file path
from e2e_cleanup import remove_history_rings, request_shutdown, stop_process  # noqa: E402


DELAY_MS = 4000
FLAGS = subprocess.CREATE_NO_WINDOW if os.name == 'nt' else 0
HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def flv_header(stream):
    header = stream.read(9)
    assert len(header) == 9 and header[:3] == b'FLV', 'Missing FLV header'
    offset = int.from_bytes(header[5:9], 'big')
    return header + stream.read(offset - 9 + 4)


def flv_tags(stream):
    while header := stream.read(11):
        assert len(header) == 11, 'Truncated FLV tag header'
        size = int.from_bytes(header[1:4], 'big')
        body = stream.read(size + 4)
        assert len(body) == size + 4, 'Truncated FLV tag'
        dts_ms = int.from_bytes(header[4:7], 'big') | header[7] << 24
        payload = body[:size]
        track = {8: 'audio', 9: 'video'}.get(header[0])
        # AAC and AVC packet type 1 is media. Exclude codec setup and end tags.
        digest = hashlib.sha256(payload).hexdigest() if track and payload[1:2] == b'\x01' else None
        yield dts_ms, track, digest, header + body


def feed_fixture(pipe, header, tags, sent, finished):
    try:
        with pipe:
            pipe.write(header)
            start = time.monotonic_ns()
            for dts_ms, track, digest, tag in tags:
                deadline = start + dts_ms * 1_000_000
                if finished.wait(max(0, (deadline - time.monotonic_ns()) / 1e9)):
                    return
                if digest is not None:
                    sent[track, digest] = time.monotonic_ns()
                pipe.write(tag)
                pipe.flush()
    except OSError:
        # A closed pipe can also raise EINVAL on Windows after terminating FFmpeg.
        if not finished.is_set():
            raise


def receive_packets(pipe):
    with pipe:
        flv_header(pipe)
        return [(track, digest, time.monotonic_ns())
                for _, track, digest, _ in flv_tags(pipe) if digest is not None]


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            print('Process ignored terminate, killing:', process.args[0], flush=True)
            process.kill()
            process.wait(timeout=5)


def spawn(stack, run, name, argv, **pipes):
    log = stack.enter_context((run / f'{name}.log').open('wb'))
    process = subprocess.Popen(argv, stderr=log, creationflags=FLAGS, **pipes)
    stack.callback(stop, process)
    return process


def api(base, token, path, body=None):
    headers = {'Origin': base, 'Content-Type': 'application/json'}
    if token:
        headers['X-OpenDelay-Token'] = token
    request = urllib.request.Request(base + '/api/v1' + path,
                                     data=None if body is None else json.dumps(body).encode(),
                                     headers=headers)
    with HTTP.open(request, timeout=5) as response:
        return json.load(response)


def shutdown(base, token):
    # An HTTP refusal fails the run; only a lost connection is tolerated.
    request_shutdown(lambda: api(base, token, '/shutdown', {'force': True}),
                     lambda line: print(line, flush=True))


def wait_for(label, read, ready, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = read()
        if ready(value):
            return value
        time.sleep(.05)
    raise AssertionError(f'Timed out waiting for {label}; last value: {value}')


def verify_reconnect(args, root, mode, header, tags):
    run = root / mode
    run.mkdir()
    with socket.socket() as reserve:
        reserve.bind(('127.0.0.1', 0))
        port = reserve.getsockname()[1]
    state = run / 'state'
    state.mkdir()
    endpoint = f'rtmp://127.0.0.1:{port}/test'
    (state / 'config.json').write_text(json.dumps({
        'preferences': {'mode': mode, 'buffer_ms': DELAY_MS, 'disk_bytes': 64 * 1024 * 1024,
                        'cache_bytes': 8 * 1024 * 1024, 'api_port': 0, 'rtmp_port': 0},
        'routes': [{'id': 'custom', 'name': 'Loopback test', 'platform': 'custom', 'local_app': 'test',
                    'upstream_url': endpoint, 'enabled': True, 'include_in_group': True}],
    }), encoding='utf-8')

    ffmpeg = [str(args.ffmpeg.resolve()), '-hide_banner', '-loglevel', 'warning']
    with ThreadPoolExecutor(max_workers=2) as workers, ExitStack() as processes:
        # Registered first, so it runs after every process of this run has stopped.
        processes.callback(remove_history_rings, state)
        service = spawn(processes, run, 'service', [str(args.service.resolve()), '--data-dir', str(state)],
                        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        runtime_path = state / 'runtime.json'
        wait_for('engine startup', runtime_path.exists, bool)
        assert service.poll() is None, 'Service exited during startup'
        runtime = json.loads(runtime_path.read_text(encoding='utf-8'))
        base = runtime['api_base']
        token = api(base, None, '/session')['token']
        def shutdown_service():
            try:
                shutdown(base, token)
            finally:
                stop_process(service, 'service', lambda line: print(line, flush=True))

        processes.callback(shutdown_service)
        source_url = f"rtmp://127.0.0.1:{runtime['rtmp_port']}/test/key"

        def route():
            return next(item for item in api(base, token, '/status')['routes'] if item['id'] == 'custom')

        def sink(name, output):
            return spawn(processes, run, name, [*ffmpeg, '-listen', '1', '-probesize', '65536',
                '-analyzeduration', '100000', '-i', endpoint + '/key', '-map', '0:v:0', '-map', '0:a:0',
                '-c', 'copy', '-max_interleave_delta', '1', '-flush_packets', '1', '-f', 'flv', output],
                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE if output == 'pipe:1' else subprocess.DEVNULL)

        def publish(name, sent):
            process = spawn(processes, run, name, [*ffmpeg, '-probesize', '65536', '-analyzeduration', '100000',
                '-f', 'flv', '-i', 'pipe:0', '-map', '0:v:0', '-map', '0:a:0', '-c', 'copy', '-max_interleave_delta', '1',
                '-flush_packets', '1', '-f', 'flv', source_url], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL)
            finished = Event()
            processes.callback(finished.set)
            feed = workers.submit(feed_fixture, process.stdin, header, tags, sent, finished)

            def disconnect():
                finished.set()
                stop(process)
                feed.result(timeout=5)

            return disconnect

        initial_sink = sink('initial-sink', str(run / 'initial.flv'))
        time.sleep(.35)
        disconnect_initial = publish('initial-source', {})
        wait_for('initial stream and history', route,
                 lambda current: current['bytes_sent'] > 0 and current['buffer']['fill_ms'] >= DELAY_MS)
        response = api(base, token, '/commands', {'id': 'set-protection', 'action': 'set_delay', 'delay_ms': DELAY_MS})
        assert response['success'], response
        protected = wait_for('active initial delay', route, lambda current: current['effective_delay_ms'] >= DELAY_MS)
        disconnect_initial()
        wait_for('source disconnect', route, lambda current: not current['is_connected'])
        initial_sink.wait(timeout=8)
        time.sleep(2)

        resumed_sink = sink('resumed-sink', 'pipe:1')
        capture = workers.submit(receive_packets, resumed_sink.stdout)
        time.sleep(.35)
        sent = {}
        disconnect_resumed = publish('resumed-source', sent)
        wait_for('new generation with the delay restored', route,
                 lambda current: current['generation'] > protected['generation']
                 and current['effective_delay_ms'] >= DELAY_MS and current['bytes_sent'] > 0)
        time.sleep(1.5)
        disconnect_resumed()
        wait_for('resumed source disconnect', route, lambda current: not current['is_connected'])
        resumed_sink.wait(timeout=8)
        received = capture.result(timeout=5)

    result = {}
    for track in ('audio', 'video'):
        delays = [(at - sent[track, digest]) / 1e6 for kind, digest, at in received if kind == track]
        assert delays, f'No {track} packets reached the receiver'
        result[track] = {'packets': len(delays), 'first_delay_ms': round(delays[0], 3),
                         'min_delay_ms': round(min(delays), 3),
                         'under_target': sum(delay < DELAY_MS for delay in delays)}
    (run / 'result.json').write_text(json.dumps(result, indent=2), encoding='utf-8')
    print(json.dumps({'mode': mode, 'run': str(run), **result}), flush=True)
    return all(values['under_target'] == 0 for values in result.values())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--ffmpeg', required=True, type=Path)
    parser.add_argument('--service', type=Path, default=Path('target/debug/open-delay-service.exe'))
    parser.add_argument('--mode', choices=['instant', 'overlay', 'both'], default='both')
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1] / '.local/publisher-reconnect-tests'
    root /= datetime.datetime.now().strftime('%Y%m%d-%H%M%S-%f')
    root.mkdir(parents=True)
    fixture = root / 'source.flv'
    with (root / 'fixture.log').open('wb') as log:
        subprocess.run([str(args.ffmpeg.resolve()), '-hide_banner', '-loglevel', 'error', '-f', 'lavfi',
            '-i', 'testsrc2=size=640x360:rate=30', '-f', 'lavfi',
            '-i', 'aevalsrc=0.12*sin(2*PI*(260*t+13*t*t)):s=48000', '-t', '18',
            '-c:v', 'libx264', '-preset', 'ultrafast', '-g', '60', '-bf', '0', '-c:a', 'aac',
            '-f', 'flv', str(fixture)], check=True, stderr=log, creationflags=FLAGS)
    with fixture.open('rb') as source:
        header = flv_header(source)
        tags = list(flv_tags(source))
    unique = {(track, digest) for _, track, digest, _ in tags if digest is not None}
    assert len(unique) == sum(digest is not None for _, _, digest, _ in tags), 'Ambiguous fixture payloads'
    modes = ('instant', 'overlay') if args.mode == 'both' else (args.mode,)
    failed = [mode for mode in modes if not verify_reconnect(args, root, mode, header, tags)]
    assert not failed, f'Receiver got media before {DELAY_MS} ms of protection in {", ".join(failed)}'


if __name__ == '__main__':
    main()
