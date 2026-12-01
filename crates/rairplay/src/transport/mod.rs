//! Transport types used by the receiver service.

use std::{
    io,
    net::{IpAddr, SocketAddr, SocketAddrV4, SocketAddrV6},
};

use axum::serve::{IncomingStream, Listener};
use tokio::{
    io::Result,
    net::{TcpSocket, TcpStream},
};
use tokio_dual_stack::{DualStackTcpListener, Tcp as _};
use tokio_util::{
    codec::{Decoder, Framed},
    io::{SinkWriter, StreamReader},
};

use crate::pairing::{SharedSessionKey, codec::UpgradeableCodec};

mod codec;

pub(crate) fn session_key(
    req: &IncomingStream<'_, DualStackListenerWithRtspRemap>,
) -> SharedSessionKey {
    req.io().get_ref().get_ref().codec().session_key()
}

/// Addresses reported by the dual-stack listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenerAddr {
    /// Bound addresses of both listening sockets.
    Local {
        ipv4: SocketAddrV4,
        ipv6: SocketAddrV6,
    },
    /// Socket addresses for an accepted connection.
    Peer {
        /// Bind IP for the connection's event and media sockets.
        bind_addr: IpAddr,
        /// Local address of the accepted socket.
        local_addr: SocketAddr,
        /// Remote address of the accepted socket.
        remote_addr: SocketAddr,
    },
}

/// Dual-stack listener used by the receiver service.
///
/// This accepts IPv4 and IPv6 TCP connections on the same port and wraps them
/// in the codec stack expected by the RTSP service.
pub struct DualStackListenerWithRtspRemap {
    listener: DualStackTcpListener,
    bind_addr4: SocketAddrV4,
    bind_addr6: SocketAddrV6,
}

impl DualStackListenerWithRtspRemap {
    /// Binds IPv4 and IPv6 listeners that share the same port.
    ///
    /// The IPv6 socket is opened with `IPV6_V6ONLY` enabled so it does not
    /// consume the IPv4 address space on platforms where dual-stack sockets do
    /// that by default.
    pub fn bind(addr4: SocketAddrV4, addr6: SocketAddrV6) -> io::Result<Self> {
        // Create IPv6 socket with IPV6_V6ONLY=true so it doesn't claim the
        // IPv4 address space. Linux/Android default IPV6_V6ONLY=0 causes the
        // subsequent IPv4 bind to fail with EADDRINUSE when both sockets bind
        // to the same port.
        let ip6_raw = socket2::Socket::new(
            socket2::Domain::IPV6,
            socket2::Type::STREAM,
            Some(socket2::Protocol::TCP),
        )?;
        ip6_raw.set_only_v6(true)?;
        ip6_raw.set_reuse_address(true)?;
        ip6_raw.set_nonblocking(true)?;
        ip6_raw.bind(&SocketAddr::V6(addr6).into())?;
        let ip6 = TcpSocket::from_std_stream(std::net::TcpStream::from(ip6_raw));

        let ip4 = TcpSocket::new_v4()?;
        ip4.set_reuseaddr(true)?;
        ip4.bind(SocketAddr::V4(addr4))?;

        Ok(Self {
            listener: DualStackTcpListener::from_sockets((ip6, 1024), (ip4, 1024))?,
            bind_addr4: addr4,
            bind_addr6: addr6,
        })
    }
}

impl Listener for DualStackListenerWithRtspRemap {
    // TODO : TAIT upon it
    // type Io = impl AsyncRead + AsyncWrite;
    type Io = SinkWriter<
        StreamReader<
            Framed<TcpStream, UpgradeableCodec<codec::Rtsp2Http, codec::Rtsp2Http>>,
            <UpgradeableCodec<codec::Rtsp2Http, codec::Rtsp2Http> as Decoder>::Item,
        >,
    >;
    type Addr = ListenerAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, remote_addr) = match self.listener.accept().await {
                Ok(res) => res,
                Err(err) => {
                    tracing::error!(%err, "couldn't accept connection");
                    continue;
                }
            };
            let local_addr = match stream.local_addr() {
                Ok(res) => res,
                Err(err) => {
                    tracing::error!(%err, "couldn't get local addr of connection");
                    continue;
                }
            };

            let bind_addr = match remote_addr {
                SocketAddr::V4(_) => IpAddr::V4(*self.bind_addr4.ip()),
                SocketAddr::V6(_) => IpAddr::V6(*self.bind_addr6.ip()),
            };
            let addr = ListenerAddr::Peer {
                bind_addr,
                local_addr,
                remote_addr,
            };
            let codec = UpgradeableCodec::new(
                codec::Rtsp2Http,
                codec::Rtsp2Http,
                SharedSessionKey::default(),
            );
            let io = SinkWriter::new(StreamReader::new(Framed::new(stream, codec)));

            return (io, addr);
        }
    }

    fn local_addr(&self) -> Result<Self::Addr> {
        let (ipv6, ipv4) = self.listener.local_addr()?;
        Ok(ListenerAddr::Local { ipv4, ipv6 })
    }
}
