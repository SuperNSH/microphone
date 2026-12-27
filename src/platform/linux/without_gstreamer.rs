use crate::{
    error::{ErrorKind, RecorderError},
    options::{Encoder, RecordConfig},
    take::OpenEncoder,
};

const NEEDS_FEATURE: &str =
    "Compressed audio files on Linux need the `gstreamer` feature of nsh-microphone.";

pub(super) fn supported(_encoder: Encoder) -> bool {
    false
}

pub(super) fn missing(encoder: Encoder) -> Option<RecorderError> {
    matches!(
        encoder,
        Encoder::AacLc
            | Encoder::AacHe
            | Encoder::AmrNb
            | Encoder::AmrWb
            | Encoder::Flac
            | Encoder::Opus
            | Encoder::Vorbis
    )
    .then(|| RecorderError::with_message(ErrorKind::FormatNotSupported, NEEDS_FEATURE))
}

pub(super) fn encoder(config: &RecordConfig) -> Result<OpenEncoder, RecorderError> {
    Err(missing(config.encoder)
        .unwrap_or_else(|| RecorderError::new(ErrorKind::FormatNotSupported)))
}
