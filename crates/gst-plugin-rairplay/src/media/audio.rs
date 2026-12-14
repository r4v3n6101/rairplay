use std::sync::{
    Arc, LazyLock, Weak,
    atomic::{AtomicU32, Ordering},
};

use gst::{ClockTime, glib, prelude::*};
use gst_app::AppSrc;
use gst_rtp::RTPBuffer;
use rairplay::playback::{
    ChannelHandle, Device, EndReason, Stream,
    audio::{AudioDevice, AudioPacket, AudioParams},
};

use super::{
    formats,
    session::{Position, Session, Time, Track},
};
use crate::{CAT, pad};

#[derive(Default)]
pub struct GstAudioDevice {
    pub jitter_latency: u32,
    volume: AtomicU32,
}

pub struct AudioStream {
    session: Arc<Session>,
    input: AppSrc,
    pad: gst::GhostPad,
    jitter: gst::Element,
    duration: ClockTime,
}

impl AudioDevice for GstAudioDevice {
    fn get_volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Relaxed))
    }

    fn set_volume(&self, value: f32) {
        self.volume.store(value.to_bits(), Ordering::Relaxed);
    }
}

impl Device for GstAudioDevice {
    type Params = AudioParams;
    type Stream = AudioStream;
    type Error = glib::BoolError;

    async fn create(
        &self,
        id: &str,
        params: AudioParams,
        _: Weak<dyn ChannelHandle>,
    ) -> Result<AudioStream, Self::Error> {
        let latency = self.jitter_latency;
        Session::open(id, move |session, stream_id| {
            AudioStream::new(session, stream_id, params, latency)
        })
        .await
    }
}

impl Track for AudioStream {
    const NAME: &'static str = "audio";

    fn positions(session: &Session) -> (&Position, &Position) {
        (&session.audio, &session.video)
    }
}

impl Stream for AudioStream {
    type Content = AudioPacket;
    type Error = gst::FlowError;

    fn on_data(&mut self, packet: AudioPacket) -> Result<(), Self::Error> {
        let mut buffer = gst::Buffer::from_mut_slice(packet.rtp);
        let buf = buffer.get_mut().unwrap();
        let Some(time) = self.prepare_rtp(buf) else {
            return Ok(());
        };
        buf.set_dts(time.start);
        buf.set_pts(time.start);
        buf.set_duration(self.duration);
        gst::ReferenceTimestampMeta::add(buf, &ARRIVAL, time.now, None);
        match self.input.push_buffer(buffer) {
            Ok(_) => Ok(()),
            // appsrc may still be flushing on resume. Rebase RTP on the next packet.
            Err(gst::FlowError::Flushing) => {
                self.session.audio.reset();
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    fn on_end(self, reason: EndReason<Self::Error>) {
        gst::debug!(
            CAT,
            obj = &self.jitter,
            "Audio stream ended: {reason:?}, {}",
            self.jitter.property::<gst::Structure>("stats")
        );
    }
}

impl Drop for AudioStream {
    fn drop(&mut self) {
        self.session.audio.reset();
        if !self.session.playing() || self.input.end_of_stream().is_err() {
            pad::schedule_remove(self.pad.upcast_ref());
        }
    }
}

static ARRIVAL: LazyLock<gst::Caps> =
    LazyLock::new(|| gst::Caps::new_empty_simple("timestamp/x-rairplay-arrival"));

impl AudioStream {
    fn new(
        session: Arc<Session>,
        stream_id: String,
        params: AudioParams,
        latency: u32,
    ) -> Result<Self, glib::BoolError> {
        let src = session.source()?;
        let template = src.pad_template("audio_%u").unwrap();
        let (rtp, raw) = formats::aac_caps(params)?;
        let input = AppSrc::builder()
            .caps(&rtp)
            .format(gst::Format::Time)
            .is_live(true)
            .leaky_type(gst_app::AppLeakyType::Downstream)
            .do_timestamp(true)
            .max_bytes(1024 * 1024)
            .build();
        let jitter = gst::ElementFactory::make("rtpjitterbuffer")
            .property_from_str("mode", "synced")
            .property("latency", latency)
            .property("post-drop-messages", true)
            .build()?;
        observe_audio(&jitter, session.clone());
        // AirPlay sends a complete AAC unit even on the first packet after a gap.
        let depay = gst::ElementFactory::make("rtpmp4gdepay").build()?;
        let filter = gst::ElementFactory::make("capsfilter")
            .property("caps", raw)
            .build()?;
        let bin = gst::Bin::new();
        let elements = [input.upcast_ref(), &jitter, &depay, &filter];
        bin.add_many(elements)?;
        gst::Element::link_many(elements)?;
        let output = filter.static_pad("src").unwrap();
        bin.add_pad(&gst::GhostPad::with_target(&output)?)?;

        let (number, group) = session.pad_group();
        let pad = pad::builder(&template, group, stream_id)
            .name(Self::pad_name(number))
            .build();
        session.attach(&src, &bin, &pad)?;
        let duration = ClockTime::SECOND
            .mul_div_floor(
                u64::from(params.samples_per_frame),
                u64::from(params.codec.sample_rate),
            )
            .unwrap();
        Ok(Self {
            session,
            input,
            pad,
            jitter,
            duration,
        })
    }

    fn prepare_rtp(&mut self, buf: &mut gst::BufferRef) -> Option<Time> {
        let mut rtp = RTPBuffer::from_buffer_writable(buf).ok()?;
        if rtp.payload_size() == 0 {
            return None;
        }
        let time = Self::time(&self.session, &self.input)?;
        gst::trace!(
            CAT,
            obj = &self.input,
            "Audio arrival={}, seq={}, RTP={}, queued={}",
            time.now,
            rtp.seq(),
            rtp.timestamp(),
            self.input.current_level_buffers()
        );
        // One AAC access unit per packet. Buffered audio reuses the PT bits for sequence numbers.
        rtp.set_payload_type(formats::AAC_PAYLOAD_TYPE);
        rtp.set_marker(true);
        if let Some(start) = time.start {
            // RTP timestamps keep advancing while a live stream is paused.
            self.jitter.emit_by_name::<()>("clear-pt-map", &[]);
            gst::debug!(
                CAT,
                obj = &self.input,
                "Audio start: RTP={}, arrival={}, PTS={}",
                rtp.timestamp(),
                time.now,
                start
            );
            // Give the jitter buffer a fresh starting sequence on resume.
            let mut caps = self.input.caps().unwrap();
            caps.make_mut().set("seqnum-base", u32::from(rtp.seq()));
            self.input.set_caps(Some(&caps));
        }
        Some(time)
    }
}

// Match the jitter buffer's PTS to the packet's original arrival before depayloading.
fn observe_audio(jitter: &gst::Element, session: Arc<Session>) {
    let pad = jitter.static_pad("src").unwrap();
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(buf) = info.buffer_mut()
            && let Some(pts) = buf.pts()
            && let Some(arrival) = buf.make_mut().meta_mut::<gst::ReferenceTimestampMeta>()
        {
            session.audio.publish(pts, arrival.timestamp());
            let _ = arrival.remove();
        }
        gst::PadProbeReturn::Ok
    });
}
