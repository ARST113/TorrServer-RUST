//! Protocol encryption (MSE/PE) between the transport and the BitTorrent
//! handshake. It runs here rather than inside a [`crate::Transport`] because
//! both directions need the torrent: an outbound exchange is keyed with its
//! info hash, and an inbound one names one of ours. Transports still see every
//! connection first: outbound through [`crate::Transport::connect`], inbound
//! through [`crate::Transport::wrap_inbound`].
//!
//! Without the `mse` feature [`Encryption::Prefer`] behaves as
//! [`Encryption::Off`], and [`Encryption::Require`] refuses every connection
//! rather than fall back to plaintext.

use std::{io, net::SocketAddr};

use librqbit_core::Id20;

use crate::{BoxConn, Dialer};

/// How peer connections use MSE/PE.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encryption {
    /// Plaintext only; inbound MSE is not recognised.
    #[default]
    Off,
    /// Outbound: MSE first, then a plaintext redial if the peer does not
    /// answer it. Inbound: MSE or plaintext.
    Prefer,
    /// MSE only, both ways.
    Require,
}

impl Encryption {
    /// Whether this build can encrypt (the `mse` feature).
    pub const SUPPORTED: bool = cfg!(feature = "mse");
}

/// How long an outbound MSE exchange may take, on top of the transport's
/// connect. It is two round trips; a plaintext-only peer mostly hangs up at
/// once, and one that stays silent holds its dial slot only this long before
/// the plaintext redial.
#[cfg(feature = "mse")]
const INITIATE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);
/// How long an inbound one may take.
#[cfg(feature = "mse")]
const RESPOND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

impl Dialer {
    /// Connect to `addr` for the torrent `info_hash`, encrypted as
    /// [`Dialer::with_encryption`] says. The flag is true when the connection
    /// is encrypted.
    pub async fn connect_peer(
        &self,
        addr: SocketAddr,
        info_hash: Id20,
    ) -> io::Result<(BoxConn, bool)> {
        self.connect_peer_with(addr, info_hash, crate::Patience::Full)
            .await
    }

    /// [`Dialer::connect_peer`], waiting for the first connection as `patience`
    /// says. A plaintext redial after a refused MSE exchange waits in full: the
    /// address has just answered.
    pub async fn connect_peer_with(
        &self,
        addr: SocketAddr,
        info_hash: Id20,
        patience: crate::Patience,
    ) -> io::Result<(BoxConn, bool)> {
        #[cfg(feature = "mse")]
        if self.encryption != Encryption::Off {
            let io = self.connect_with(addr, patience).await?;
            let exchange =
                tokio::time::timeout(INITIATE_TIMEOUT, crate::mse::initiate(io, &info_hash));
            let error = match exchange.await {
                Ok(Ok(stream)) => return Ok((Box::new(stream), true)),
                Ok(Err(error)) => error,
                Err(_) => io::Error::new(io::ErrorKind::TimedOut, "MSE exchange timed out"),
            };
            if self.encryption == Encryption::Require {
                return Err(error);
            }
            tracing::trace!(%addr, %error, "MSE refused; redialling in plaintext");
        }
        let _ = info_hash;
        if self.encryption == Encryption::Require && !Encryption::SUPPORTED {
            return Err(unsupported());
        }
        #[cfg(feature = "mse")]
        let patience = if self.encryption == Encryption::Off {
            patience
        } else {
            crate::Patience::Full
        };
        Ok((self.connect_with(addr, patience).await?, false))
    }
}

/// The plaintext handshake's first bytes: its length, then the protocol name.
#[cfg(feature = "mse")]
const PLAIN_HEADER: &[u8; 20] = b"\x13BitTorrent protocol";

/// Take an inbound connection as `policy` allows: recognise MSE by its first
/// bytes and run the responder's side for whichever of the torrents `served`
/// lists the exchange names. Returns the connection to handshake on and, when
/// it was encrypted, the info hash its exchange named.
pub async fn accept_encrypted(
    io: BoxConn,
    policy: Encryption,
    served: impl FnOnce() -> Vec<Id20>,
) -> io::Result<(BoxConn, Option<Id20>)> {
    #[cfg(feature = "mse")]
    if policy != Encryption::Off {
        use tokio::io::AsyncReadExt;
        let exchange = async move {
            let mut io = io;
            let mut first = vec![0; PLAIN_HEADER.len()];
            io.read_exact(&mut first).await?;
            if first == PLAIN_HEADER {
                if policy == Encryption::Require {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "plaintext peer refused: encryption is required",
                    ));
                }
                return Ok((
                    Box::new(crate::mse::MseStream::replay(io, first)) as BoxConn,
                    None,
                ));
            }
            let allow_plaintext = policy == Encryption::Prefer;
            let skey = |named: &[u8; 20]| {
                served()
                    .into_iter()
                    .find(|info_hash| crate::mse::req2(info_hash) == *named)
            };
            let (stream, named) = crate::mse::respond(io, first, skey, allow_plaintext).await?;
            Ok((Box::new(stream) as BoxConn, Some(named)))
        };
        return tokio::time::timeout(RESPOND_TIMEOUT, exchange)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "MSE exchange timed out"))?;
    }
    let _ = served;
    if policy == Encryption::Require && !Encryption::SUPPORTED {
        return Err(unsupported());
    }
    Ok((io, None))
}

/// Encryption is required but this build cannot encrypt.
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "encryption is required but this build has no MSE (the mse feature)",
    )
}
