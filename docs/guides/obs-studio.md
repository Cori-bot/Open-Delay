# OBS Studio

Connect an OBS Studio output to Open-Delay, tune the encoder, then add the dock and overlay. OBS labels may differ slightly between versions and languages.

Basics: `OBS -> rtmp://127.0.0.1:<port>/<path> -> Open-Delay -> platform server`. Your **stream key stays in OBS**. One route equals one OBS output.

## 1. Prepare the destination in Open-Delay

1. Open Open-Delay. On first launch, **Set up my stream** opens the assistant; otherwise go to **Setup -> Open setup assistant**.
2. **Software**: choose OBS Studio.
3. **Output**: choose the platform and check the **Server**.
   - Twitch and YouTube come prefilled with RTMPS servers (`rtmps://ingest.global-contribute.live-video.net/app`, `rtmps://a.rtmps.youtube.com:443/live2`). For Twitch, **Choose a Twitch server** lists ingest servers in the order Twitch recommends for your connection (requested only on that click).
   - A plain `rtmp://` server is accepted but flagged: your stream key then travels in clear text.
   - Otherwise paste the server URL from your platform. It must start with `rtmp://` or `rtmps://`, with **no credentials and no stream key**.
4. **Connect your output**: copy the local address, `rtmp://127.0.0.1:<port>/<path>` (for example `.../twitch`).

The port is allocated on first launch and reused. If it changes, Open-Delay shows the new address: copy it into OBS again.

## 2. Configure OBS

**File -> Settings -> Stream**:

| OBS field | Value |
|---|---|
| **Service** | **Custom...** |
| **Server** | the local address copied from Open-Delay |
| **Stream Key** | your usual platform key, unchanged |
| **Use authentication** | off |

In **Settings -> Advanced**, leave **Stream Delay** off: Open-Delay handles the delay.

Open-Delay relays Enhanced RTMP (HEVC, AV1, VP9, Opus, FLAC, AC-3, E-AC-3, MP3) and multitrack, including the Twitch Enhanced Broadcasting layout. These paths are verified on a synthetic FFmpeg bench, **not yet with a real OBS in Enhanced Broadcasting**: test before a public stream.

## 3. Recommended encoder settings

**Settings -> Output**, **Output Mode: Advanced**, **Streaming** tab.

| OBS setting | Recommendation | Why |
|---|---|---|
| **Video Encoder** | an **H.264** encoder (x264, NVENC H.264, AMD H.264, QuickSync H.264); HEVC or AV1 only if the platform accepts it (table below) | Open-Delay does not transcode: the platform receives OBS's codec |
| Audio encoder | **AAC** (default) | The only audio codec accepted by every platform below |
| **Rate Control** | **CBR** | Steady bitrate; a peak above 1.5x the declared bitrate is flagged |
| **Bitrate** | below your platform's limit | The bitrate sent is OBS's |
| **Keyframe Interval** (s, 0 = auto) | **2** | Switches (delay on, back to live, Cut, Panic) happen on a keyframe. Above 2 s: warning; above 4 s: likely rejected by the platform |
| **Profile** | **high** (or **main**) | Standard H.264 profiles |
| **B-Frames** | default; **0** for Kick | B-frames are supported. Kick asks for a low-latency setup, so an **Info** warning appears if B-frames are sent to it |

With x264 there is no B-frames field: add `bframes=0` in **x264 Options** to send none. In **Simple** output mode the keyframe interval is not adjustable, which is why Advanced is recommended.

For HEVC, prefer a **closed-GOP** encoder (IDR keyframes). With an open GOP (CRA keyframes), a few frames after a cut cannot be decoded (see [Troubleshooting](troubleshooting.md#frozen-or-corrupted-picture-after-a-cut-hevc)).

### Platform limits

Open-Delay compares the live stream with this table and shows an **OBS settings** badge on the destination when it differs (see [Troubleshooting](troubleshooting.md#obs-settings-warnings)). Values were reviewed on 2026-11-26 (`PLATFORM_LIMITS` in `crates/service/src/diagnostics.rs`, with sources). Platforms may have changed since.

| Platform | Video (single track) | Audio | Max resolution | Max fps | Max video bitrate | Keyframes |
|---|---|---|---|---|---|---|
| Twitch | H.264 | AAC | 1920x1080 | 60 | 7,500 kb/s (to confirm) | 2 s recommended, 4 s max |
| YouTube | H.264, HEVC, AV1 | AAC, MP3 | 3840x2160 | 60 | 51,000 kb/s | 2 s recommended, 4 s max |
| Kick | H.264, no B-frames advised | AAC | 1920x1080 | 60 | 8,000 kb/s | 2 s recommended, 4 s max |
| TikTok (unofficial list: warnings only) | H.264 | AAC | 1920x1080 | 60 | none | 2 s recommended, 4 s max |
| Restream | H.264 | AAC | 3840x2160 | 60 | 15,000 kb/s | 2 s recommended, 4 s max |
| Custom server | no platform limit | none | none | none | none | info above 4 s |

Audio sample rate: 44.1 or 48 kHz everywhere. Twitch accepts HEVC only in Enhanced Broadcasting (multitrack); in a multitrack session Open-Delay does not check codecs, which are negotiated between OBS and the platform.

## 4. Start and prepare the delay

1. Click **Start Streaming** in OBS.
2. In the Open-Delay **Dashboard** the route turns connected; the assistant shows **Signal received**.
3. Choose the **Delay mode**: **Instant** (prepared history, immediate replay) or **Overlay** (live continues while the delay builds).
4. Choose a preset (**SHORT** 15 s, **MEDIUM** 30 s, **LONG** 60 s) or a **custom delay in seconds**, then **Prepare & enable** or **Apply delay**.
5. Check the **EFFECTIVE DELAY**. The target alone does not prove the delay is active.

To return to live: the green **Go live** button (next to **Cut** and **Panic**) or a custom delay of 0 s. This also cancels a preparation in progress. **Go live** continues the delayed output until the next live keyframe. **Panic** returns to live without emitting anything more from the delayed output (output is frozen until that keyframe). **Cut** removes the next N seconds of the delayed output without going live. Cut and Panic ask for a confirming second click.

If OBS disconnects and reconnects while a delay is active, the delay is rebuilt: the platform receives nothing until the history covers the delay (see [Troubleshooting](troubleshooting.md#obs-reconnects-with-an-active-delay)).

Several destinations need one OBS output each (for example with Aitum Multistream). Open-Delay does not duplicate an input.

## 5. OBS dock (optional)

1. In Open-Delay, **Setup -> OBS dock**: copy `http://127.0.0.1:<port>/dock`.
2. In OBS: **Docks -> Custom Browser Docks...**.
3. **Dock Name**: `Open-Delay`; URL: the copied address. **Apply**.

The dock is a compact view, usable from 260x200 px: state and effective delay, presets 15 / 30 / 60 s, **Live**, **Cut** and **Panic** (two clicks to confirm), and the Instant / Overlay mode when height allows. While streaming, changing mode also needs two clicks: every connected output, even outside the group, returns to live. Cut and Panic hotkeys arm the button; a second press confirms. The top-right icon brings the Open-Delay window to the front; if the engine runs without the desktop app, it opens the full interface in a new tab. With two or more enabled outputs and a dock at least 400 px tall, each output is listed with its state and effective delay.

Dock keyboard shortcuts work only while the dock has focus. Global hotkeys need the desktop app (**Settings -> Shortcuts**).

## 6. Overlay source (optional)

The overlay tells your audience about the delay state. It is not added to OBS automatically.

1. In Open-Delay, **Overlay -> Connect to OBS -> Copy URL**. The URL ends with `/overlay?managed=true`.
2. In OBS: **Sources -> + -> Browser**.
3. Paste the URL; **Width 1920**, **Height 1080**.
4. In Open-Delay, **Apply to source**, then **Test in OBS**: live, preparing, delayed tests.

Tests are visible in the linked source, including on air. "Source recently active" only means a Browser source is reading the engine, not that OBS is broadcasting that scene. The overlay is optional in Instant mode.

## 7. OBS on another PC (LAN)

For a separate streaming PC (OBS on PC A, Open-Delay on PC B, same local network):

1. On the Open-Delay PC: **Setup -> OBS on another PC**, enable **Allow RTMP input from the local network**. The setting is saved at once and the desktop app restarts the engine (not while streaming). Only the media input is opened to the network; control, dock and overlay stay on this PC.
2. The panel shows this PC's IP address. If several networks are detected, pick the one shared with the OBS PC.
3. **LAN addresses of destinations** gives, per destination, an address like `rtmp://<IP>:<port>/<path>~<secret>`. Copy it.
4. In the other PC's OBS: **Server** = that LAN address; **Stream Key** = your usual key.
5. If Windows asks, allow Open-Delay on **private networks** only, and make sure the network type is **Private**.

The part after `~` is a per-PC secret: without it, connections from the network are refused. **Regenerate the LAN secret** creates a new one after confirmation: OBS instances connected from another PC are disconnected immediately and must use the new address. OBS on the same PC keeps `rtmp://127.0.0.1:...` with no secret.

> **Trusted network only.** The LAN stream and its secret travel **in clear text** (RTMP is not encrypted): another machine on the same network can read and reuse the secret. Use it only on a trusted private network, not on public, hotel or event Wi-Fi. Open-Delay refuses connections from non-private addresses (Internet, CGNAT VPNs such as `100.64.x.x`).
>
> **No tunnels.** OBS on the same PC publishes without a secret. Never forward the RTMP port through a local tunnel (ngrok, cloudflared) or a router port forward: a tunnel's connection arrives locally and would be admitted **without a secret**, exposing your input to the Internet.

If no address is shown, the PC has no private IPv4 address on an active Ethernet or Wi-Fi adapter (virtual WSL/Hyper-V, VirtualBox, VMware and Docker adapters are ignored). See [Troubleshooting](troubleshooting.md#firewall).
