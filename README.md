<div align="center">

<img src="ui/public/brand/open-delay-mark.svg" alt="Open-Delay" width="96" height="96">

# Open-Delay

**A free, local stream delay for Windows. No account, no activation, no cloud.**

[![Release](https://img.shields.io/github/v/release/Cori-bot/Open-Delay?style=flat-square)](https://github.com/Cori-bot/Open-Delay/releases/latest)
[![Checks](https://img.shields.io/github/actions/workflow/status/Cori-bot/Open-Delay/checks.yml?branch=main&label=checks&style=flat-square)](https://github.com/Cori-bot/Open-Delay/actions/workflows/checks.yml)
[![License](https://img.shields.io/badge/license-source--available-blue?style=flat-square)](LICENSE)
![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D4?style=flat-square)
![Engine](https://img.shields.io/badge/engine-Rust-orange?style=flat-square)

[Download](https://github.com/Cori-bot/Open-Delay/releases/latest) ·
[Quick start](#quick-start) ·
[Guides](docs/guides/obs-studio.md) ·
[API](docs/API.md) ·
[Privacy](PRIVACY.md) ·
[Manual checks (FR)](walkthrough.md) ·
[Contributing](CONTRIBUTING.md) ·
[Français](README.fr.md)

</div>

---

Open-Delay sits between your encoder (OBS Studio, Streamlabs) and Twitch, YouTube, Kick or any RTMP server. It holds your stream back by 0 to 600 seconds so you can cut or discard what should never reach viewers. Media is relayed byte for byte, with no transcoding.

## Features

| | |
|---|---|
| **Two delay modes** | *Instant*: history is prepared in advance and the delay switches on immediately. *Overlay*: the live stream keeps going while the delay builds behind an overlay. |
| **Dump and Panic** | *Dump* removes the next N seconds of the delayed output, which are never broadcast. *Panic* returns to live without emitting a single delayed packet. |
| **Routes and mirrors** | Independent OBS routes, each with its own primary destination and up to seven isolated mirrors. A failing destination does not affect the others. |
| **Protected reconnects** | If the encoder reconnects while a delay is active, the delay is rebuilt. No silent fallback to live. |
| **Codecs, untouched** | H.264/AAC, plus Enhanced RTMP: HEVC, AV1, VP9, Opus, FLAC, AC-3, E-AC-3, MP3, multitrack. |
| **OBS setup and diagnostics** | Read-only discovery of OBS services and active profile server, on-click public RTMP(S) latency probes, bandwidth-test flag detection, and live warnings for keyframes, codecs, resolution, frame rate and bitrate. |
| **OBS on another PC** | Optional LAN input, protected by a per-machine secret in the RTMP URL. |
| **Integrations** | OBS dock, browser-source overlay with editor, global hotkeys, Stream Deck plugin. |
| **Privacy controls** | The primary stream key stays in OBS. Mirror keys use Windows Credential Manager by default or RAM for the current engine session. Server discovery is local; Twitch lookup and public server probes run only on request. |
| **Recovery and diagnostics** | Drain buffered output after a confirmed OBS stop, optional incident alerts, rotating redacted logs, support report and last-stream summary. |
| **Bilingual** | Interface in English and French. |

## Download

Get the Windows x64 installer from the [latest release](https://github.com/Cori-bot/Open-Delay/releases/latest). Each release also ships `.sig`, `latest.json` and `SHA256SUMS.txt`.

The app checks for updates (Settings → Updates) and installs them on request. Packages are verified with the public key embedded in the app. Settings are kept.

## Quick start

1. **Open Open-Delay** and follow the setup assistant: pick OBS Studio, your platform and its server URL (no stream key). Copy the local address it shows, `rtmp://127.0.0.1:<port>/<path>`.
2. **In OBS**: Settings → Stream → Service *Custom...*. Paste that address in *Server* and keep your usual *Stream Key*. Set a keyframe interval of 2 s. Leave OBS's own *Stream Delay* off.
3. **Start streaming** in OBS, choose Instant or Overlay, pick a preset (15, 30, 60 s) or a custom delay, then check the **effective delay** shown by Open-Delay.

Step by step: [OBS Studio](docs/guides/obs-studio.md), [Streamlabs Desktop](docs/guides/streamlabs.md), [Aitum Vertical](docs/guides/aitum-vertical.md), [Stream Deck](docs/guides/stream-deck.md), [Troubleshooting](docs/guides/troubleshooting.md).

## Integrations

- **OBS dock**: add `http://127.0.0.1:<port>/dock` in *Docks → Custom Browser Docks*. Compact view with presets, Live, Cut and Panic.
- **Overlay**: add the URL ending in `/overlay?managed=true` as a 1920×1080 Browser Source to show the delay state to your audience. Optional.
- **Stream Deck**: six actions (Set Delay, Go Live, Toggle Delay, Status, Dump, Panic). Needs Stream Deck 7.1+. See [integrations/streamdeck](integrations/streamdeck/README.md).
- **Global hotkeys**: configure six actions in Settings → Shortcuts. Optional low-level Windows hooks can help in some full-screen games; elevated apps and anti-cheat may still block them. F13–F24 can be assigned alone.
- **Local API**: versioned HTTP API with SSE events, see [docs/API.md](docs/API.md).

## FAQ

**Windows says "Windows protected your PC".** The installer has no paid code-signing certificate yet, so SmartScreen shows an unknown publisher. Check the file against `SHA256SUMS.txt`, then click **More info → Run anyway**. In-app updates are verified separately with a signature key.

**Is it proven with real platforms and real OBS?** The relay is tested with a synthetic FFmpeg bench. Twitch Enhanced Broadcasting, long sessions on live platforms, Streamlabs, Aitum Vertical and a physical Stream Deck are not yet qualified. Test privately before a public stream.

**Can I send one OBS output to several platforms?** Yes. Each route has one primary destination and up to seven mirrors. Each mirror has an independent connection and queue; its failure does not stop the route or other mirrors. Mirror keys are stored in Windows Credential Manager by default, or in memory for the current engine session. The OBS primary key remains in OBS.

**What if the delay cannot be sustained?** The output stops with an explicit error. It never silently returns to live.

**Known limit.** An open-GOP HEVC stream is not decodable right after a cut. Use H.264 or a closed-GOP HEVC encoder.

**Where is my data?** Settings, server URLs, rotating logs, and the last-stream summary are under `%LOCALAPPDATA%/Open-Delay/`. `config.json` contains no stream keys. Mirror keys use Windows Credential Manager by default; session-only mirror keys are held in memory. Delayed media history is temporary and removed on clean exit. Settings → Data exports preferences, destinations and overlay without keys or LAN secrets; reset clears Open-Delay settings and mirror credentials.

**Does server discovery contact the Internet?** OBS profile and service catalogue discovery is local. Twitch's ingest list is fetched only when requested. A latency probe opens bounded TCP/TLS and RTMP handshake connections to the selected public server URLs; it does not authenticate, publish, or measure stream bandwidth. The OBS `?bandwidthtest=true` publish flag is detected and relayed unchanged; it does not itself run a bandwidth benchmark.

**What does Drain do?** With the default enabled, a confirmed OBS stop drains the retained tail to the destination at 1×, with a bounded deadline. Ambiguous disconnects do not drain. Panic can still stop a drain immediately.

## Architecture

```mermaid
flowchart LR
  OBS["OBS / Streamlabs"] -- "RTMP (local)" --> RTMP
  subgraph Engine["Open-Delay engine (Rust)"]
    RTMP["rtmp<br/>handshake, chunks, AMF"] --> Core["core<br/>state, commands, disk ring"]
    Core --> Svc["service<br/>scheduling, local HTTP API"]
  end
  Svc -- "RTMP / RTMPS" --> Platform["Twitch / YouTube / Kick / ..."]
  Svc <-- "HTTP + SSE, token" --> UI["ui: app, /dock, /overlay"]
  Deck["Stream Deck plugin"] <-- "HTTP + SSE, token" --> Svc
  Desktop["desktop (Tauri 2)"] --- Svc
```

| Path | Role |
|---|---|
| `crates/rtmp` | RTMP handshake, chunking, AMF0 |
| `crates/core` | Delay state machine, commands, configuration, disk history ring |
| `crates/service` | Media transport, scheduling, local HTTP API, diagnostics and isolated mirror fan-out |
| `desktop` | Tauri 2 shell: tray, hotkeys, updater |
| `ui` | React + Vite: app, OBS dock, overlay |
| `integrations/streamdeck` | Stream Deck plugin |

## Build from source

Requirements: Windows x64, Visual Studio C++ build tools, WebView2, Rust 1.93+, Node.js 24+.

```powershell
npm --prefix ui ci
npm --prefix ui run build
cargo test --workspace
python scripts/notices.py
cargo check -p open-delay-desktop
```

Run only the engine, dock and overlay:

```powershell
cargo run -p open-delay-service -- --data-dir .local/dev --ui-dir ui/dist
```

Desktop app and installer:

```powershell
cargo install tauri-cli --version 2.12.3 --locked
cd desktop
cargo tauri dev
cargo tauri build --bundles nsis
```

Distribution builds need updater signing keys, see [docs/RELEASING.md](docs/RELEASING.md). Using an AI coding agent on a fork? Read [CLAUDE.md](CLAUDE.md).

## Contributing

Issues and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md).

## License

[Open-Delay Source-Available License 1.0](LICENSE): free to use, modify, fork and redistribute, including for monetized streaming. Selling the software or charging for access to its features is not allowed. This is **source-available**, not OSI open source. Third-party components: [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
