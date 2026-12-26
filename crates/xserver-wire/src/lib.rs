//! X11 server wire layer for libxserver.
//!
//! `generated` is emitted by `xcbproto-gen` from the locked xcb-proto 1.17.0
//! release. Everything else here is hand-written framing, envelope, and
//! semantic policy outside the codecs (C-2, C-3, C-5, C-6).

pub mod byteorder;
pub mod cursor;
pub mod dri3;
pub mod error;
pub mod frame;
pub mod glyph;
pub mod present;
pub mod render_gradient;
pub mod reply_stream;
pub mod semantics;
pub mod shm_fd;
pub mod sync;
pub mod writer;
pub mod xi2;

#[rustfmt::skip]
pub mod generated;

pub use byteorder::{ByteOrder, ADVERTISED_REQUEST_UNITS};
pub use cursor::{Cursor, ReplyHeader, RequestHeader};
pub use error::{WireError, WireErrorKind, WireResult};
pub use frame::{FrameDecoder, FramePoll, SetupPoll, BIG_REQUESTS_MAX_UNITS};
pub use reply_stream::ReplyStream;
pub use writer::Writer;
