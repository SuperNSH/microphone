use objc2::{msg_send, rc::Retained, runtime::AnyObject};
use objc2_avf_audio::{
    AVAudioSession, AVAudioSessionCategoryOptions, AVAudioSessionCategoryPlayAndRecord,
    AVAudioSessionModeDefault, AVAudioSessionPortDescription,
};
use objc2_foundation::{NSArray, NSBundle, NSError, NSString};

use crate::{
    error::{ErrorKind, RecorderError},
    options::InputDevice,
};

fn refused(error: Retained<NSError>) -> RecorderError {
    RecorderError::new(ErrorKind::Backend).with_status(error.code() as i64)
}

fn configure() -> Result<Retained<AVAudioSession>, RecorderError> {
    // SAFETY: the shared session and the framework's own category and mode constants.
    unsafe {
        let session = AVAudioSession::sharedInstance();
        let (Some(category), Some(mode)) = (
            AVAudioSessionCategoryPlayAndRecord,
            AVAudioSessionModeDefault,
        ) else {
            return Err(RecorderError::new(ErrorKind::Backend));
        };
        let options = AVAudioSessionCategoryOptions::AllowBluetoothHFP
            | AVAudioSessionCategoryOptions::DefaultToSpeaker;
        session
            .setCategory_mode_options_error(category, mode, options)
            .map_err(refused)?;
        Ok(session)
    }
}

fn ports(session: &AVAudioSession) -> Vec<Retained<AVAudioSessionPortDescription>> {
    // SAFETY: a property read on the shared session.
    let Some(ports) = (unsafe { session.availableInputs() }) else {
        return Vec::new();
    };
    (0..ports.count())
        .map(|index| ports.objectAtIndex(index))
        .collect()
}

fn uid(port: &AVAudioSessionPortDescription) -> String {
    // SAFETY: a property read on a live port.
    unsafe { port.UID() }.to_string()
}

pub(super) fn list() -> Result<Vec<InputDevice>, RecorderError> {
    let session = configure()?;
    Ok(ports(&session)
        .iter()
        .map(|port| InputDevice {
            id: uid(port),
            // SAFETY: a property read on a live port.
            label: Some(unsafe { port.portName() }.to_string()),
        })
        .collect())
}

pub(super) fn activate(device: Option<&str>) -> Result<(), RecorderError> {
    let session = configure()?;
    // SAFETY: calls on the shared session with a port it listed itself.
    unsafe {
        session.setActive_error(true).map_err(refused)?;
        let port = match device {
            Some(wanted) => Some(
                ports(&session)
                    .into_iter()
                    .find(|port| uid(port) == wanted)
                    .ok_or_else(|| RecorderError::new(ErrorKind::NotAvailable))?,
            ),
            None => None,
        };
        session
            .setPreferredInput_error(port.as_deref())
            .map_err(refused)
    }
}

pub(super) fn deactivate() {
    // SAFETY: a call on the shared session.
    let _ = unsafe { AVAudioSession::sharedInstance().setActive_error(false) };
}

pub(super) fn records_in_background() -> bool {
    let modes =
        NSBundle::mainBundle().objectForInfoDictionaryKey(&NSString::from_str("UIBackgroundModes"));
    let Some(modes) = modes.and_then(|modes| modes.downcast::<NSArray>().ok()) else {
        return false;
    };
    let audio = NSString::from_str("audio");
    let audio: &AnyObject = &audio;
    // SAFETY: `containsObject:` takes any object and answers a BOOL.
    unsafe { msg_send![&*modes, containsObject: audio] }
}
