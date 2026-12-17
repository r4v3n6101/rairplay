use std::{error::Error, io, sync::Arc};

use derivative::Derivative;
use futures::TryFutureExt;
use tokio_dual_stack::Tcp as _;

use crate::{
    crypto::{AesIv128, AesKey128, ChaCha20Poly1305Key},
    pairing::SessionKey,
    playback::{
        ChannelHandle, EndReason, Stream,
        audio::{AudioDevice, AudioParams},
        video::{VideoDevice, VideoParams},
    },
    transport::BindAddrs,
};

mod processing;
mod sync;

#[derive(Derivative)]
#[derivative(Debug)]
pub struct EventChannel {
    pub port: u16,
    #[derivative(Debug = "ignore")]
    waker_flag: Arc<sync::WakerFlag>,
}

#[derive(Debug)]
pub struct AudioRealtimeChannel {
    pub data_port: u16,
    pub control_port: u16,
}

#[derive(Debug)]
pub struct AudioBufferedChannel {
    pub port: u16,
    pub audio_buf_size: u32,
}

#[derive(Debug)]
pub struct VideoChannel {
    pub port: u16,
}

#[derive(Default)]
pub struct SharedData {
    pub waker_flag: sync::WakerFlag,
}

#[derive(Derivative)]
#[derivative(Debug)]
pub struct ChannelSetup<'a, D> {
    pub session_id: &'a str,
    pub bind_addrs: BindAddrs,
    #[derivative(Debug = "ignore")]
    pub shared_data: Arc<SharedData>,
    #[derivative(Debug = "ignore")]
    pub device: &'a D,
}

#[derive(Debug)]
pub struct EncryptionMaterial {
    pub stream_connection_id: Option<u64>,
    pub chacha_key: Option<ChaCha20Poly1305Key>,
    pub session_key: Option<SessionKey>,
    pub aeskey: Option<AesKey128>,
    pub aesiv: Option<AesIv128>,
}

impl EventChannel {
    #[tracing::instrument(ret, err)]
    pub fn create(bind_addrs: BindAddrs) -> io::Result<Self> {
        let listener = bind_addrs.tcp()?;
        let port = listener.local_addr()?.0.port();
        tracing::info!(%port, "created new listener");

        let waker_flag = Arc::new(sync::WakerFlag::default());
        let wf = Arc::clone(&waker_flag);
        tokio::spawn(async move {
            tokio::select! {
                () = &*wf => {}
                () = processing::event_processor(listener) => {}
            };
            tracing::info!("event listener done");
        });

        Ok(EventChannel { port, waker_flag })
    }
}

impl AudioBufferedChannel {
    #[tracing::instrument(ret, err, skip(keys))]
    pub async fn create(
        channel: ChannelSetup<'_, impl AudioDevice>,
        params: AudioParams,
        audio_buf_size: u32,
        keys: EncryptionMaterial,
    ) -> Result<Self, Box<dyn Error>> {
        let encryption = processing::Encryption::try_from(keys)?;

        let listener = channel.bind_addrs.tcp()?;
        let port = listener.local_addr()?.0.port();
        tracing::info!(%port, "created new listener");

        let handle = Arc::downgrade(&channel.shared_data);
        let mut stream = channel
            .device
            .create(channel.session_id, params, handle)
            .await?;
        tracing::trace!("new stream opened");

        tokio::spawn(async move {
            let task = async {
                let (tcp_stream, _) = listener.accept().await.map_err(EndReason::Transport)?;
                processing::audio_buffered_processor(
                    tcp_stream,
                    &mut stream,
                    audio_buf_size,
                    encryption,
                )
                .await
            };

            let res = tokio::select! {
                biased;
                () = &channel.shared_data.waker_flag => Ok(()),
                res = task => res,
            };
            stream.on_end(channel.shared_data.end_reason(res));
        });

        Ok(Self {
            port,
            audio_buf_size,
        })
    }
}

impl AudioRealtimeChannel {
    #[tracing::instrument(ret, err, skip(keys))]
    pub async fn create(
        channel: ChannelSetup<'_, impl AudioDevice>,
        params: AudioParams,
        audio_buf_size: u32,
        keys: EncryptionMaterial,
    ) -> Result<Self, Box<dyn Error>> {
        let encryption = processing::Encryption::try_from(keys)?;

        let data = channel.bind_addrs.udp()?;
        let control = channel.bind_addrs.udp()?;
        let data_port = data[0].local_addr()?.port();
        let control_port = control[0].local_addr()?.port();
        tracing::info!(%data_port, %control_port, "created new sockets");

        let handle = Arc::downgrade(&channel.shared_data);
        let mut stream = channel
            .device
            .create(channel.session_id, params, handle)
            .await?;
        tracing::trace!("new stream opened");

        tokio::spawn(async move {
            let task = async {
                let data = processing::audio_realtime_processor(
                    data,
                    &mut stream,
                    audio_buf_size,
                    encryption,
                );
                let control = processing::control_processor(control).map_err(EndReason::Transport);

                tokio::try_join!(data, control)?;

                Ok(())
            };

            let res = tokio::select! {
                biased;
                () = &channel.shared_data.waker_flag => Ok(()),
                res = task => res,
            };
            stream.on_end(channel.shared_data.end_reason(res));
        });

        Ok(Self {
            data_port,
            control_port,
        })
    }
}

impl VideoChannel {
    #[tracing::instrument(ret, err, skip(keys))]
    pub async fn create(
        channel: ChannelSetup<'_, impl VideoDevice>,
        params: VideoParams,
        video_buf_size: u32,
        keys: EncryptionMaterial,
    ) -> Result<Self, Box<dyn Error>> {
        let encryption = processing::Encryption::try_from(keys)?;

        let listener = channel.bind_addrs.tcp()?;
        let port = listener.local_addr()?.0.port();
        tracing::info!(%port, "created new listener");

        let handle = Arc::downgrade(&channel.shared_data);
        let mut stream = channel
            .device
            .create(channel.session_id, params, handle)
            .await?;
        tracing::trace!("new stream opened");

        tokio::spawn(async move {
            let task = async {
                let (tcp_stream, _) = listener.accept().await.map_err(EndReason::Transport)?;
                processing::video_processor(tcp_stream, &mut stream, video_buf_size, encryption)
                    .await
            };

            let res = tokio::select! {
                biased;
                () = &channel.shared_data.waker_flag => Ok(()),
                res = task => res,
            };
            stream.on_end(channel.shared_data.end_reason(res));
        });

        Ok(Self { port })
    }
}

impl Drop for EventChannel {
    fn drop(&mut self) {
        self.waker_flag.finish();
    }
}

impl ChannelHandle for SharedData {
    fn close(&self) {
        self.waker_flag.close();
    }
}

impl SharedData {
    pub fn finish(&self) {
        self.waker_flag.finish();
    }

    pub fn end_reason<E>(&self, res: Result<(), EndReason<E>>) -> EndReason<E> {
        match res {
            // Finished
            Ok(()) => {}
            // Channel closed, i.e. finished
            Err(EndReason::Transport(err))
                if matches!(
                    err.kind(),
                    io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::ConnectionReset
                ) => {}
            // Something happened
            Err(reason) => return reason,
        }

        if self.waker_flag.finish() {
            EndReason::Finished
        } else {
            EndReason::Closed
        }
    }
}
