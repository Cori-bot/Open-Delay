"""Reproducible synthetic loopback test; no screen capture or platform keys.

Requires a separately installed FFmpeg/ffprobe and a built open-delay-service.
Outputs remain in ignored .local/. Does not alter OBS.
Manual qualification of the engine (needs FFmpeg/ffprobe and a built open-delay-service); not run in CI.
"""
import argparse
import collections
import datetime
import json
import os
from pathlib import Path
import socket
import subprocess
import time
import urllib.request

from e2e_cleanup import Cleanup, remove_history_rings, request_shutdown, stop_process
from media_analysis import dts_order, delayed_after_command, forward_jumps, match_payloads

parser = argparse.ArgumentParser()
parser.add_argument('--ffmpeg', required=True, type=Path)
parser.add_argument('--service', type=Path, default=Path('target/debug/open-delay-service.exe'))
parser.add_argument('--mode', choices=['instant', 'overlay'], default='instant')
parser.add_argument('--bframes', type=int, default=0,
    help='B-frames between references in the fixture (x264 -bf); 2 mirrors OBS/x264 main/high')
parser.add_argument('--codec', choices=['h264', 'hevc', 'av1'], default='h264',
    help='Fixture video codec; hevc/av1 are published as Enhanced RTMP (hvc1/av01)')
parser.add_argument('--audio', choices=['aac', 'opus'], default='aac',
    help='Fixture audio codec; opus is published as Enhanced RTMP audio (ExHeader Opus)')
parser.add_argument('--tracks', type=int, choices=[1, 2], default=1,
    help='Video and audio tracks; 2 publishes E-RTMP multitrack (track 1: other rendition/bitrate)')
parser.add_argument('--k6', action='store_true',
    help='Instant mode: delay 5 s, dump 2 s, then panic; checks that no payload of the cut is captured')
args = parser.parse_args()
assert not (args.k6 and args.mode != 'instant'), '--k6 runs in instant mode'
root = Path(__file__).resolve().parents[1]
run = root / '.local/media-tests' / (args.mode + ('' if args.codec == 'h264' else '-' + args.codec) + (f'-bf{args.bframes}' if args.bframes else '') + ('' if args.audio == 'aac' else '-' + args.audio) + (f'-tracks{args.tracks}' if args.tracks > 1 else '') + ('-k6' if args.k6 else '') + '-' + datetime.datetime.now().strftime('%Y%m%d-%H%M%S'))
run.mkdir(parents=True)
ffmpeg = str(args.ffmpeg.resolve())
ffprobe = str(args.ffmpeg.resolve().with_name('ffprobe.exe' if os.name == 'nt' else 'ffprobe'))
processes, logs = [], []
base, token = '', None
sent_at = {}  # command name -> seconds since publisher start, taken right before the POST
http = urllib.request.build_opener(urllib.request.ProxyHandler({}))
flags = subprocess.CREATE_NO_WINDOW if os.name == 'nt' else 0

def spawn(name, argv):
    log = (run / (name + '.log')).open('wb')
    logs.append(log)
    proc = subprocess.Popen(argv, stdout=log, stderr=log, stdin=subprocess.DEVNULL, creationflags=flags)
    processes.append(proc)
    return proc


def api(path, body=None):
    request = urllib.request.Request(base + '/api/v1' + path,
        data=None if body is None else json.dumps(body).encode(),
        headers={'Origin': base, 'Content-Type': 'application/json', **({'X-OpenDelay-Token': token} if token else {})})
    with http.open(request, timeout=5) as response:
        return json.load(response)

def packets(path):
    completed = subprocess.run([ffprobe, '-v', 'error', '-show_packets', '-show_data_hash', 'sha256',
        '-show_entries', 'packet=stream_index,dts_time,pts_time,data_hash', '-of', 'json', str(path)],
        capture_output=True, check=True, creationflags=flags)
    return json.loads(completed.stdout)['packets']

def stream_types(path):
    completed=subprocess.run([ffprobe,'-v','error','-show_entries','stream=index,codec_type','-of','json',str(path)],capture_output=True,check=True,creationflags=flags)
    return {item['index']:item['codec_type'] for item in json.loads(completed.stdout)['streams']}

def analyze(reference, capture):
    source_types=stream_types(reference)
    capture_types=stream_types(capture)
    # Streams are matched by stream_index (renditions of one type differ).
    assert source_types == capture_types, ('stream layout differs', source_types, capture_types)
    captured = packets(capture)
    matched = match_payloads(packets(reference), captured)
    by_stream, unmatched, ambiguous = matched['mappings'], matched['unmatched'], matched['ambiguous']
    # FLV/RTMP muxers (FFmpeg, platforms) require strictly increasing DTS per track.
    order = dts_order(captured)
    regressions, non_increasing = order['regressions'], order['non_increasing']
    # Per output track (stream index): multitrack renditions share DTS/PTS.
    video_pts = collections.Counter()
    reordered = 0
    per_stream = collections.Counter()
    for packet in captured:
        index = packet['stream_index']
        per_stream[index] += 1
        if capture_types[index] == 'video' and packet.get('pts_time') is not None:
            pts = round(float(packet['pts_time']), 3)
            video_pts[(index, pts)] += 1
            reordered += pts != round(float(packet['dts_time']), 3)
    # Cuts are measured on the first video and audio tracks (reference video track 0).
    primary = {kind: min(i for i, t in capture_types.items() if t == kind) for kind in ('video', 'audio')}
    mappings = {'video': by_stream[primary['video']], 'audio': by_stream[primary['audio']]}
    jumps = []
    for previous, current in zip(mappings['video'], mappings['video'][1:]):
        delta = current['source'] - previous['source']
        if delta < -.3 or delta > .3:
            jumps.append({'output': current['output'], 'source_delta': round(delta, 3)})
    audio, video = mappings['audio'], mappings['video']
    audio_jumps=[{'output':b['output'],'source_delta':round(b['source']-a['source'],3)} for a,b in zip(audio,audio[1:]) if abs(b['source']-a['source'])>.3]
    cut_offsets=[min((abs(a['output']-v['output']) for a in audio_jumps if (a['source_delta']<0)==(v['source_delta']<0)),default=float('inf')) for v in jumps]
    vi, offsets = 0, []
    for a in audio:
        while vi + 1 < len(video) and abs(video[vi + 1]['output'] - a['output']) < abs(video[vi]['output'] - a['output']):
            vi += 1
        # A discontinuous source jump changes the mapping at the cut itself.
        # Compare stable intervals; measure inter-track cut timing separately.
        near_cut=any(abs(a['output']-jump['output'])<.1 for jump in jumps+audio_jumps)
        if video and not near_cut and abs(video[vi]['output'] - a['output']) <= .05:
            v = video[vi]
            offsets.append(abs((a['output'] - a['source']) - (v['output'] - v['source'])))
    # -map 0 decodes every track, not only the default v:0/a:0.
    decoded = subprocess.run([ffmpeg, '-v', 'error', '-i', str(capture), '-map', '0', '-f', 'null', '-'], capture_output=True, creationflags=flags)
    (run / 'decode.log').write_bytes(decoded.stderr)
    duplicate_pts = sorted(key for key, count in video_pts.items() if count > 1)
    result = {'unmatched_payloads': unmatched, 'dts_regressions': regressions,
        'dts_non_increasing': non_increasing, 'duplicate_video_pts': duplicate_pts[:20],
        'reordered_video_packets': reordered,
        'ambiguous_payloads': ambiguous, 'resolved_repeated_payloads': matched['resolved_repeated'],
        'unique_video': len(video), 'unique_audio': len(audio),
        'video_jumps': jumps, 'max_av_mapping_offset_s': max(offsets, default=None),
        'audio_jumps':audio_jumps,'max_av_cut_offset_s':max(cut_offsets,default=None),
        'decode_exit': decoded.returncode, 'decode_error_bytes': len(decoded.stderr),
        'packets_per_stream': {str(k): v for k, v in sorted(per_stream.items())}}
    (run / 'analysis.json').write_text(json.dumps(result, indent=2))
    (run / 'mappings.json').write_text(json.dumps({str(k): v for k, v in sorted(by_stream.items())}))
    for kind in ('v', 'a'):
        codecs=subprocess.run([ffprobe,'-v','error','-select_streams',kind,'-show_entries','stream=codec_name','-of','json',str(capture)],capture_output=True,check=True,creationflags=flags)
        result['capture_'+('video' if kind=='v' else 'audio')+'_codec']=[item['codec_name'] for item in json.loads(codecs.stdout)['streams']]
    (run / 'analysis.json').write_text(json.dumps(result, indent=2))
    assert result['capture_video_codec']==[args.codec]*args.tracks, result
    assert result['capture_audio_codec']==[args.audio]*args.tracks, result
    # Multitrack: FFmpeg 9.1's FLV demuxer (the sink) stops delivering an
    # E-RTMP video track > 0 once its SequenceStart is repeated midstream,
    # which every re-anchor does (reproduced by remuxing a plain FLV with a
    # repeated track-1 SequenceStart, without Open-Delay). Track 1 is
    # therefore checked up to the first cut here; its continuity across
    # cuts is covered byte-exactly by engine_faults.rs (C-2).
    assert all(per_stream[i] > 0 for i in capture_types), result
    assert video and audio, 'No uniquely matched A/V packets'
    assert unmatched == 0 and ambiguous == 0 and regressions == 0 and decoded.returncode == 0 and not decoded.stderr, result
    assert non_increasing == 0 and not duplicate_pts, result
    assert not args.bframes or reordered, 'Fixture has no B-frames (PTS == DTS everywhere)'
    assert any(j['source_delta'] < -2 for j in jumps), 'No replay observed'
    assert any(j['source_delta'] > 2 for j in jumps), 'No live-return observed'
    assert offsets and max(offsets) < .08, 'A/V source timeline alignment exceeds 80ms'
    assert cut_offsets and max(cut_offsets)<.08, 'A/V cut boundaries differ by more than 80ms'
    if args.k6:
        # K6 dump: the first forward jump cuts >= 2 s (rounded up to the GOP)
        # and no captured payload, audio or video, comes from inside the cut.
        forward = forward_jumps(video)
        assert len(forward) == 2, ('expected exactly the dump and the panic jumps', forward)
        everything = [m for stream in by_stream.values() for m in stream]
        for name, (before, after) in zip(('dump', 'panic'), forward):
            result[f'k6_{name}_cut_s'] = round(after['source'] - before['source'], 3)
            inside = [m for m in everything if before['source'] + .05 < m['source'] < after['source'] - .05]
            assert not inside, (f'{name}: cut content captured', inside[:5])
        assert result['k6_dump_cut_s'] >= 2, result['k6_dump_cut_s']
        # Panic returns to live (the ~2.5 s of delay left after the dump is skipped)...
        assert result['k6_panic_cut_s'] >= 2, result['k6_panic_cut_s']
        assert not any(b['source'] < a['source'] for a, b in zip(video, video[1:]) if a['output'] >= forward[1][1]['output']), 'Output left live after panic'
        # ...and emits no delayed packet after the command, unlike go_live which
        # keeps the delayed segment running until the live keyframe.
        late = delayed_after_command(forward[0], sent_at['dump2'], forward[1], sent_at['panic'])
        result['k6_delayed_output_after_panic_s'] = round(late, 3)
        assert late <= .15, ('delayed packets emitted after panic', late)
        (run / 'analysis.json').write_text(json.dumps(result, indent=2))
    return result

# FLV carries HEVC/AV1 as Enhanced RTMP (ExHeader + FourCC); the RTMP client
# announces them in its connect (fourCcList) like OBS 30+.
VIDEO_ENCODERS = {
    'h264': ['-c:v', 'libx264', '-preset', 'ultrafast', '-bf', str(args.bframes)],
    # Closed GOP (IDR keyframes) like OBS hardware HEVC encoders: x265 defaults
    # to open GOP, whose RASL frames cannot decode after a cut at a CRA keyframe.
    'hevc': ['-c:v', 'libx265', '-preset', 'ultrafast', '-bf', str(args.bframes), '-x265-params', 'log-level=error:open-gop=0'],
    # AV1 has no B-frame reordering at the container level (PTS == DTS).
    'av1': ['-c:v', 'libsvtav1', '-preset', '12', '-pix_fmt', 'yuv420p'],
}
AUDIO_ENCODERS = {'aac': 'aac', 'opus': 'libopus'}
# FFmpeg announces these FourCCs in its RTMP connect (fourCcList).
ENHANCED_FOURCCS = [{'h264': None, 'hevc': 'hvc1', 'av1': 'av01'}[args.codec], {'aac': None, 'opus': 'Opus'}[args.audio]]
ENHANCED = ['-rtmp_enhanced_codecs', ','.join(f for f in ENHANCED_FOURCCS if f)] if any(ENHANCED_FOURCCS) else []
# Track 1 (multitrack): a second, smaller rendition and a second audio
# bitrate, like Twitch Enhanced Broadcasting renditions; payloads differ.
if args.tracks == 2:
    TRACK_ARGS = ['-filter_complex', '[0:v]split=2[s0][s1];[s0]{d}[v0];[s1]{d},scale=320:180[v1]',
        '-map', '[v0]', '-map', '[v1]', '-map', '1:a', '-map', '1:a']
    TRACK_RATES = ['-b:v:1', '500k', '-b:a:1', '64k']
else:
    TRACK_ARGS, TRACK_RATES = ['-vf', '{d}'], []
assert not (args.codec == 'av1' and args.bframes), 'AV1 fixture has no B-frame reordering'

try:
    fixture = run / 'reference.flv'
    # Video frame count is a visible source clock; chirps make audio payloads non-periodic.
    drawtext = "drawtext=fontfile='C\\:/Windows/Fonts/consola.ttf':text='%{n}':x=20:y=20:fontsize=32:fontcolor=white:box=1:boxcolor=black@0.7" if os.name == 'nt' else "drawtext=text='%{n}':x=20:y=20:fontsize=32:fontcolor=white"
    generated = subprocess.run([ffmpeg, '-hide_banner', '-loglevel', 'error', '-f', 'lavfi', '-i', 'testsrc2=size=640x360:rate=30',
        '-f', 'lavfi', '-i', 'aevalsrc=0.12*sin(2*PI*(260*t+13*t*t))|0.12*sin(2*PI*(390*t+19*t*t)):s=48000',
        '-t', '27', *[part.replace('{d}', drawtext) for part in TRACK_ARGS], *VIDEO_ENCODERS[args.codec], '-b:v', '1500k', '-g', '30',
        '-c:a', AUDIO_ENCODERS[args.audio], '-b:a', '128k', *TRACK_RATES, '-f', 'flv', str(fixture)], capture_output=True, creationflags=flags)
    (run / 'fixture.log').write_bytes(generated.stderr)
    assert generated.returncode == 0, generated.stderr.decode(errors='replace')
    state = run / 'state'
    state.mkdir()
    (state / 'config.json').write_text(json.dumps({
        'preferences': {'disk_bytes': 64 * 1024 * 1024, 'cache_bytes': 8 * 1024 * 1024},
    }), encoding='utf-8')
    service = spawn('service', [str(args.service.resolve()), '--data-dir', str(state), '--api-port', '0', '--rtmp-port', '0'])
    runtime_path = state / 'runtime.json'
    deadline = time.monotonic() + 25
    while not runtime_path.exists():
        assert service.poll() is None, 'Service exited during startup'
        assert time.monotonic() < deadline, 'Service startup timed out'
        time.sleep(.1)
    runtime = json.loads(runtime_path.read_text())
    base = runtime['api_base']
    token = api('/session')['token']
    preferences = api('/preferences')
    preferences.update(mode=args.mode, buffer_ms=3000)
    api('/preferences', preferences)
    with socket.socket() as port_check:
        port_check.bind(('127.0.0.1', 0))
        sink_port = port_check.getsockname()[1]
    route = {'id':'custom','name':'Loopback research','platform':'custom','local_app':'test',
        'upstream_url':f'rtmp://127.0.0.1:{sink_port}/test','enabled':True,'include_in_group':True}
    api('/routes', route)
    sink = spawn('sink', [ffmpeg, '-hide_banner', '-loglevel', 'debug', '-listen', '1', '-i',
        f'rtmp://127.0.0.1:{sink_port}/test/test', '-map', '0', '-c', 'copy', '-f', 'flv', str(run / 'capture.flv')])
    time.sleep(.4)
    publisher = spawn('publisher', [ffmpeg, '-hide_banner', '-loglevel', 'warning', '-re', '-i', str(fixture),
        '-map', '0', '-c', 'copy', '-f', 'flv', *ENHANCED, f"rtmp://127.0.0.1:{runtime['rtmp_port']}/test/test"])
    start, done, events = time.monotonic(), set(), []
    schedule = [(8,'delay5',{'action':'set_delay','delay_ms':5000}), (15,'dump2',{'action':'dump','seconds':2}),
        (21,'panic',{'action':'panic'})] if args.k6 else [(8,'delay3',{'action':'set_delay','delay_ms':3000}), (13,'delay5',{'action':'set_delay','delay_ms':5000}),
        (21,'live',{'action':'go_live'})] if args.mode == 'instant' else [
        (5,'build3',{'action':'set_delay','delay_ms':3000}), (6,'cancel_build',{'action':'go_live'}),
        (11,'build3again',{'action':'set_delay','delay_ms':3000}), (21,'live',{'action':'go_live'})]
    while publisher.poll() is None and time.monotonic() - start < 40:
        elapsed = time.monotonic() - start
        status = api('/status')
        events.append({'elapsed':round(elapsed,3),'status':status})
        (run / 'events.json').write_text(json.dumps(events,indent=2))
        for at, name, command in schedule:
            if elapsed >= at and name not in done:
                sent_at[name] = time.monotonic() - start
                response = api('/commands', dict(id=name,**command))
                events.append({'elapsed':round(elapsed,3),'command':name,'response':response})
                print(json.dumps({'command':name,'success':response['success'],'reason':response.get('reason')}),flush=True)
                assert response['success'], response
                done.add(name)
        time.sleep(.1)
    (run / 'events.json').write_text(json.dumps(events,indent=2))
    publisher.wait(timeout=5)
    sink.wait(timeout=15)
    assert publisher.returncode == 0 and sink.returncode == 0, 'Publisher/sink failed; inspect logs'
    final = api('/status')
    assert not final['is_connected'] and not final['transition_in_progress'], final
    result = analyze(fixture, run / 'capture.flv')
    print(json.dumps({'run':str(run),'result':result}),flush=True)
finally:
    # Each step runs even if a previous one failed; a refused shutdown fails the run.
    report = lambda line: print(line, flush=True)
    cleanup = Cleanup(report)
    if base and token:
        cleanup.step('graceful_shutdown', request_shutdown, lambda: api('/shutdown', {'force': True}), report)
    for proc in reversed(processes):
        cleanup.step(f'stop {Path(proc.args[0]).name}', stop_process, proc, Path(proc.args[0]).name, report, wait=15)
    for log in logs:
        cleanup.step('close log', log.close)
    cleanup.step('remove_history_rings', remove_history_rings, run / 'state', report)
    cleanup.finish()
