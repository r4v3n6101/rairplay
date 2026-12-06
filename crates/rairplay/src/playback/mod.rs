//! Playback abstraction used by decrypted audio and video streams.

use std::{error::Error, future::Future, io, sync::Weak};

pub mod audio;
pub mod null;
pub mod video;

/// Factory for creating per-session playback streams.
pub trait Device: Send + Sync + 'static {
    /// Parameters passed when a stream is created.
    type Params;
    /// Concrete stream type produced by this device.
    type Stream: Stream;
    /// Error returned if stream creation fails.
    type Error: Error;

    /// Creates a playback stream for a new channel.
    ///
    /// `session_id` is an opaque string shared by all streams on the same control connection.
    /// Use `handle` to request that the underlying channel be closed.
    fn create(
        &self,
        session_id: &str,
        params: Self::Params,
        handle: Weak<dyn ChannelHandle>,
    ) -> impl Future<Output = Result<Self::Stream, Self::Error>> + Send;
}

/// Control handle for an active transport channel.
pub trait ChannelHandle: Send + Sync + 'static {
    /// Requests the channel to close with [`EndReason::Closed`].
    /// A channel that has already finished keeps its original end reason.
    fn close(&self);
}

/// Sink for decrypted stream data.
pub trait Stream: Send + 'static {
    /// Packet type delivered to this stream.
    type Content;
    /// Error returned if packet delivery fails.
    type Error: Error + Send + Sync + 'static;

    /// Delivers one packet.
    ///
    /// Calls run sequentially on the stream's network task and should return promptly.
    /// The backend may queue or drop the packet and return [`Ok(())`](Result::Ok).
    ///
    /// An error ends this stream.
    fn on_data(&mut self, content: Self::Content) -> Result<(), Self::Error>;

    /// Reports why the channel ended and consumes the stream.
    fn on_end(self, reason: EndReason<Self::Error>);
}

/// Why a playback stream ended.
#[derive(Debug)]
pub enum EndReason<E> {
    /// The application finishes a stream from inside, so it couldn't be [`ChannelHandle::close`].
    /// Rather it may be `TEARDOWN`, or the service cancelled setup for some reason, or channel just ends, etc.
    Finished,
    /// The application called [`ChannelHandle::close`].
    Closed,
    /// Accepting a media connection or processing the stream failed.
    Transport(io::Error),
    /// [`Stream::on_data`] returned an error.
    Backend(E),
}
