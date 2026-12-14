use std::sync::{LazyLock, Mutex};

use gst::{glib, prelude::*, subclass::prelude::*};

use super::{
    media::{audio_caps, video_caps},
    server::Server,
};

const DEFAULT_NAME: &str = "rairplay";
const DEFAULT_PORT: u32 = 5200;

#[derive(Default, glib::Properties)]
#[properties(wrapper_type = super::RairplaySrc)]
pub struct RairplaySrc {
    #[property(
        name = "receiver-name", type = String, member = name, get, set = Self::set_receiver_name,
        construct, default = DEFAULT_NAME, blurb = "AirPlay receiver name", mutable_ready
    )]
    #[property(
        name = "port", type = u32, member = port, get, set, construct,
        minimum = 1, maximum = u32::from(u16::MAX), default = DEFAULT_PORT,
        blurb = "RTSP listening port", mutable_ready
    )]
    #[property(
        name = "advertise", type = bool, member = advertise, get, set, construct,
        default = true, blurb = "Announce the receiver over mDNS", mutable_ready
    )]
    #[property(
        name = "width", type = u32, member = width, get, set, construct,
        minimum = 1, default = 1920, blurb = "Advertised display width in pixels", mutable_ready
    )]
    #[property(
        name = "height", type = u32, member = height, get, set, construct,
        minimum = 1, default = 1080, blurb = "Advertised display height in pixels", mutable_ready
    )]
    #[property(
        name = "max-fps", type = u32, member = max_fps, get, set, construct,
        minimum = 1, maximum = i32::MAX as u32, default = 60,
        blurb = "Maximum frame rate advertised to the sender", mutable_ready
    )]
    #[property(
        name = "jitter-latency", type = u32, member = jitter_latency, get, set, construct,
        default = 80, blurb = "Audio RTP jitter buffer latency in milliseconds", mutable_ready
    )]
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    name: String,
    width: u32,
    height: u32,
    max_fps: u32,
    jitter_latency: u32,
    port: u32,
    advertise: bool,
    server: Option<Server>,
}

#[glib::object_subclass]
impl ObjectSubclass for RairplaySrc {
    const NAME: &'static str = "GstRairplaySrc";
    type Type = super::RairplaySrc;
    type ParentType = gst::Bin;
}

#[glib::derived_properties]
impl ObjectImpl for RairplaySrc {
    fn constructed(&self) {
        self.parent_constructed();
        // A bin with no connected clients is still a live source.
        self.obj().set_element_flags(gst::ElementFlags::SOURCE);
        self.obj()
            .set_suppressed_flags(gst::ElementFlags::SOURCE | gst::ElementFlags::SINK);
    }
}

impl GstObjectImpl for RairplaySrc {}
impl BinImpl for RairplaySrc {}

impl ElementImpl for RairplaySrc {
    fn metadata() -> Option<&'static gst::subclass::ElementMetadata> {
        static META: LazyLock<gst::subclass::ElementMetadata> = LazyLock::new(|| {
            gst::subclass::ElementMetadata::new(
                "AirPlay receiver",
                "Source/Network/Audio/Video",
                "Receive AAC audio and H.264/H.265 screen mirroring from AirPlay clients",
                env!("CARGO_PKG_AUTHORS"),
            )
        });
        Some(&META)
    }

    fn pad_templates() -> &'static [gst::PadTemplate] {
        static TEMPLATES: LazyLock<[gst::PadTemplate; 2]> = LazyLock::new(|| {
            [
                gst::PadTemplate::new(
                    "audio_%u",
                    gst::PadDirection::Src,
                    gst::PadPresence::Sometimes,
                    &audio_caps(),
                )
                .unwrap(),
                gst::PadTemplate::new(
                    "video_%u",
                    gst::PadDirection::Src,
                    gst::PadPresence::Sometimes,
                    &video_caps(),
                )
                .unwrap(),
            ]
        });
        &*TEMPLATES
    }

    fn change_state(
        &self,
        transition: gst::StateChange,
    ) -> Result<gst::StateChangeSuccess, gst::StateChangeError> {
        use gst::StateChange::*;

        match transition {
            ReadyToPaused => self.start()?,
            PlayingToPaused => self.set_playing(false),
            PausedToReady => self.stop(),
            _ => {}
        }

        match (transition, self.parent_change_state(transition)) {
            (ReadyToPaused, Err(err)) => {
                self.stop();
                Err(err)
            }
            (ReadyToPaused | PlayingToPaused, Ok(_)) => Ok(gst::StateChangeSuccess::NoPreroll),
            (PausedToPlaying, Ok(result)) => {
                self.set_playing(true);
                Ok(result)
            }
            (_, result) => result,
        }
    }
}

impl RairplaySrc {
    fn set_receiver_name(&self, name: Option<String>) {
        self.state.lock().unwrap().name = name.unwrap_or_else(|| DEFAULT_NAME.into());
    }

    fn set_playing(&self, playing: bool) {
        if let Some(server) = &self.state.lock().unwrap().server {
            server.set_playing(playing);
        }
    }

    fn start(&self) -> Result<(), gst::StateChangeError> {
        let server = Server::start(&self.obj()).map_err(|err| {
            gst::element_error!(
                self.obj(),
                gst::ResourceError::OpenRead,
                ("Could not start AirPlay receiver: {err}")
            );
            gst::StateChangeError
        })?;
        self.state.lock().unwrap().server = Some(server);
        Ok(())
    }

    fn stop(&self) {
        let server = self.state.lock().unwrap().server.take();
        if let Some(server) = server {
            server.stop();
        }
    }
}
