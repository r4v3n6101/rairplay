use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddrV4, SocketAddrV6},
    sync::{Arc, atomic::Ordering},
};

use gst::prelude::ElementExtManual;
use rairplay::{
    ServiceFactory,
    config::{Config, DefaultKeychain, Features, Pairing},
    transport::DualStackListenerWithRtspRemap as Listener,
};
use tokio::runtime::{Builder, Handle, Runtime};
use tower::ServiceExt;

use crate::{
    CAT, RairplaySrc,
    media::{GstAudioDevice, GstVideoDevice, Receiver, SESSION, Session},
    pad,
};

mod discover;
use discover::Discovery;

pub type ReceiverConfig = Config<GstAudioDevice, GstVideoDevice, DefaultKeychain>;

pub struct Server {
    receiver: Arc<Receiver>,
    runtime: Option<Runtime>,
}

impl Server {
    pub fn start(src: &RairplaySrc) -> io::Result<Self> {
        let config = receiver_config(src);
        let port = src.port() as u16;
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("rairplay-rtsp")
            .enable_all()
            .build()?;
        let server = Self {
            receiver: Arc::new(Receiver::default()),
            runtime: Some(runtime),
        };
        server.receiver.src.set(Some(src));
        let runtime = server.runtime.as_ref().unwrap();
        let listener = {
            let _guard = runtime.enter();
            Listener::bind(
                SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port),
                SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, port, 0, 0),
            )?
        };

        let discovery = src
            .advertise()
            .then(|| Discovery::register(&config, port))
            .transpose()?;
        // All SETUPs on one RTSP connection share the pads and their timing.
        let receiver = server.receiver.clone();
        let service = ServiceFactory::new(Arc::new(config)).map_response(move |router| {
            let session = Arc::new(Session::new(receiver.clone()));
            router
                .into_service()
                .map_future(move |request| SESSION.scope(session.clone(), request))
        });
        runtime.spawn(async move {
            let _discovery = discovery;
            if let Err(err) = axum::serve(listener, service).await {
                gst::error!(CAT, "RTSP server: {err}");
            }
        });
        Ok(server)
    }

    pub fn set_playing(&self, playing: bool) {
        self.receiver.playing.store(playing, Ordering::Release);
    }

    pub fn stop(self) {
        if let Some(src) = self.receiver.src.upgrade() {
            self.receiver.src.set(None);
            for pad in src.src_pads() {
                pad::remove(&pad);
            }
        }
    }
}

fn receiver_config(src: &RairplaySrc) -> ReceiverConfig {
    let mut mac = rand::random::<[u8; 6]>();
    mac[0] = (mac[0] & 0xfe) | 0x02;
    let mut config = ReceiverConfig {
        name: src.receiver_name(),
        model: "AppleTV3,2".into(),
        mac_addr: mac.into(),
        pairing: Pairing::HomeKit,
        features: Features::ScreenMirroring
            | Features::ScreenMultiCodec
            | Features::AirPlayAudio
            | Features::ReceiveAudioAAC_LC
            | Features::BufferedAudio
            | Features::UnifiedAdvertisingInfo
            | Features::MFiSoft_FairPlay,
        ..Default::default()
    };
    config.video.width = src.width();
    config.video.height = src.height();
    config.video.fps = src.max_fps();
    config.video.device.max_fps = config.video.fps;
    config.audio.device.jitter_latency = src.jitter_latency();
    config
}

impl Drop for Server {
    fn drop(&mut self) {
        // A host can also change the pipeline state from a Tokio task.
        if Handle::try_current().is_ok() {
            self.runtime.take().unwrap().shutdown_background();
        }
    }
}
