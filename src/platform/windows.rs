mod media_foundation;

use std::{future::ready, sync::Arc};

use ::windows::Devices::Enumeration::{DeviceAccessInformation, DeviceAccessStatus, DeviceClass};

use super::cpal_input;
use crate::{
    error::{ErrorKind, RecorderError},
    options::{Encoder, InputDevice, PermissionState, RecordConfig},
    session::{Answer, Input, Platform, off_thread},
    take::{OpenEncoder, Take},
};

pub(super) struct Windows;

fn permission() -> PermissionState {
    let status = DeviceAccessInformation::CreateFromDeviceClass(DeviceClass::AudioCapture)
        .and_then(|access| access.CurrentStatus());
    match status {
        Ok(DeviceAccessStatus::DeniedByUser | DeviceAccessStatus::DeniedBySystem) => {
            PermissionState::Denied
        }
        _ => PermissionState::Granted,
    }
}

impl Platform for Windows {
    fn check_permissions(&self) -> Answer<'_, PermissionState> {
        off_thread(|| Ok(permission()))
    }

    fn request_permissions(&self) -> Answer<'_, PermissionState> {
        off_thread(|| Ok(permission()))
    }

    fn list_input_devices(&self) -> Answer<'_, Vec<InputDevice>> {
        Box::pin(ready(cpal_input::list()))
    }

    fn is_encoder_supported(&self, encoder: Encoder) -> Answer<'_, bool> {
        off_thread(move || Ok(media_foundation::supported(encoder)))
    }

    fn encoder(&self, config: &RecordConfig) -> Result<OpenEncoder, RecorderError> {
        media_foundation::encoder(config)
    }

    fn input(
        &self,
        config: &RecordConfig,
        take: Arc<Take>,
    ) -> Result<Box<dyn Input>, RecorderError> {
        cpal_input::open(config.device_id.as_deref(), take).map_err(|error| {
            if permission() == PermissionState::Denied {
                RecorderError::new(ErrorKind::PermissionDenied)
            } else {
                error
            }
        })
    }
}
