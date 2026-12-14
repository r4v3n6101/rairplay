//! Shared state and timing for the tracks of one RTSP connection.

use std::{
    mem::DropGuard,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};

use gst::{ClockTime, glib, prelude::*};
use gst_app::AppSrc;
use rairplay::playback::Stream;
use tokio::{sync::mpsc, time::timeout};

use crate::{CAT, RairplaySrc, pad};

tokio::task_local! {
    pub static SESSION: Arc<Session>;
}

pub trait Track: Stream {
    const NAME: &'static str;

    /// The current track's position and the peer it synchronizes with.
    fn positions(session: &Session) -> (&Position, &Position);

    fn pad_name(number: u32) -> String {
        format!("{}_{number}", Self::NAME)
    }

    fn time(session: &Session, input: &AppSrc) -> Option<Time> {
        if !session.playing() {
            return None;
        }
        let base = input.base_time()?;
        let now = input.current_clock_time()?.checked_sub(base)?;
        let (position, peer) = Self::positions(session);
        let start = position.start(peer, base, now);
        Some(Time { now, start })
    }
}

#[derive(Default)]
pub struct Receiver {
    pub src: glib::WeakRef<RairplaySrc>,
    pub playing: AtomicBool,
    next_session: AtomicU32,
}

pub struct Session {
    pub audio: Position,
    pub video: Position,
    pads: OnceLock<(u32, gst::GroupId)>,
    receiver: Arc<Receiver>,
}

pub struct Time {
    pub now: ClockTime,
    pub start: Option<ClockTime>,
}

pub struct Position {
    base: AtomicU64,
    offset: AtomicU64,
}

impl Default for Position {
    fn default() -> Self {
        Self {
            base: AtomicU64::new(u64::MAX),
            offset: AtomicU64::new(0),
        }
    }
}

impl Position {
    pub fn publish(&self, pts: ClockTime, arrival: ClockTime) {
        // A burst of late packets would pull a joining track into the past.
        let Some(lead) = pts.checked_sub(arrival) else {
            return;
        };
        let previous = self.offset.load(Ordering::Relaxed);
        let offset = previous - previous / 16 + lead.nseconds() / 16;
        self.offset.store(offset, Ordering::Relaxed);
    }

    pub fn reset(&self) {
        self.base.store(u64::MAX, Ordering::Release);
    }

    pub fn lead_over(&self, peer: &Self) -> ClockTime {
        let base = self.base.load(Ordering::Acquire);
        let offset = self.offset.load(Ordering::Relaxed);
        ClockTime::from_nseconds(offset.saturating_sub(peer.offset_at(base)))
    }

    fn start(&self, peer: &Position, base: ClockTime, now: ClockTime) -> Option<ClockTime> {
        // Only a new track or a change of base time after PAUSED needs an anchor.
        let base = base.nseconds();
        if self.base.load(Ordering::Relaxed) == base {
            return None;
        }

        let offset = peer.offset_at(base);
        self.offset.store(offset, Ordering::Relaxed);
        self.base.store(base, Ordering::Release);

        Some(now.saturating_add(ClockTime::from_nseconds(offset)))
    }

    fn offset_at(&self, base: u64) -> u64 {
        if self.base.load(Ordering::Acquire) == base {
            self.offset.load(Ordering::Relaxed)
        } else {
            0
        }
    }
}

impl Session {
    pub fn new(receiver: Arc<Receiver>) -> Self {
        Self {
            audio: Position::default(),
            video: Position::default(),
            pads: OnceLock::new(),
            receiver,
        }
    }

    pub async fn open<T: Track>(
        id: &str,
        build: impl FnOnce(Arc<Session>, String) -> Result<T, glib::BoolError> + Send + 'static,
    ) -> Result<T, glib::BoolError> {
        let session = SESSION
            .try_get()
            .map_err(|_| glib::bool_error!("Missing RTSP session"))?;
        session.wait_for_removal::<T>().await?;

        // Element construction and pad-added callbacks may block the network worker.
        let stream_id = format!("rairplay/{id}/{}", T::NAME);
        tokio::task::spawn_blocking(move || build(session, stream_id))
            .await
            .map_err(|err| glib::bool_error!("Stream setup failed: {err}"))?
            .inspect_err(|err| gst::warning!(CAT, "Stream setup failed: {err}"))
    }

    pub fn playing(&self) -> bool {
        self.receiver.playing.load(Ordering::Acquire)
    }

    pub fn pad_group(&self) -> (u32, gst::GroupId) {
        *self.pads.get_or_init(|| {
            let number = self.receiver.next_session.fetch_add(1, Ordering::Relaxed);
            (number, gst::GroupId::next())
        })
    }

    pub fn source(&self) -> Result<RairplaySrc, glib::BoolError> {
        self.receiver
            .src
            .upgrade()
            .ok_or_else(|| glib::bool_error!("AirPlay receiver stopped"))
    }

    pub fn attach(
        &self,
        src: &RairplaySrc,
        bin: &gst::Bin,
        pad: &gst::GhostPad,
    ) -> Result<(), glib::BoolError> {
        pad::attach(src.upcast_ref(), bin.upcast_ref(), pad)?;

        // SETUP may have raced with shutdown while the new pad was being added.
        self.source()
            .inspect_err(|_| pad::remove(pad.upcast_ref()))?;

        Ok(())
    }

    async fn wait_for_removal<T: Track>(&self) -> Result<(), glib::BoolError> {
        let Some(&(number, _)) = self.pads.get() else {
            return Ok(());
        };

        let src = self.source()?;
        let name = T::pad_name(number);
        let Some(old) = src.static_pad(&name) else {
            return Ok(());
        };

        // TEARDOWN can return while the old branch is still draining EOS.
        let (tx, mut rx) = mpsc::channel(1);
        let handler = src.connect_pad_removed(move |_, pad| {
            if pad == &old {
                let _ = tx.try_send(());
            }
        });
        let _disconnect = DropGuard::new(handler, |id| src.disconnect(id));

        // Recheck after subscribing in case removal raced with connect_pad_removed.
        if src.static_pad(&name).is_some()
            && timeout(Duration::from_secs(1), rx.recv()).await.is_err()
        {
            return Err(glib::bool_error!(
                "Session already has an active {} stream",
                T::NAME
            ));
        }

        Ok(())
    }
}
