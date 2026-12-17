//! Transport types used by the receiver service.

use std::{
    io,
    net::{SocketAddr, SocketAddrV4, SocketAddrV6},
};

use axum::serve::{IncomingStream, Listener};
use socket2::{Domain, Socket, Type};
use tokio::{
    io::Result,
    net::{TcpSocket, TcpStream, UdpSocket},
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
        /// Local interfaces for event and media sockets, independent of the RTSP peer.
        bind_addrs: BindAddrs,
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
    bind_addrs: BindAddrs,
}

impl DualStackListenerWithRtspRemap {
    /// Binds IPv4 and IPv6 listeners that share the same port.
    pub fn bind(ipv4: SocketAddrV4, ipv6: SocketAddrV6) -> io::Result<Self> {
        let mut bind_addrs = BindAddrs { ipv4, ipv6 };
        let listener = bind_addrs.tcp()?;
        // Each SETUP gets a new port on the same pair of interfaces.
        bind_addrs.ipv4.set_port(0);
        bind_addrs.ipv6.set_port(0);
        Ok(Self {
            listener,
            bind_addrs,
        })
    }
}

/// Both configured local addresses, including the scope of a link-local IPv6 address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BindAddrs {
    pub ipv4: SocketAddrV4,
    pub ipv6: SocketAddrV6,
}

impl BindAddrs {
    pub(crate) fn tcp(self) -> io::Result<DualStackTcpListener> {
        let (v4, v6) = self.sockets(Type::STREAM)?;
        let v4 = TcpSocket::from_std_stream(v4.into());
        let v6 = TcpSocket::from_std_stream(v6.into());
        DualStackTcpListener::from_sockets((v6, 1024), (v4, 1024))
    }

    pub(crate) fn udp(self) -> io::Result<[UdpSocket; 2]> {
        let (v4, v6) = self.sockets(Type::DGRAM)?;
        Ok([
            UdpSocket::from_std(v4.into())?,
            UdpSocket::from_std(v6.into())?,
        ])
    }

    fn sockets(self, kind: Type) -> io::Result<(Socket, Socket)> {
        // SETUP reports one port. An ephemeral IPv6 port can already be in use on IPv4.
        let mut retries = if self.ipv6.port() == 0 && self.ipv4.port() == 0 {
            8
        } else {
            0
        };
        loop {
            let v4 = Socket::new(Domain::IPV4, kind, None)?;
            let v6 = Socket::new(Domain::IPV6, kind, None)?;
            v6.set_only_v6(true)?;
            for socket in [&v4, &v6] {
                socket.set_nonblocking(true)?;
                if kind == Type::STREAM {
                    socket.set_reuse_address(true)?;
                }
            }
            v6.bind(&self.ipv6.into())?;
            let mut ipv4 = self.ipv4;
            if ipv4.port() == 0 {
                let addr = v6
                    .local_addr()?
                    .as_socket_ipv6()
                    .ok_or(io::ErrorKind::AddrNotAvailable)?;
                ipv4.set_port(addr.port());
            }
            match v4.bind(&ipv4.into()) {
                Ok(()) => return Ok((v4, v6)),
                Err(err) if err.kind() == io::ErrorKind::AddrInUse && retries > 0 => retries -= 1,
                Err(err) => return Err(err),
            }
        }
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

            let addr = ListenerAddr::Peer {
                bind_addrs: self.bind_addrs,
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
