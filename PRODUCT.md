# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Streamers using Windows 10/11, OBS Studio or Streamlabs. The priority is operating the app during a live stream: state must be immediately legible and controls must respond without delay.

## Product Purpose

Open-Delay is a free local application for preparing a streaming delay, entering it instantly or building it progressively, and returning to live. The operator must always understand the real state of each output and the currently effective delay.

## Operating Context

The desktop application uses a bundled Tauri interface. OBS browser docks, browser-source overlays and a Stream Deck plugin also connect to the same local engine. Users keep platform stream keys in OBS/Streamlabs. Language is French or English.

## Capabilities and Constraints

Seven screens cover the dashboard, destinations, overlay editor, Stream Deck, setup, help and settings. Windows automatically allocates local ports. Explicit pending, recovery, degraded, disconnected and error states must not be confused with a protected delay. Routes are independent. Media is relayed byte for byte without transcoding: H.264/AAC over classic FLV, and Enhanced RTMP v1/v2 video (H.264, HEVC, AV1, VP9) and audio (AAC, Opus, FLAC, AC-3, E-AC-3, MP3), multitrack (including the Twitch Enhanced Broadcasting layout), RTMP aggregate messages and midstream codec configuration changes. These paths are verified on a synthetic FFmpeg bench, not yet with a real OBS Enhanced Broadcasting session. A delay is rebuilt after an OBS reconnect instead of silently returning live. Dump (cut the next N seconds of the delayed output, never broadcast) and Panic (immediate live return that sends no delayed packet) are available from the dashboard, global hotkeys and the Stream Deck. Each route shows live OBS encoder diagnostics against a dated platform limits table; they never change the delay. LAN ingest is opt-in and requires a per-machine secret in the copyable LAN URL; regenerating it disconnects LAN publishers. The Twitch ingest list is fetched only when the user clicks. The dashboard shows measured engine CPU and memory. Known limits: an open-GOP HEVC stream (CRA/RASL) is not decodable right after a cut; the first platform connect waits for the first coded frame. No account, activation, fabricated telemetry or unsolicited outbound stream.

The application is source-available, free to use and redistribute under its existing license, including for monetized streaming. Sale of the software is prohibited. No proprietary InstantDelay files or branding are distributed.

## Brand Commitments

Name: Open-Delay. Preserve the existing in-app three slanted bars and lowercase wordmark, which the user explicitly likes. Use the same mark throughout the product and authentic marks for third-party services. The user asks for an identity of its own rather than copying InstantDelay.

## Evidence on Hand

Existing source, design research and working media tests are local to this workspace. The only performance figures are the local measurements in docs/BENCHMARK.md (one machine, synthetic source). There is no production usage telemetry, benchmark proving superiority, side-by-side comparison with InstantDelay, or evidence of real Stream Deck hardware use; do not invent those claims.

## Product Principles

- Show measured output and connection state, not merely a requested target.
- Make the live return obvious and immediately available when relevant.
- Preserve a calm, fast workflow across desktop, dock and keyboard.
- Keep sensitive stream credentials out of application configuration and logs.
- Make recovery, limitations and errors understandable without obscuring controls.

## Accessibility & Inclusion

Keep full keyboard operation, visible focus, reduced-motion support and sufficient contrast. Do not rely on color alone to communicate safety or connectivity.
