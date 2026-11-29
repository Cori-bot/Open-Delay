# Aitum Vertical

> **Not yet qualified.** Open-Delay has not been tested with Aitum Vertical. Try this procedure on a private stream first, and please report the result (success or failure, OBS, Aitum Vertical and Open-Delay versions).

Aitum Vertical adds a second, vertical canvas to OBS with its own streaming outputs. To delay the vertical stream you need an Open-Delay route **separate** from the horizontal one: one route per output.

## Procedure to test

1. **Open-Delay**: configure a second destination for the vertical platform (for example the **TikTok** or **Custom RTMP** route): **Multi-stream -> Configure destination**, fill in the **Destination server**, tick **Enable destination**, **Save**. Note its **Local RTMP path**: the local address is `rtmp://127.0.0.1:<port>/<path>`.
2. **OBS**: open **Vertical Settings** (Aitum Vertical dock), **Streaming** section.
3. In the relevant output: **Server** = that route's local address; **Key** = the vertical platform's key.
4. Encode the vertical output as H.264, AAC, 2 s keyframe interval (see [OBS Studio, section 3](obs-studio.md#3-recommended-encoder-settings)). If **Use main OBS settings** is ticked, the main output's settings apply.
5. Start the vertical output, then check in Open-Delay that **this** route is connected and its effective delay is correct, independently of the horizontal route.

## Things to check during the test

- The two routes receive separate streams (two outputs in OBS, two connected routes in Open-Delay).
- An inactive route does not block the other.
- With **Aitum Multistream**, vertical outputs are controlled from Aitum Multistream's settings: apply the same configuration (local server and key) there.
- TikTok renews its stream key for each broadcast: update it in Aitum, never in Open-Delay.
- OBS multitrack video with Aitum Vertical as an extra canvas has not been tested: prefer a separate vertical output into its own route.
