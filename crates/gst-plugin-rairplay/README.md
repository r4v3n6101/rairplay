# rairplaysrc

`rairplaysrc` receives H.264 or H.265 AirPlay screen mirroring and stereo AAC-LC in a GStreamer pipeline. It listens for RTSP on port 5200 and announces the receiver as `rairplay` over mDNS. Pairing uses rairplay's `DefaultKeychain`, which has a fixed identity and keeps paired peers in memory for the lifetime of the receiver.

## Play with Nix

Run the receiver from the workspace root on macOS or a Linux desktop.

```sh
nix run .#gst-live
nix run .#gst-live -- receiver-name="Living Room" width=1280 height=720 max-fps=60
```

Choose the receiver in AirPlay. The first session opens a video window and plays audio through the system output. Arguments after `--` set `rairplaysrc` properties. Press Ctrl+C to stop the receiver.

The [gst-live app](package.nix) uses [decodebin](https://gstreamer.freedesktop.org/documentation/playback/decodebin.html) to select decoders. On macOS it includes `gst-libav`, uses software video decoding to avoid VideoToolbox's frame reordering delay and sets the audio output buffer to 40 ms. Both outputs follow the pipeline clock.

The sender can replace `audio_0` after a pause. The [`:` operator](https://gstreamer.freedesktop.org/documentation/tools/gst-launch.html) lets `gst-launch-1.0` link the new pad each time. Connecting it directly to `decodebin` lets the old audio stream finish before the next one starts.

## Build the plugin

From the workspace root, build the package and enter the shell with the matching GStreamer tools and runtime plugins.

```sh
nix build .#gst-rairplay
nix develop
export GST_PLUGIN_PATH_1_0="$PWD/result/lib/gstreamer-1.0${GST_PLUGIN_PATH_1_0:+:$GST_PLUGIN_PATH_1_0}"
gst-inspect-1.0 rairplaysrc
```

The installed module is `libgstrairplay.so` on Linux and `libgstrairplay.dylib` on macOS. A Nix application can include `gst-rairplay` in its `buildInputs`. The package propagates GStreamer and the Base, Good and Bad plugin sets. Use GStreamer 1.24 or newer with `appsrc`, `rtpjitterbuffer`, `rtpmp4gdepay`, `autoconvert`, `h264parse` and `h265parse`. Applications select their own decoders and sinks. [GStreamer plugin search paths](https://gstreamer.freedesktop.org/documentation/gstreamer/running.html)

For a Cargo build from the checkout, initialize the FairPlay submodule and use `cargo-c` to install the plugin into a local prefix. The crate declares the GStreamer installation directory in its manifest. [Upstream Rust plugin installation](https://github.com/GStreamer/gst-plugins-rs#building)

```sh
git submodule update --init -- 3rdparty/shairplay
cargo cinstall --release -p gst-plugin-rairplay --library-type cdylib --prefix "$PWD/target/gst-install"
```

## Properties

Set these properties in NULL or READY. The advertised display parameters let the sender choose its stream format. They do not resize frames or change the timestamps.

| Property | Default | Purpose |
| --- | --- | --- |
| `receiver-name` | `rairplay` | Receiver name |
| `port` | 5200 | RTSP listening port |
| `advertise` | `true` | Announce the receiver over mDNS |
| `advertise-addresses` | empty | Comma-separated IPv4 or IPv6 addresses to publish over mDNS. Leave empty for automatic updates. RTSP still listens on both address families. |
| `width` | 1920 | Advertised display width in pixels |
| `height` | 1080 | Advertised display height in pixels |
| `max-fps` | 30 | Advertised frame rate limit in frames per second |
| `jitter-latency` | 150 | Time in milliseconds for the RTP jitter buffer to reorder audio packets |

To print the first session's negotiated caps without playing it, run the following pipeline.

```sh
gst-launch-1.0 -v rairplaysrc name=air receiver-name="GStreamer AirPlay" \
  air.video_0 : queue ! fakesink async=false \
  air.audio_0 : fakesink async=false
```

## Pads and timing

| Sometimes pad | Media |
| --- | --- |
| `audio_%u` | `audio/mpeg, mpegversion=4, stream-format=raw`. One stereo AAC-LC access unit per buffer at the negotiated 44.1 or 48 kHz. |
| `video_%u` | `video/x-h264, stream-format=avc` or `video/x-h265, stream-format=hvc1`. Both have `parsed=true, alignment=au` and decoder configuration in `codec_data`. |

Applications can link each new pad from `pad-added` and release its downstream branch on `pad-removed`. A control connection gets a pad number on its first media SETUP and keeps it across pauses and subsequent SETUPs. Numbering starts at zero each time the server starts (READY → PAUSED).

Audio and video on that connection share a GStreamer `group-id`. Their `STREAM_START` IDs are `rairplay/<session-id>/audio` and `rairplay/<session-id>/video`. An audio-only or video-only connection creates just its negotiated pad. Each linked branch can use its own `queue` and decoder.

If a new SETUP arrives while the previous pad of the same name is draining, the plugin waits asynchronously for `pad-removed`. It rejects the request if the old pad is still present after one second.

Realtime UDP and buffered TCP deliver one AAC access unit per packet. The plugin uses `GstRTPBuffer` to set the marker and payload type, preserving the 16-bit sequence number and sample timestamp. The [jitter buffer](https://gstreamer.freedesktop.org/documentation/rtpmanager/rtpjitterbuffer.html) derives audio PTS from the RTP clock. The session pairs that PTS with the packet's original arrival time so a video stream can join later. [Shairport Sync buffered audio reader](https://github.com/mikebrady/shairport-sync/blob/master/ap2_buffered_audio_processor.c#L278-L290)

The AirPlay configuration packet provides the video format. For H.265, `mp4-atom` extracts the decoder configuration from the `hvc1` sample entry. [GStreamer autoconvert](https://gstreamer.freedesktop.org/documentation/autoconvert/autoconvert.html) selects `h264parse` or `h265parse` from the input caps. The parser handles NAL units and marks delta frames. Applications can link a decoder directly to the video pad.

In NTP-mode mirroring, bytes 8–15 of the video header hold a little-endian 32.32 timestamp. For each frame, `airplay_time` converts the difference from the current video time origin to nanoseconds. A difference of `1 << 32` represents one second. [AirPlay video header](https://openairplay.github.io/airplay-spec/screen_mirroring/stream_packets.html) · [NTP timestamp format](https://www.rfc-editor.org/rfc/rfc5905.html#section-6)

The first media packet on a connection starts the timeline at the pipeline's running time. Either track can join later, including after a pause. Its starting PTS is the current running time plus the active track's estimated lead over packet arrival. Each on-time packet contributes 1/16 of the estimate. Late packets are ignored so a burst of delayed frames cannot pull the other track's starting PTS into the past.

The first video frames sometimes arrive in a burst. During the first second, the plugin gradually reduces any excess video lead over audio (or the pipeline clock for video alone). It allows one frame of headroom and shortens each forward interval by at most 1/8. After that, video follows the sender's timestamps exactly. Audio keeps its RTP timing throughout.

If the sender pauses its video clock while keeping the stream open, video PTS can diverge from the pipeline's running time. At a difference of one second or more the next frame starts a new video timeline aligned to active audio, or to the pipeline clock if audio is absent.

The plugin signals variable-rate video with `framerate=0/1` and sets `max-framerate` to the same limit it advertises to AirPlay as `maxFPS`. The parser can report a frame rate from the bitstream. Frame PTS follow the sender's timestamps.

The plugin adds no fixed video latency. Applications can adjust playback latency on the pipeline. Keep sink synchronization enabled for playback.

This local estimate can include differences in network delay. The plugin receives no [AirPlay sync packets](https://openairplay.github.io/airplay-spec/audio/rtp_streams.html#sync-packets) mapping RTP samples to the sender's clock. It runs without an NTP or PTP service.

Set `GST_DEBUG=rairplaysrc:6` for initial timestamps and audio jitter statistics at stream end. Level 7 also logs each incoming packet's arrival time, the number of queued `appsrc` buffers, and the RTP sequence and timestamp or the original AirPlay video timestamp and PTS. The [jitter buffer](https://gstreamer.freedesktop.org/documentation/rtpmanager/rtpjitterbuffer.html#rtpjitterbuffer:post-drop-messages) reports packet drops on the GStreamer bus as `drop-msg` messages.
