use std::fmt;

#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    NotAvailable,
    PermissionDenied,
    Cancelled,
    InProgress,
    InvalidState,
    InvalidArgument,
    FormatNotSupported,
    Backend,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", .detail.unwrap_or(.kind.message()))]
pub struct RecorderError {
    kind: ErrorKind,
    status: Option<i64>,
    detail: Option<&'static str>,
}

impl RecorderError {
    pub fn new(kind: ErrorKind) -> Self {
        Self {
            kind,
            status: None,
            detail: None,
        }
    }

    #[cfg(any(test, all(target_os = "linux", not(feature = "gstreamer"))))]
    pub(crate) fn with_message(kind: ErrorKind, message: &'static str) -> Self {
        Self {
            detail: Some(message),
            ..Self::new(kind)
        }
    }

    pub fn message(&self) -> &'static str {
        self.detail.unwrap_or(self.kind.message())
    }

    #[must_use]
    pub fn with_status(mut self, status: i64) -> Self {
        self.status = Some(status);
        self
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    pub fn status(&self) -> Option<i64> {
        self.status
    }

    pub fn code(&self) -> &'static str {
        self.kind.code()
    }

    pub(crate) fn from_io(error: std::io::Error) -> Self {
        let failure = Self::new(ErrorKind::Backend);
        match error.raw_os_error() {
            Some(status) => failure.with_status(i64::from(status)),
            None => failure,
        }
    }
}

impl ErrorKind {
    pub fn code(self) -> &'static str {
        match self {
            ErrorKind::NotAvailable => "ERR_MICROPHONE_NOT_AVAILABLE",
            ErrorKind::PermissionDenied => "ERR_MICROPHONE_PERMISSION_DENIED",
            ErrorKind::Cancelled => "ERR_MICROPHONE_CANCELLED",
            ErrorKind::InProgress => "ERR_MICROPHONE_IN_PROGRESS",
            ErrorKind::InvalidState => "ERR_MICROPHONE_INVALID_STATE",
            ErrorKind::InvalidArgument => "ERR_MICROPHONE_INVALID_ARGUMENT",
            ErrorKind::FormatNotSupported => "ERR_MICROPHONE_FORMAT_NOT_SUPPORTED",
            ErrorKind::Backend => "ERR_MICROPHONE_BACKEND",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            ErrorKind::NotAvailable => "Microphone recording is not available on this device.",
            ErrorKind::PermissionDenied => {
                "Recording was refused. Allow microphone access in the system settings."
            }
            ErrorKind::Cancelled => "The operation was cancelled.",
            ErrorKind::InProgress => "A recording is already running. Stop or cancel it first.",
            ErrorKind::InvalidState => "The recorder is in a state that does not allow this call.",
            ErrorKind::InvalidArgument => "An argument is empty or not allowed on this platform.",
            ErrorKind::FormatNotSupported => {
                "The encoder or format is not supported on this platform."
            }
            ErrorKind::Backend => "The platform's audio service failed.",
        }
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
