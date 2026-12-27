mod encoder;
mod engine;

#[cfg(target_os = "macos")]
mod hal;
#[cfg(not(target_os = "macos"))]
mod session;

use std::{
    future::ready,
    sync::{Arc, mpsc},
    time::Duration,
};

use block2::RcBlock;
use objc2::{class, msg_send, runtime::Bool};
use objc2_foundation::{NSInteger, NSString};

use crate::{
    error::{ErrorKind, RecorderError},
    options::{Encoder, InputDevice, PermissionState, RecordConfig},
    session::{Answer, Input, Platform, off_thread},
    take::{OpenEncoder, Take},
};

const PROMPT_WINDOW: Duration = Duration::from_secs(120);

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: &'static NSString;
}

pub(super) struct Apple;

fn authorization() -> PermissionState {
    // SAFETY: a class method of AVCaptureDevice taking the framework's own media type constant.
    let status: NSInteger = unsafe {
        msg_send![class!(AVCaptureDevice), authorizationStatusForMediaType: AVMediaTypeAudio]
    };
    match status {
        3 => PermissionState::Granted,
        1 | 2 => PermissionState::Denied,
        _ => PermissionState::Undetermined,
    }
}

fn ask() -> Answer<'static, PermissionState> {
    let (answered, listening) = mpsc::channel();
    let block = RcBlock::new(move |granted: Bool| {
        let _ = answered.send(granted.as_bool());
    });
    // SAFETY: the block matches the completion handler, which the class copies and calls once.
    unsafe {
        let _: () = msg_send![
            class!(AVCaptureDevice),
            requestAccessForMediaType: AVMediaTypeAudio,
            completionHandler: &*block
        ];
    }
    off_thread(move || match listening.recv_timeout(PROMPT_WINDOW) {
        Ok(true) => Ok(PermissionState::Granted),
        Ok(false) => Ok(PermissionState::Denied),
        Err(_) => Err(RecorderError::new(ErrorKind::Cancelled)),
    })
}

impl Platform for Apple {
    fn check_permissions(&self) -> Answer<'_, PermissionState> {
        Box::pin(ready(Ok(authorization())))
    }

    fn request_permissions(&self) -> Answer<'_, PermissionState> {
        match authorization() {
            PermissionState::Undetermined => ask(),
            answered => Box::pin(ready(Ok(answered))),
        }
    }

    fn list_input_devices(&self) -> Answer<'_, Vec<InputDevice>> {
        #[cfg(target_os = "macos")]
        let devices = hal::list();
        #[cfg(not(target_os = "macos"))]
        let devices = session::list();
        Box::pin(ready(devices))
    }

    fn is_encoder_supported(&self, encoder: Encoder) -> Answer<'_, bool> {
        Box::pin(ready(Ok(encoder::supported(encoder))))
    }

    fn encoder(&self, config: &RecordConfig) -> Result<OpenEncoder, RecorderError> {
        encoder::encoder(config)
    }

    fn input(
        &self,
        config: &RecordConfig,
        take: Arc<Take>,
    ) -> Result<Box<dyn Input>, RecorderError> {
        engine::open(config, take)
    }
}
