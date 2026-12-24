//! SABR ("server adaptive bit rate") is how YouTube's own players stream. One
//! address serves every format of a video: the client says where the player
//! is, which formats it wants and what it already holds, and the server sends
//! the audio and video that come next, framed in UMP.
//!
//! This crate hides that behind files. A [`Stream`] answers byte ranges of a
//! format as if it were an ordinary file on a server, so a DASH player needs to
//! know nothing about SABR. It does no extraction and makes no tokens: a
//! [`Source`] arrives with both.
//!
//! See docs/sabr.md in the Tawny repository.

mod host;
pub mod index;
mod proto;
mod session;
mod source;
mod stream;
pub mod ump;

pub use source::{AudioTrack, ByteRange, Client, Format, Source};
pub use stream::Stream;

/// Why a range could not be served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Live streams are not supported.
    Live,
    /// No such format, or a range outside its file.
    OutOfRange,
    /// The address or its configuration has run out: extract again.
    Expired,
    /// YouTube will send nothing more without a (valid) PO token.
    TokenRequired,
    /// YouTube answered with an HTTP error.
    Refused(u16),
    /// YouTube answered with an error of the protocol's own.
    Rejected(String),
    /// Several answers in a row brought nothing that was asked for.
    Stalled,
    /// YouTube could not be reached.
    Unreachable,
    /// An answer this client does not understand.
    Unreadable,
}

impl Error {
    /// Whether asking this stream again is pointless.
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::Live | Self::Expired | Self::TokenRequired | Self::Unreadable
        )
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Live => formatter.write_str("live streams are not supported"),
            Self::OutOfRange => formatter.write_str("no such range"),
            Self::Expired => formatter.write_str("the stream has expired"),
            Self::TokenRequired => formatter.write_str("YouTube wants a PO token"),
            Self::Refused(status) => write!(formatter, "YouTube answered {status}"),
            Self::Rejected(kind) => write!(formatter, "YouTube answered {kind}"),
            Self::Stalled => formatter.write_str("YouTube stopped sending media"),
            Self::Unreachable => formatter.write_str("YouTube could not be reached"),
            Self::Unreadable => formatter.write_str("YouTube's answer was not understood"),
        }
    }
}

impl std::error::Error for Error {}
