#[cfg(feature = "gstreamer")]
mod gstreamer_file;
#[cfg(not(feature = "gstreamer"))]
#[path = "linux/without_gstreamer.rs"]
mod gstreamer_file;

use std::{future::ready, sync::Arc};

use super::cpal_input;
use crate::{
    error::RecorderError,
    options::{Encoder, InputDevice, PermissionState, RecordConfig},
    session::{Answer, Input, Platform},
    take::{OpenEncoder, Take},
};

pub(super) struct Linux;

impl Platform for Linux {
    fn check_permissions(&self) -> Answer<'_, PermissionState> {
        Box::pin(ready(Ok(PermissionState::Granted)))
    }

    fn request_permissions(&self) -> Answer<'_, PermissionState> {
        Box::pin(ready(Ok(PermissionState::Granted)))
    }

    fn list_input_devices(&self) -> Answer<'_, Vec<InputDevice>> {
        Box::pin(ready(cpal_input::list()))
    }

    fn is_encoder_supported(&self, encoder: Encoder) -> Answer<'_, bool> {
        Box::pin(ready(Ok(gstreamer_file::supported(encoder))))
    }

    fn encoder(&self, config: &RecordConfig) -> Result<OpenEncoder, RecorderError> {
        gstreamer_file::encoder(config)
    }

    fn missing(&self, encoder: Encoder) -> Option<RecorderError> {
        gstreamer_file::missing(encoder)
    }

    fn input(
        &self,
        config: &RecordConfig,
        take: Arc<Take>,
    ) -> Result<Box<dyn Input>, RecorderError> {
        cpal_input::open(config.device_id.as_deref(), take)
    }
}

#[cfg(all(test, not(feature = "gstreamer")))]
mod tests {
    use super::*;
    use crate::{backend::Backend, options::Output, session::Session};

    fn config(encoder: Encoder, output: Output) -> RecordConfig {
        RecordConfig {
            encoder,
            output,
            ..RecordConfig::default()
        }
    }

    fn file() -> Output {
        Output::File {
            path: "take".to_owned(),
        }
    }

    #[tokio::test]
    async fn a_compressed_file_names_the_feature_it_needs() {
        let session = Session::new(Linux);
        for encoder in [Encoder::AacLc, Encoder::Opus, Encoder::Vorbis] {
            let error = session
                .supports(&config(encoder, file()))
                .await
                .unwrap_err();
            assert_eq!(error.code(), "ERR_MICROPHONE_FORMAT_NOT_SUPPORTED");
            assert!(error.to_string().contains("`gstreamer` feature"), "{error}");
            assert!(!session.is_encoder_supported(encoder).await.unwrap());
        }
    }

    #[tokio::test]
    async fn wav_files_and_streams_need_no_feature() {
        let session = Session::new(Linux);
        for wanted in [
            config(Encoder::Wav, file()),
            config(Encoder::Pcm16bits, file()),
            config(Encoder::AacLc, Output::Stream),
        ] {
            assert!(session.supports(&wanted).await.unwrap(), "{wanted:?}");
        }
    }
}
