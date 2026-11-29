"""Reproducible CPU/RAM benchmark of open-delay-service (C-12).

Synthetic loopback only: FFmpeg publishes a pre-encoded H.264 1080p30
(~6 Mb/s CBR, 2 s GOP) + AAC fixture to each route, every route forwards to
its own local FFmpeg RTMP receiver (`-listen 1`, discarded output), and a
30 s delay is applied. No screen capture, platform or stream key.

Every second the script samples GET /api/v1/metrics (C-8) and /status, and
also reads the service's CPU time directly (Windows GetProcessTimes) so CPU
percentiles use exact 1 s intervals; the API's own cpu_percent is a ~10 s
sliding mean and is reported separately.

Engine data lives in .tmp/bench-<stamp>/ and is deleted at the end, even on
failure; results go to .local/bench/<stamp>/ (bench.json, summary.txt, logs).
The process spawning, API and receiver patterns follow tests/media_e2e.py,
which is a standalone script and therefore not importable.
"""
from __future__ import annotations

import argparse
import contextlib
import ctypes
import datetime
import json
import math
import os
from pathlib import Path
import platform
import shutil
import socket
import subprocess
import sys
import time
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from e2e_cleanup import Cleanup, request_shutdown, stop_process  # noqa: E402
FLAGS = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
FIXTURE_SECONDS = 20
GOP_FRAMES = 60
MAX_DELAY_S = 600  # crates/core/src/config.rs MAX_DELAY_MS; buffer_ms has the same ceiling


def percentile(values: list[float], fraction: float) -> float | None:
    """Nearest-rank percentile."""
    if not values:
        return None
    ordered = sorted(values)
    return ordered[max(0, math.ceil(fraction * len(ordered)) - 1)]


def summarize(values: list[float]) -> dict:
    return {"mean": round(sum(values) / len(values), 3) if values else None,
            "p95": percentile(values, .95), "max": max(values, default=None), "samples": len(values)}


def parse_bitrate(text: str) -> int:
    text = text.strip().lower()
    scale = {"k": 1_000, "m": 1_000_000}.get(text[-1], 1)
    return int(float(text[:-1] if scale > 1 else text) * scale)


class ProcessClock:
    """CPU time of one process (Windows), to compute exact 1 s CPU deltas."""

    def __init__(self, pid: int):
        self.handle = None
        if os.name == "nt":
            kernel = ctypes.windll.kernel32
            kernel.OpenProcess.restype = ctypes.c_void_p
            self.handle = kernel.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION

    def cpu_seconds(self) -> float | None:
        if not self.handle:
            return None
        times = [ctypes.c_ulonglong() for _ in range(4)]
        if not ctypes.windll.kernel32.GetProcessTimes(ctypes.c_void_p(self.handle), *[ctypes.byref(t) for t in times]):
            return None
        return (times[2].value + times[3].value) / 1e7  # kernel + user, 100 ns units

    def close(self):
        if self.handle:
            ctypes.windll.kernel32.CloseHandle(ctypes.c_void_p(self.handle))
            self.handle = None


def machine() -> dict:
    info = {"os": platform.platform(), "logical_cores": os.cpu_count(), "python": platform.python_version()}
    if os.name == "nt":
        try:
            import winreg
            with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as key:
                info["cpu"] = winreg.QueryValueEx(key, "ProcessorNameString")[0].strip()
        except OSError:
            pass
        try:
            out = subprocess.run(["powershell", "-NoProfile", "-Command",
                "$p=Get-CimInstance Win32_Processor; ($p|Measure-Object NumberOfCores -Sum).Sum; [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory/1GB,1)"],
                capture_output=True, text=True, timeout=30, creationflags=FLAGS)
            cores, memory = out.stdout.split()
            info["physical_cores"], info["memory_gib"] = int(cores), float(memory.replace(",", "."))
        except (OSError, ValueError, subprocess.TimeoutExpired):
            pass
    return info


def free_ports(count: int) -> list[int]:
    """Distinct loopback ports: every probe stays bound until all are chosen ."""
    with contextlib.ExitStack() as stack:
        probes = [stack.enter_context(socket.socket()) for _ in range(count)]
        for probe in probes:
            probe.bind(("127.0.0.1", 0))
        return [probe.getsockname()[1] for probe in probes]


def preferences(delay_s: int, disk_bytes: int) -> dict:
    """config.json preferences; a buffer above MAX_DELAY_MS would quarantine the whole file."""
    return {"disk_bytes": disk_bytes, "cache_bytes": 64 * 1024 * 1024,
            "buffer_ms": min(MAX_DELAY_S * 1000, max(60_000, (delay_s + 30) * 1000))}


def verdict(publisher_exit_codes: list[int | None], steady: list[dict]) -> str | None:
    """Failure reason, or None: a failed publisher or no delayed steady window is not a benchmark."""
    if any(code != 0 for code in publisher_exit_codes):
        return f"publisher failed: exit codes {publisher_exit_codes}"
    if not steady:
        return "no steady delayed sample with every route connected"
    return None


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--ffmpeg", type=Path, default=Path(os.environ.get("OPEN_DELAY_FFMPEG", "ffmpeg")))
    parser.add_argument("--service", type=Path, help="default: target/release, else target/debug open-delay-service")
    parser.add_argument("--duration", type=int, default=120, help="seconds of publishing (default 120)")
    parser.add_argument("--routes", type=int, default=1)
    parser.add_argument("--delay", type=int, default=30, help="delay in seconds (default 30)")
    parser.add_argument("--bitrate", default="6M", help="video bitrate (default 6M, CBR)")
    parser.add_argument("--interval", type=float, default=1.0)
    args = parser.parse_args(argv)
    if not 1 <= args.delay <= MAX_DELAY_S:
        parser.error(f"--delay must be between 1 and {MAX_DELAY_S} s (engine limit)")
    if args.routes < 1 or args.duration < args.delay + 15:
        parser.error("need at least one route and duration >= delay + 15 s")
    args.parser = parser
    return args


def main() -> int:
    args = parse_args()
    parser = args.parser

    exe = ".exe" if os.name == "nt" else ""
    service_path = args.service
    if service_path is None:
        release = ROOT / f"target/release/open-delay-service{exe}"
        service_path = release if release.is_file() else ROOT / f"target/debug/open-delay-service{exe}"
    if not service_path.is_file():
        parser.error(f"service binary not found: {service_path} (cargo build --release -p open-delay-service)")
    profile = "release" if "release" in service_path.parts else "debug" if "debug" in service_path.parts else "custom"
    if profile != "release":
        print(f"WARNING: benchmarking a {profile} build ({service_path}); figures are not release figures", flush=True)
    ffmpeg = shutil.which(str(args.ffmpeg)) or str(args.ffmpeg)

    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    work = ROOT / ".tmp" / f"bench-{stamp}"
    out = ROOT / ".local/bench" / stamp
    video_bps = parse_bitrate(args.bitrate)
    total_bps = video_bps + 160_000
    # History sized for the whole run (never wraps), at least 256 MiB.
    disk_bytes = max(256 * 1024 * 1024, int(args.routes * total_bps / 8 * (args.duration + 30) * 1.25))
    free = shutil.disk_usage(ROOT).free
    if disk_bytes + 2 * 1024**3 > free:
        parser.error(f"history needs {disk_bytes / 1024**3:.2f} GiB and 2 GiB margin; only {free / 1024**3:.2f} GiB free")
    work.mkdir(parents=True)
    out.mkdir(parents=True)
    processes, logs = [], []
    http = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    ctx = {"base": "", "token": None}

    def spawn(name, argv):
        log = (out / f"{name}.log").open("wb")
        logs.append(log)
        proc = subprocess.Popen(argv, stdout=log, stderr=log, stdin=subprocess.DEVNULL, creationflags=FLAGS)
        processes.append(proc)
        return proc

    def api(path, body=None):
        headers = {"Origin": ctx["base"], "Content-Type": "application/json"}
        if ctx["token"]:
            headers["X-OpenDelay-Token"] = ctx["token"]
        request = urllib.request.Request(ctx["base"] + "/api/v1" + path,
            data=None if body is None else json.dumps(body).encode(), headers=headers)
        with http.open(request, timeout=5) as response:
            return json.load(response)

    clock = None
    result = {"started": stamp, "machine": machine(), "service": {"path": str(service_path), "profile": profile},
              "parameters": {"duration_s": args.duration, "routes": args.routes, "delay_s": args.delay,
                             "video": f"H.264 1920x1080 30 fps CBR {args.bitrate} GOP {GOP_FRAMES // 30} s, x264 veryfast",
                             "audio": "AAC 48 kHz stereo 160 kb/s", "interval_s": args.interval,
                             "disk_bytes": disk_bytes, "cache_bytes": 64 * 1024 * 1024}}
    exit_code = 1
    try:
        fixture = work / "fixture.flv"
        generated = subprocess.run([ffmpeg, "-hide_banner", "-loglevel", "error",
            "-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=30",
            "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000,aformat=channel_layouts=stereo",
            "-t", str(FIXTURE_SECONDS), "-vf", "noise=alls=12:allf=t", "-pix_fmt", "yuv420p",
            "-c:v", "libx264", "-preset", "veryfast", "-g", str(GOP_FRAMES), "-keyint_min", str(GOP_FRAMES), "-sc_threshold", "0",
            "-b:v", args.bitrate, "-minrate", args.bitrate, "-maxrate", args.bitrate, "-bufsize", args.bitrate,
            "-x264-params", "nal-hrd=cbr", "-c:a", "aac", "-b:a", "160k", "-f", "flv", str(fixture)],
            capture_output=True, creationflags=FLAGS)
        assert generated.returncode == 0, generated.stderr.decode(errors="replace")
        result["parameters"]["fixture_mbps"] = round(fixture.stat().st_size * 8 / FIXTURE_SECONDS / 1e6, 2)

        state = work / "state"
        state.mkdir()
        (state / "config.json").write_text(json.dumps({"preferences": preferences(args.delay, disk_bytes)}), encoding="utf-8")
        service = spawn("service", [str(service_path), "--data-dir", str(state), "--api-port", "0", "--rtmp-port", "0"])
        clock = ProcessClock(service.pid)
        runtime_path = state / "runtime.json"
        deadline = time.monotonic() + 30
        while not runtime_path.exists():
            assert service.poll() is None, "Service exited during startup"
            assert time.monotonic() < deadline, "Service startup timed out"
            time.sleep(.1)
        runtime = json.loads(runtime_path.read_text(encoding="utf-8"))
        ctx["base"] = runtime["api_base"]
        ctx["token"] = api("/session")["token"]
        current = api("/preferences")
        current.update(mode="instant")
        api("/preferences", current)
        route_ids = []
        for index, port in enumerate(free_ports(args.routes)):
            route_id = f"bench{index}"
            api("/routes", {"id": route_id, "name": f"Bench {index}", "platform": "custom", "local_app": route_id,
                            "upstream_url": f"rtmp://127.0.0.1:{port}/live", "enabled": True, "include_in_group": True})
            spawn(f"sink{index}", [ffmpeg, "-hide_banner", "-loglevel", "warning", "-listen", "1",
                                   "-i", f"rtmp://127.0.0.1:{port}/live/bench", "-map", "0", "-c", "copy", "-f", "null", "-"])
            route_ids.append(route_id)
        route_id_set = set(route_ids)
        time.sleep(.5)
        idle = api("/metrics")
        publishers = [spawn(f"publisher{index}", [ffmpeg, "-hide_banner", "-loglevel", "warning", "-re",
            "-stream_loop", "-1", "-i", str(fixture), "-t", str(args.duration), "-map", "0", "-c", "copy", "-f", "flv",
            f"rtmp://127.0.0.1:{runtime['rtmp_port']}/{route_id}/bench"]) for index, route_id in enumerate(route_ids)]

        samples, delay_sent, delay_reached = [], None, None
        start = time.monotonic()
        last_cpu, last_wall = clock.cpu_seconds(), start
        next_tick = start + args.interval
        while any(p.poll() is None for p in publishers):
            assert service.poll() is None, "Service exited during the benchmark"
            time.sleep(max(0, next_tick - time.monotonic()))
            next_tick += args.interval
            now = time.monotonic()
            cpu = clock.cpu_seconds()
            cpu_1s = None
            if cpu is not None and last_cpu is not None:
                cpu_1s = (cpu - last_cpu) / ((now - last_wall) * os.cpu_count()) * 100
            last_cpu, last_wall = cpu, now
            metrics, status = api("/metrics"), api("/status")
            elapsed = now - start
            routes = {r["id"]: r for r in status["routes"] if r["id"] in route_id_set}
            connected = sum(1 for r in routes.values() if r["is_connected"])
            # Instant mode seeks back into history: send once enough is buffered.
            if delay_sent is None and connected == args.routes and elapsed >= args.delay + 3:
                response = api("/commands", {"id": "bench-delay", "action": "set_delay", "delay_ms": args.delay * 1000})
                assert response["success"], response
                delay_sent = elapsed
            effective = [r["effective_delay_ms"] for r in routes.values()]
            if delay_sent is not None and delay_reached is None and effective and min(effective) >= args.delay * 1000 - 500:
                delay_reached = elapsed
            process, history = metrics.get("process") or {}, metrics.get("history") or {}
            samples.append({"t": round(elapsed, 3), "cpu_percent_1s": None if cpu_1s is None else round(cpu_1s, 3),
                "api_cpu_percent": process.get("cpu_percent"), "working_set_bytes": process.get("working_set_bytes"),
                "history_used_bytes": history.get("used_bytes"), "write_queue_bytes": history.get("write_queue_bytes"),
                "write_queue_limit_bytes": history.get("write_queue_limit_bytes"),
                "connected_routes": connected, "effective_delay_ms": effective,
                "route_bytes": {i: [r["bytes_received"], r["bytes_sent"]] for i, r in routes.items()},
                "worst_route_state": status.get("worst_route_state")})
        assert delay_reached is not None, "The delay never became effective on every route"
        steady = [s for s in samples if s["t"] >= delay_reached and s["connected_routes"] == args.routes]
        def values(key, rows):
            return (sample[key] for sample in rows if sample[key] is not None)
        # Counters reset when a publisher disconnects: keep the per-route maximum.
        routes_final = {i: {"bytes_received": max(s["route_bytes"].get(i, [0, 0])[0] for s in samples),
                            "bytes_sent": max(s["route_bytes"].get(i, [0, 0])[1] for s in samples)} for i in route_ids}
        assert all(r["bytes_sent"] > 0 for r in routes_final.values()), routes_final
        result.update({
            "idle_working_set_bytes": (idle.get("process") or {}).get("working_set_bytes"),
            "delay_command_at_s": round(delay_sent, 1), "delay_effective_at_s": round(delay_reached, 1),
            "steady_window_s": [steady[0]["t"], steady[-1]["t"]] if steady else None,
            "cpu_percent_1s": {"whole_run": summarize(list(values("cpu_percent_1s", samples))),
                               "delayed": summarize(list(values("cpu_percent_1s", steady)))},
            "api_cpu_percent_10s_window": {"delayed": summarize(list(values("api_cpu_percent", steady)))},
            "working_set_max_bytes": max(values("working_set_bytes", samples), default=None),
            "history_used_max_bytes": max(values("history_used_bytes", samples), default=None),
            "history_capacity_bytes": disk_bytes,
            "write_queue_max_bytes": max(values("write_queue_bytes", samples), default=None),
            "write_queue_limit_bytes": next(values("write_queue_limit_bytes", samples), None),
            "routes_final": routes_final,
            "publisher_exit_codes": [p.returncode for p in publishers],
        })
        failure = verdict(result["publisher_exit_codes"], steady)
        assert failure is None, failure
        exit_code = 0
    finally:
        # Each step runs even if a previous one failed; a refused shutdown fails the run.
        report = lambda line: print(line, flush=True)
        cleanup = Cleanup(report)
        if ctx["base"] and ctx["token"]:
            cleanup.step("graceful_shutdown", request_shutdown, lambda: api("/shutdown", {"force": True}), report)
        for proc in reversed(processes):
            cleanup.step("stop process", stop_process, proc, Path(proc.args[0]).name, report, wait=15)
        if clock:
            cleanup.step("close clock", clock.close)
        for log in logs:
            cleanup.step("close log", log.close)
        if cleanup.errors:
            exit_code = exit_code or 1
            result["cleanup_failed"] = cleanup.errors
        if exit_code:
            result["failed"] = str(sys.exc_info()[1] or "failed")
        if out.exists():
            (out / "bench.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
            (out / "samples.json").write_text(json.dumps(locals().get("samples", []), indent=2), encoding="utf-8")
        shutil.rmtree(work, ignore_errors=True)
        if work.exists():
            print("WARNING: benchmark data not fully removed:", work, flush=True)

    mib = lambda value: None if value is None else round(value / 1024**2, 1)
    cpu, info = result["cpu_percent_1s"]["delayed"], result["machine"]
    summary = "\n".join([
        f"Open-Delay benchmark {stamp} ({profile} build)",
        f"Machine: {info.get('cpu', '?')}, {info.get('physical_cores', '?')} cores / {info['logical_cores']} threads, "
        f"{info.get('memory_gib', '?')} GiB, {info['os']}",
        f"Load: {args.routes} route(s), {result['parameters']['video']} (fixture {result['parameters']['fixture_mbps']} Mb/s) + AAC, "
        f"delay {args.delay} s, {args.duration} s",
        f"Delay effective at {result['delay_effective_at_s']} s; steady window {result['steady_window_s']}",
        f"CPU (% of whole machine, 1 s samples, delayed phase; resolution ~{round(1.5625 / info['logical_cores'], 3)} %): mean {cpu['mean']}, p95 {cpu['p95']}, max {cpu['max']} (n={cpu['samples']})",
        f"CPU whole run: {result['cpu_percent_1s']['whole_run']}",
        f"Working set: idle {mib(result['idle_working_set_bytes'])} MiB, max {mib(result['working_set_max_bytes'])} MiB",
        f"History used max {mib(result['history_used_max_bytes'])} MiB of {mib(disk_bytes)} MiB; "
        f"write queue max {mib(result['write_queue_max_bytes'])} MiB of {mib(result['write_queue_limit_bytes'])} MiB",
        f"Routes: {json.dumps(result['routes_final'])}",
    ])
    (out / "summary.txt").write_text(summary + "\n", encoding="utf-8")
    print(summary)
    print("Results:", out)
    return exit_code


if __name__ == "__main__":
    sys.exit(main())
