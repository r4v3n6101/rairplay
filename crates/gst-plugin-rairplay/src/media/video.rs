use std::sync::{Arc, Weak};

use gst::{ClockTime, glib, prelude::*};
use gst_app::AppSrc;
use rairplay::playback::{
    ChannelHandle, Device, EndReason, Stream,
    video::{PacketKind, VideoDevice, VideoPacket, VideoParams},
};

use super::{
    formats,
    session::{Position, Session, Track},
};
use crate::{CAT, pad};

#[derive(Default)]
pub struct GstVideoDevice {
    pub max_fps: u32,
}

pub struct VideoStream {
    session: Arc<Session>,
    input: AppSrc,
    pad: gst::GhostPad,
    max_fps: u32,
    origin: Option<Origin>,
    configured: bool,
}

impl VideoDevice for GstVideoDevice {}

impl Device for GstVideoDevice {
    type Params = VideoParams;
    type Stream = VideoStream;
    type Error = glib::BoolError;

    async fn create(
        &self,
        id: &str,
        _: VideoParams,
        _: Weak<dyn ChannelHandle>,
    ) -> Result<VideoStream, Self::Error> {
        let max_fps = self.max_fps;
        Session::open(id, move |session, stream_id| {
            VideoStream::new(session, stream_id, max_fps)
        })
        .await
    }
}

impl Track for VideoStream {
    const NAME: &'static str = "video";

    fn positions(session: &Session) -> (&Position, &Position) {
        (&session.video, &session.audio)
    }
}

impl Stream for VideoStream {
    type Content = VideoPacket;
    type Error = gst::FlowError;

    fn on_data(&mut self, packet: VideoPacket) -> Result<(), Self::Error> {
        if packet.payload.is_empty() {
            return Ok(());
        }
        if self.configured && matches!(packet.kind, PacketKind::Payload) {
            return self.frame(packet);
        }
        if let Some(caps) = formats::video_input_caps(packet, self.max_fps)? {
            self.input.set_caps(Some(&caps));
            self.configured = true;
        }
        Ok(())
    }

    fn on_end(self, reason: EndReason<Self::Error>) {
        gst::debug!(CAT, "Video stream ended: {reason:?}");
    }
}

impl Drop for VideoStream {
    fn drop(&mut self) {
        self.session.video.reset();
        // Before the first frame autoconvert may have no parser to forward EOS.
        if self.origin.is_none() || !self.session.playing() || self.input.end_of_stream().is_err() {
            pad::schedule_remove(self.pad.upcast_ref());
        }
    }
}

impl VideoStream {
    fn new(
        session: Arc<Session>,
        stream_id: String,
        max_fps: u32,
    ) -> Result<Self, glib::BoolError> {
        let src = session.source()?;
        let template = src.pad_template("video_%u").unwrap();
        let input = AppSrc::builder()
            .format(gst::Format::Time)
            .is_live(true)
            .leaky_type(gst_app::AppLeakyType::Downstream)
            .max_bytes(0)
            .max_buffers(64)
            .build();
        let parser = gst::ElementFactory::make("autoconvert")
            .property("factory-names", gst::Array::new(["h264parse", "h265parse"]))
            .build()?;
        let filter = gst::ElementFactory::make("capsfilter")
            .property("caps", template.caps())
            .build()?;
        let bin = gst::Bin::new();
        let elements = [input.upcast_ref(), &parser, &filter];
        bin.add_many(elements)?;
        gst::Element::link_many(elements)?;
        let output = filter.static_pad("src").unwrap();
        bin.add_pad(&gst::GhostPad::with_target(&output)?)?;

        let (number, group) = session.pad_group();
        let pad = pad::builder(&template, group, stream_id)
            .name(Self::pad_name(number))
            .build();
        session.attach(&src, &bin, &pad)?;
        Ok(Self {
            session,
            input,
            pad,
            max_fps,
            origin: None,
            configured: false,
        })
    }

    fn frame(&mut self, packet: VideoPacket) -> Result<(), gst::FlowError> {
        let Some((pts, arrival)) = self.frame_time(packet.timestamp) else {
            return Ok(());
        };
        gst::trace!(
            CAT,
            obj = &self.input,
            "Video arrival={arrival}, PTS={pts}, queued={}, AirPlay={:#018x}",
            self.input.current_level_buffers(),
            packet.timestamp
        );
        let mut buffer = gst::Buffer::from_mut_slice(packet.payload);
        buffer.get_mut().unwrap().set_pts(pts);
        match self.input.push_buffer(buffer) {
            Ok(_) => self.session.video.publish(pts, arrival),
            // PLAYING can be reported before appsrc finishes flushing.
            Err(gst::FlowError::Flushing) => {
                self.origin = None;
                self.session.video.reset();
            }
            Err(err) => return Err(err),
        }
        Ok(())
    }

    fn frame_time(&mut self, timestamp: u64) -> Option<(ClockTime, ClockTime)> {
        let mut time = Self::time(&self.session, &self.input)?;
        if time.start.is_none()
            && let Some(origin) = &mut self.origin
        {
            if let Some(pts) = origin.pts(timestamp, time.now, &self.session) {
                return Some((pts, time.now));
            }
            // The sender can pause its clock without closing the stream. Rejoin
            // the audio timeline just as a new video track would.
            self.session.video.reset();
            time = Self::time(&self.session, &self.input)?;
        }

        let start = time.start.unwrap_or(time.now);
        self.origin = Some(Origin {
            timestamp,
            pts: start,
            settle_until: time.now + ClockTime::SECOND,
        });
        gst::debug!(
            CAT,
            obj = &self.input,
            "Video start: AirPlay={timestamp:#018x} ({}), arrival={}, PTS={start}",
            airplay_time(timestamp),
            time.now
        );
        Some((start, time.now))
    }
}

struct Origin {
    timestamp: u64,
    pts: ClockTime,
    settle_until: ClockTime,
}

impl Origin {
    fn pts(&mut self, timestamp: u64, now: ClockTime, session: &Session) -> Option<ClockTime> {
        // Subtract before scaling to preserve wraparound and reordered frames.
        let ticks = timestamp.wrapping_sub(self.timestamp) as i64;
        let delta = airplay_time(ticks.unsigned_abs());
        let mut pts = if ticks < 0 {
            self.pts.saturating_sub(delta)
        } else {
            self.pts.saturating_add(delta)
        };
        if pts.absdiff(now) >= ClockTime::SECOND {
            return None;
        }

        // The first frames can arrive in a burst. Leave one frame of headroom
        // and close a quarter of the gap, at most an eighth of the interval.
        if now < self.settle_until && ticks > 0 {
            let lead = session.video.lead_over(&session.audio);
            let excess = lead.saturating_sub(delta);
            let step = (excess / 4).min(delta / 8);
            pts -= step.min(pts.saturating_sub(now));
            self.timestamp = timestamp;
            self.pts = pts;
        }
        Some(pts)
    }
}

// AirPlay mirroring timestamps are seconds with 32 fractional bits.
fn airplay_time(stamp: u64) -> ClockTime {
    ClockTime::SECOND.mul_div_floor(stamp, 1 << 32).unwrap()
}
