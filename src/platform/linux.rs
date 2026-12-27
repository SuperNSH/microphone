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

    fn input(
        &self,
        config: &RecordConfig,
        take: Arc<Take>,
    ) -> Result<Box<dyn Input>, RecorderError> {
        cpal_input::open(config.device_id.as_deref(), take)
    }
}
