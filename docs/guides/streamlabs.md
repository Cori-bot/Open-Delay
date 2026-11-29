# Streamlabs Desktop

Same principle as OBS: Streamlabs sends to Open-Delay's local address and the stream key stays in Streamlabs.

> **Not yet qualified.** These steps follow Streamlabs' public help and have not been verified on a recent install. Labels may vary by version and language.

## 1. Prepare the destination in Open-Delay

1. **Setup -> Open setup assistant**.
2. **Software**: **Streamlabs**.
3. **Output**: the **Platform** and destination **Server**, without a stream key.
4. **Connect your output**: copy `rtmp://127.0.0.1:<port>/<path>`.

## 2. Configure Streamlabs

1. **Settings -> Stream**.
2. If a platform account is connected, use the custom ingest option at the bottom of the page.
3. **Stream Type**: **Custom Streaming Server**.
4. **URL**: the local address copied from Open-Delay.
5. **Stream key**: your usual platform key.
6. Confirm (**Done**).

Using a custom server disables Streamlabs' native platform integrations (as its own help notes). Turn off any built-in delay option in Streamlabs. Enhanced RTMP and multitrack have never been tested with Streamlabs: prefer single-track H.264/AAC.

> **Several platforms with a delay.** Free Streamlabs Desktop limits custom RTMP destinations to one at a time. To delay several platforms, use OBS with a multi-output plugin (for example Aitum Multistream) or Streamlabs Ultra. Otherwise delay a single platform.

## 3. Encoder settings

Same as OBS (see [OBS Studio, section 3](obs-studio.md#3-recommended-encoder-settings)): H.264, AAC, **CBR**, **keyframe interval 2 s**, high or main profile, default B-frames (**0** for Kick). In Streamlabs these are under **Settings -> Output**, advanced mode.

## 4. Start

Click **Go Live**, check the route state in Open-Delay and prepare your delay (see [OBS Studio, section 4](obs-studio.md#4-start-and-prepare-the-delay)).

Dock and overlay URLs are the same as for OBS. Add the overlay as a Browser Source at 1920x1080. Custom browser docks in Streamlabs have not been verified.
