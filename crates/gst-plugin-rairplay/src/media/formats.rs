use gst::glib;
use mp4_atom::{Atom, Decode, Hvc1};
use rairplay::playback::{
    audio::{AudioParams, CodecKind},
    video::{PacketKind, VideoPacket},
};

pub const AAC_PAYLOAD_TYPE: u8 = 96;

pub fn audio_caps() -> gst::Caps {
    gst::Caps::from([aac_format()])
}

pub fn video_caps() -> gst::Caps {
    let mut caps = gst::Caps::from([avc_format(), hevc_format()]);
    caps.make_mut().set("parsed", true);
    caps
}

pub fn aac_caps(params: AudioParams) -> Result<(gst::Caps, gst::Caps), glib::BoolError> {
    let config = aac_config(params)?;
    let rate = params.codec.sample_rate as i32;
    let rtp = gst::Caps::builder("application/x-rtp")
        .field("media", "audio")
        .field("payload", i32::from(AAC_PAYLOAD_TYPE))
        .field("mode", "generic")
        .field("clock-rate", rate)
        .field("encoding-name", "MPEG4-GENERIC")
        .field("channels", 2i32)
        .field("config", format!("{config:04x}"))
        .field("constantduration", params.samples_per_frame as i32)
        .build();

    let mut raw = aac_format();
    raw.set("rate", rate);
    raw.set("framed", true);
    raw.set("codec_data", gst::Buffer::from_slice(config.to_be_bytes()));

    Ok((rtp, raw.into()))
}

pub fn video_input_caps(
    packet: VideoPacket,
    max_fps: u32,
) -> Result<Option<gst::Caps>, gst::FlowError> {
    let (mut format, config) = match packet.kind {
        PacketKind::AvcC(_) => (avc_format(), gst::Buffer::from_mut_slice(packet.payload)),
        PacketKind::Hvc1(_) => (hevc_format(), hevc_config(&packet.payload)?),
        _ => return Ok(None),
    };

    format.set("codec_data", config);
    // AirPlay advertises a ceiling. Frame intervals come from the sender's PTS.
    format.set("framerate", gst::Fraction::new(0, 1));
    format.set("max-framerate", gst::Fraction::from_integer(max_fps as i32));

    Ok(Some(format.into()))
}

fn aac_format() -> gst::Structure {
    gst::Structure::builder("audio/mpeg")
        .field("mpegversion", 4i32)
        .field("stream-format", "raw")
        .field("channels", 2i32)
        .field("rate", gst::List::new([44100i32, 48000]))
        .build()
}

fn aac_config(params: AudioParams) -> Result<u16, glib::BoolError> {
    let codec = params.codec;
    let frequency_index = match (codec.kind, codec.channels, codec.sample_rate) {
        (CodecKind::Aac, 2, 44100) => 4,
        (CodecKind::Aac, 2, 48000) => 3,
        _ => {
            return Err(glib::bool_error!(
                "Expected stereo AAC-LC at 44.1 or 48 kHz, got {codec:?}"
            ));
        }
    };

    let short_frame = match params.samples_per_frame {
        1024 => 0,
        960 => 1,
        spf => return Err(glib::bool_error!("Unsupported AAC-LC frame length {spf}")),
    };

    // MPEG-4 AudioSpecificConfig: AAC-LC, frequency index, stereo, frameLengthFlag.
    Ok((2 << 11) | (frequency_index << 7) | (2 << 3) | (short_frame << 2))
}

fn avc_format() -> gst::Structure {
    gst::Structure::builder("video/x-h264")
        .field("stream-format", "avc")
        .field("alignment", "au")
        .build()
}

fn hevc_format() -> gst::Structure {
    gst::Structure::builder("video/x-h265")
        .field("stream-format", "hvc1")
        .field("alignment", "au")
        .build()
}

// AirPlay wraps HEVC decoder configuration in an ISO BMFF sample entry.
fn hevc_config(mut payload: &[u8]) -> Result<gst::Buffer, gst::FlowError> {
    let mut config = Vec::new();
    Hvc1::decode(&mut payload)
        .and_then(|entry| entry.hvcc.encode_body(&mut config))
        .map_err(|_| gst::FlowError::NotNegotiated)?;

    Ok(gst::Buffer::from_mut_slice(config))
}
