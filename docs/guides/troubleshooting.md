# Troubleshooting

Symptom, likely cause, action. Engine messages are in English and appear in the route state and in **Help -> Recent logs** (**Load logs**). Logs never contain a stream key, so you can share them when asking for help.

- [Output refused (codec)](#output-refused-codec)
- [OBS settings warnings](#obs-settings-warnings)
- [Frozen or corrupted picture after a cut (HEVC)](#frozen-or-corrupted-picture-after-a-cut-hevc)
- [The delay is not ready yet](#the-delay-is-not-ready-yet)
- [Degraded delay](#degraded-delay)
- [Reconnection](#reconnection)
- [OBS reconnects with an active delay](#obs-reconnects-with-an-active-delay)
- [Cut and Panic](#cut-and-panic)
- [Ports](#ports)
- [Firewall](#firewall)
- [OBS on another PC (LAN)](#obs-on-another-pc-lan)
- [Twitch server list](#twitch-server-list)
- [SmartScreen at install](#smartscreen-at-install)

## Output refused (codec)

Open-Delay relays without transcoding: classic H.264/AAC and, in Enhanced RTMP, video H.264 (`avc1`), HEVC (`hvc1`), AV1 (`av01`), VP9 (`vp09`) and audio AAC, Opus, FLAC, AC-3, E-AC-3, MP3, including multitrack. A stream outside this list stops the affected route with an explicit message.

| Symptom | Cause | Action |
|---|---|---|
| Route goes to **ERROR**: `Only H.264 AVC or Enhanced RTMP (hvc1, av01, vp09, avc1) video is supported by this build` | Classic FLV video codec other than H.264 | In OBS **Settings -> Output -> Video Encoder**, choose an H.264 encoder ([OBS Studio, section 3](obs-studio.md#3-recommended-encoder-settings)) |
| `Unsupported Enhanced RTMP video codec '<code>' (supported: ...)` or `... audio codec ...` | Enhanced RTMP codec not in the list above | Choose a codec from the list |
| `Only AAC or Enhanced RTMP (mp4a, Opus, fLaC, ac-3, ec-3, .mp3) audio is supported by this build` | Classic FLV audio other than AAC | Go back to the AAC audio encoder |
| `Enhanced RTMP MPEG2-TS sequence start is not supported by this build`, `Unknown Enhanced RTMP ... multitrack type ...`, `Unsupported AVC packet type`, `Unsupported media message type` | Unsupported RTMP variant | Return to standard H.264/AAC and report the encoder used |
| `Malformed RTMP aggregate message`, `Media packet exceeds the bounded packet budget`, `RTMP aggregate message carries more than 1024 sub-messages` | Invalid aggregate, over 8 MiB or over 1024 sub-messages | Check the encoder; lower the bitrate |
| `Too many media tracks: at most 16 audio and 16 video tracks per route` or `Codec context budget exceeded: ...` | More than 16 tracks of one type, or over 8 MiB of retained codec configuration | Reduce the number of tracks |
| `Multiple message streams per route are unsupported` | Several streams sent to the same route | One OBS output per route |

That Open-Delay accepts a codec does not mean the platform does: for example Twitch accepts only H.264 outside Enhanced Broadcasting. The **OBS settings** badge flags this.

## OBS settings warnings

An **OBS settings** badge on a destination card reports an encoder setting measured on the live stream. Hover or click it for details and the OBS setting to change. Warnings never affect the delay or commands and disappear when the route disconnects. Levels: **Info**, **Warning** (the platform may degrade or ignore the setting), **Likely rejected**.

| Warning | Cause | Action in OBS |
|---|---|---|
| Keyframes every N s, or irregular | Interval above the platform recommendation (2 s; likely rejected above 4 s) or irregular; custom server: info above 4 s | **Settings -> Output -> Keyframe Interval = 2** |
| B-frames detected | B-frames sent to Kick, which asks for a low-latency setup | **B-Frames = 0** (x264: `bframes=0`) |
| Video or audio codec not accepted by the platform | Codec not in the platform's list (for example HEVC to Twitch outside Enhanced Broadcasting). Not checked in a multitrack session to Twitch (settings negotiated with the platform; same for the next row) | H.264 video, AAC audio |
| Resolution, fps or bitrate above the limit | Over the platform's published limit | Lower resolution, fps or bitrate |
| Bitrate spike measured | Bitrate over 5 s above 1.5x the declared one | Rate control **CBR** |
| Audio sampled at N Hz | Not 44.1/48 kHz | **Settings -> Audio -> Sample Rate = 48 kHz** |
| Unreadable encoder metadata: bitrate diagnostics unavailable (Info) | Undecodable `onMetaData`: declared bitrate, resolution and fps unknown. The stream is relayed normally and measured bitrate is still checked | None with OBS; with another encoder, check it sends `onMetaData` |

Platform limits are a dated table (2026-11-26) in the engine; Twitch's 7,500 kb/s cap is still to be confirmed.

## Frozen or corrupted picture after a cut (HEVC)

| Symptom | Cause | Action |
|---|---|---|
| With an HEVC encoder, a few unreadable or frozen frames right after enabling the delay, returning to live, a **Cut** or a reconnect | Open GOP: resuming on a CRA keyframe whose following RASL frames depend on cut frames. Known limit, not fixed | Use H.264, or an HEVC encoder with a closed GOP (IDR keyframes) |

## The delay is not ready yet

| Symptom | Cause | Action |
|---|---|---|
| **PREPARING** persists; the target shows but the **EFFECTIVE DELAY** stays lower | The engine has not received enough media for the requested duration | Wait for the **Preparation progress** bar. To stay live: **Cancel and stay live** |
| Nothing happens | No connected route, or route excluded from the group | Check the OBS output is started and the route is included in group commands (**Include in group commands**) |

## Degraded delay

| Symptom | Cause | Action |
|---|---|---|
| **DEGRADED**; `Requested delay cannot be sustained within the shared byte budget` | The delay exceeds what the shared disk budget can hold at the current bitrate. The previous delay is kept, never silently replaced by live | Request a shorter delay, lower the OBS bitrate, or raise **Settings -> Preparation and storage -> Global disk budget** (editable while not streaming; engine restart required) |
| `Insufficient retained history to sustain the active delay`; output stops | Retained history no longer covers the active delay | Same action. The output stops on purpose with an error: no silent return to live |
| "History disk is slow: write queue N% full" (from 75%) | The disk cannot write history fast enough. At 100% of the queue (64 MiB) the output stops with an error rather than dropping frames | Free the disk, close programs using it, or lower the OBS bitrate |
| `History storage failed or capacity is insufficient` | Cannot write in `%LOCALAPPDATA%/Open-Delay/` or not enough disk space | Free disk space; check the folder is writable |

Default disk budget: 2 GiB shared across routes. Maximum delay: 600 s.

## Reconnection

| Symptom | Cause | Action |
|---|---|---|
| **RECOVERING**; log `...; reconnecting with delay protection retained` | The connection to the platform failed. The engine retries after 1, 2, 4, 8, 15, then 30 s, keeping the delay | Check your internet connection. No action if it reconnects |
| `Retained history cannot protect the requested delay after reconnect` or `No fresh keyframe after upstream reconnect` | After the drop, history can no longer resume at the requested delay | Restart the OBS output, then prepare the delay again |
| `Upstream connection failed`, `Upstream publication was rejected or stopped`, `TLS certificate validation or handshake failed` | Wrong destination server, key refused by the platform, or an `rtmps://` problem | Check the **Destination server** in Open-Delay and the **Stream Key** in OBS |
| `Publisher has been idle for 30 seconds` | OBS no longer sends data | Check OBS (output stopped, crash, local network) |
| `A different publisher already owns this route` | Another output (other key) already sends to this route | One output per route; stop the other or use another route |
| `No fresh keyframe for live return within 15 seconds` | Return to live without a new keyframe received | Set OBS's **keyframe interval** to **2** |

## OBS reconnects with an active delay

If OBS disconnects and reconnects while a delay is active, Open-Delay **rebuilds the delay** instead of resuming live. During the rebuild the route shows the preparation state (reason `publisher_reconnect`) and the **destination stays disconnected**: nothing is sent to the platform until the new session's history covers the delay. With a 30 s delay, viewers see an interruption of at least 30 s before resuming.

| Symptom | Cause | Action |
|---|---|---|
| After an OBS drop, the platform receives nothing for the delay duration, then the stream resumes delayed | Delay rebuild (normal) | Wait. To resume live at once: **Go live** or **Panic**, which cancel the rebuild |
| Warning "Delay of N s: if OBS reconnects, the platform may end the live before the delayed stream returns" | The delay exceeds 120 s. After an OBS reconnect the destination stays cut for the whole delay; beyond a few minutes some platforms end the live | Choose 120 s or less, or stabilize OBS (wired network, bitrate under capacity) |
| Route goes **DEGRADED** during the rebuild | The disk budget cannot hold the delay at the current bitrate | See [Degraded delay](#degraded-delay) |

## Cut and Panic

| Symptom | Cause | Action |
|---|---|---|
| **Cut** is greyed or refused: "No active delay to cut" | No effective delay | Enable a delay first |
| "The cut must be shorter than the effective delay" | The cut length reaches the effective delay | Shorten it, or use **Panic** to return to live |
| "Switch in progress" or "Unavailable while an output is in error or reconnecting" | A transition is in flight, or a route is recovering | Wait for it to finish |
| After **Cut** in Instant mode, the effective delay dropped | Intended: cut content is not replayed, so the delay becomes delay minus the cut (rounded to the next keyframe) | Reapply the delay you want |
| `Panic: no live keyframe within N s; output stopped` or `Dump: no keyframe to resume the delayed output within N s; output stopped` | No keyframe received within the bound (2x keyframe interval, between 2 and 10 s) | Set the **keyframe interval** to **2**, then restart the output |

## Ports

| Symptom | Cause | Action |
|---|---|---|
| **The engine is unavailable.** screen | Engine not started, or its ports are taken | **Retry**; otherwise **Retry with free ports**: two free ports are allocated without touching other applications |
| OBS cannot connect after a restart | The RTMP port changed (clash with another application) | Copy the local address shown by Open-Delay into OBS again (and the dock and overlay URLs) |
| You fixed a port that is already in use | **RTMP input port** or **API / dock / overlay port** busy | Pick another port, or **0** for automatic allocation, then update the URLs in OBS. Open-Delay never silently replaces an existing service |
| Stream Deck plugin shows `ERR` while the engine runs | Engine started with a custom `--data-dir` | The plugin reads only `%LOCALAPPDATA%/Open-Delay/runtime.json` |

Open-Delay uses no fixed port: displayed addresses always match the ports actually open.

## Firewall

| Symptom | Cause | Action |
|---|---|---|
| Working on a single PC | API, dock, overlay and RTMP input listen only on `127.0.0.1` | No firewall rule needed |
| A second PC cannot send to Open-Delay | LAN input is off by default, or Windows Firewall blocks the RTMP port | Enable **Setup -> OBS on another PC -> Allow RTMP input from the local network** (engine restarts) and allow Open-Delay on **private networks** if Windows asks. Only the media input is exposed |

## OBS on another PC (LAN)

Setup: [OBS Studio, section 7](obs-studio.md#7-obs-on-another-pc-lan).

| Symptom | Cause | Action |
|---|---|---|
| Panel says **Restart the engine to open the RTMP input to the local network** | Setting saved but the engine still runs with the old listener | Restart the engine (or the app) |
| **No local network address found** | No private IPv4 address (`192.168.x.x`, `10.x.x.x`, `172.16-31.x.x`) on an active Ethernet/Wi-Fi adapter; virtual adapters (WSL/Hyper-V, VirtualBox, VMware, Docker) and VPNs are ignored | Connect the PC to the network, then **Refresh** |
| Several addresses offered | Several active adapters | In **This computer's address**, pick the one on the network shared with the OBS PC |
| Remote OBS: connection refused at once (`NetConnection.Connect.Rejected`), log `LAN publisher <IP> refused: missing or invalid LAN secret` | Address without `~<secret>`, mistyped secret, or secret regenerated since | Copy the full LAN address again from the destination card. Repeated refusals from one address are grouped: at most one entry per minute |
| Remote OBS: connection closed at once, log `... refused: not a private network address` | Remote OBS comes through a non-private address: Internet, VPN (Tailscale and other CGNAT `100.64.x.x`), IPv6 | Put both PCs on the same local network |
| Connections closed at once, log `... refused: too many simultaneous connections from this address` | More than 2 pending admissions from one address | One connection per destination is enough. If the address is unknown, **Regenerate the LAN secret** and check the network |
| Remote OBS: timeout, no log entry | Windows Firewall, or network type **Public** | Allow Open-Delay on **private networks** and set the network to **Private** |
| After **Regenerate the LAN secret**, remote OBS is disconnected (`LAN secret regenerated; reconnect with the new URL`) | Regeneration cuts remote OBS admitted with the old secret and refuses the old address (OBS on this PC is unaffected) | Copy the new LAN address into the remote OBS |

**Security.** The LAN stream and secret travel in clear text: use only on a trusted private network. A remote OBS has 10 s to connect and publish. Never expose the RTMP port through a local tunnel or port forward (see the warning in the OBS guide). The secret changes only with **Regenerate the LAN secret**; saving settings does not change it.

## Twitch server list

In a Twitch destination, **Choose a Twitch server** asks Twitch (`ingest.twitch.tv`) for its server list. This is the engine's only outgoing request, made only on that click. No key or account data is sent. The list follows Twitch's order for your connection; the first is marked **Recommended by Twitch**. Open-Delay measures no latency.

| Symptom | Cause | Action |
|---|---|---|
| "Twitch is unreachable", "Twitch did not answer in time" or "Twitch refused the request" | No internet, DNS, firewall, 6 s timeout or Twitch down | Retry; otherwise keep the prefilled `rtmps://ingest.global-contribute.live-video.net/app` |
| "Twitch's answer is unreadable" | Unreadable, empty or over 256 KiB answer | Keep the prefilled server |
| The list does not change when clicking again | Result cached for 5 minutes | Normal |

## SmartScreen at install

| Symptom | Cause | Action |
|---|---|---|
| Windows shows "Windows protected your PC" when launching the installer | The published installer has no Authenticode signature (publisher certificate): the pipeline can sign, but no certificate is configured yet | First verify the file: compare `Get-FileHash .\<installer>.exe -Algorithm SHA256` with `SHA256SUMS.txt` from the same GitHub release. If it matches, click **More info**, then **Run anyway** |
| Doubt about the file's origin | Downloaded somewhere other than the official releases | Do not run it; download from https://github.com/Cori-bot/Open-Delay/releases/latest |

Updates installed from the app (**Settings -> Updates**) are verified with an embedded public key, independently of SmartScreen.
