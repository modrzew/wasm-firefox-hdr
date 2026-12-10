//! One error type for the whole library. Every error carries a stable machine-readable code
//! (exposed to JavaScript as `error.code`) and a human-readable message.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The input is neither a JPEG nor an AVIF.
    UnknownFormat,
    /// A JPEG, but it carries no gain map (no ISO 21496-1 or `hdrgm` metadata with a second image).
    NotGainMap,
    /// The JPEG structure is damaged or truncated.
    InvalidJpeg,
    /// The gain-map metadata is present but cannot be used (bad values, unknown version).
    InvalidMetadata,
    /// A valid file that uses something this library does not handle (CMYK, HDR base rendition...).
    Unsupported,
    /// The AVIF structure is damaged or truncated.
    InvalidAvif,
    /// The AVIF is not an HDR still that can be re-wrapped (not PQ/HLG, a grid, not AV1...).
    NotHdrAvif,
    /// The image is too large to turn into a video Firefox will play as HDR.
    TooLarge,
    /// A bad option value.
    InvalidOption,
    /// The AV1 encoder failed.
    Encode,
}

impl ErrorKind {
    pub fn code(self) -> &'static str {
        match self {
            ErrorKind::UnknownFormat => "unknown-format",
            ErrorKind::NotGainMap => "not-gain-map",
            ErrorKind::InvalidJpeg => "invalid-jpeg",
            ErrorKind::InvalidMetadata => "invalid-metadata",
            ErrorKind::Unsupported => "unsupported",
            ErrorKind::InvalidAvif => "invalid-avif",
            ErrorKind::NotHdrAvif => "not-hdr-avif",
            ErrorKind::TooLarge => "too-large",
            ErrorKind::InvalidOption => "invalid-option",
            ErrorKind::Encode => "encode-failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Error {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Shorthand: `err!(NotGainMap, "no second image in {}", name)`.
macro_rules! err {
    ($kind:ident, $($arg:tt)*) => {
        $crate::error::Error::new($crate::error::ErrorKind::$kind, format!($($arg)*))
    };
}
pub(crate) use err;
