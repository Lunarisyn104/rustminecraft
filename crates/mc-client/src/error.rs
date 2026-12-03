use std::fmt;

#[derive(Debug)]
pub enum ClientError {
    Io(std::io::Error),
    Protocol(mc_protocol::Error),
    /// A received packet could not be decoded.
    BadPacket {
        packet: &'static str,
        error: mc_protocol::Error,
    },
    UnsupportedPacket(mc_protocol::UnsupportedPacket),
    /// Server sent a disconnect; plain-text reason.
    Kicked(String),
    /// Server asked us to transfer to another server.
    Transfer {
        host: String,
        port: u16,
    },
    /// Server speaks a protocol we do not support.
    UnsupportedVersion {
        protocol: i32,
        name: String,
    },
    /// Server is in online mode but the bot has no authenticated session.
    OnlineMode,
    /// Authentication (session-server join, key exchange) failed.
    Auth(mc_auth::Error),
    /// No data from the server for `read_timeout`.
    Timeout,
    /// Connection closed by the peer without a disconnect packet.
    Closed,
    /// Bad status response.
    Status(String),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::Io(e) => write!(f, "io: {e}"),
            ClientError::Protocol(e) => write!(f, "protocol: {e}"),
            ClientError::BadPacket { packet, error } => write!(f, "bad {packet} packet: {error}"),
            ClientError::UnsupportedPacket(e) => write!(f, "{e}"),
            ClientError::Kicked(r) => write!(f, "kicked: {r}"),
            ClientError::Transfer { host, port } => {
                write!(f, "transfer to {host}:{port} requested")
            }
            ClientError::UnsupportedVersion { protocol, name } => {
                write!(
                    f,
                    "server runs {name} (protocol {protocol}), which is not supported"
                )
            }
            ClientError::OnlineMode => f.write_str(
                "server is in online mode and needs an authenticated account (see `mcbot login`)",
            ),
            ClientError::Auth(e) => write!(f, "authentication: {e}"),
            ClientError::Timeout => f.write_str("timed out"),
            ClientError::Closed => f.write_str("connection closed"),
            ClientError::Status(s) => write!(f, "status: {s}"),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<std::io::Error> for ClientError {
    fn from(e: std::io::Error) -> Self {
        ClientError::Io(e)
    }
}
impl From<mc_auth::Error> for ClientError {
    fn from(e: mc_auth::Error) -> Self {
        ClientError::Auth(e)
    }
}
impl From<mc_protocol::Error> for ClientError {
    fn from(e: mc_protocol::Error) -> Self {
        ClientError::Protocol(e)
    }
}
impl From<mc_protocol::UnsupportedPacket> for ClientError {
    fn from(e: mc_protocol::UnsupportedPacket) -> Self {
        ClientError::UnsupportedPacket(e)
    }
}
