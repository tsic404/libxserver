use core::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireErrorKind {
    /// The frame shape, length, alignment, or count is wrong.
    BadLength,
    /// A defined request carried a value the X11 semantics reject.
    BadValue,
    /// A well-framed request or reply did not match the selected definition.
    BadRequest,
    /// A typed value cannot be represented in its wire width.
    ValueTooLarge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WireError {
    pub kind: WireErrorKind,
    /// Static context naming the definition that failed.
    pub detail: &'static str,
    /// X11 error bad-value payload when the caller maps it to an error.
    pub bad_value: u32,
}

impl WireError {
    pub fn bad_length(detail: &'static str, bad_value: u32) -> Self {
        Self {
            kind: WireErrorKind::BadLength,
            detail,
            bad_value,
        }
    }

    pub fn bad_value(detail: &'static str, bad_value: u32) -> Self {
        Self {
            kind: WireErrorKind::BadValue,
            detail,
            bad_value,
        }
    }

    pub fn bad_request(detail: &'static str) -> Self {
        Self {
            kind: WireErrorKind::BadRequest,
            detail,
            bad_value: 0,
        }
    }

    pub fn value_too_large(detail: &'static str) -> Self {
        Self {
            kind: WireErrorKind::ValueTooLarge,
            detail,
            bad_value: 0,
        }
    }
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?}: {} (bad value {})",
            self.kind, self.detail, self.bad_value
        )
    }
}

impl std::error::Error for WireError {}

pub type WireResult<T> = Result<T, WireError>;
