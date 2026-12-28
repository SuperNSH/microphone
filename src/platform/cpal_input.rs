use std::{
    str::FromStr,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use cpal::{
    Device, DeviceId, InputCallbackInfo, SampleFormat, Stream,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

use crate::{
    error::{ErrorKind, RecorderError},
    options::InputDevice,
    session::Input,
    take::Take,
    watch::{TICK, Watch},
};

const OPEN_WINDOW: Duration = Duration::from_secs(5);
const MOST_REOPENS: u32 = 5;

const ACCESS_DENIED: &str = "(os error -2147024891)";

pub(crate) fn map_error(error: cpal::Error) -> RecorderError {
    if error
        .message()
        .is_some_and(|message| message.contains(ACCESS_DENIED))
    {
        return RecorderError::new(ErrorKind::PermissionDenied);
    }
    match error.kind() {
        cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::HostUnavailable => {
            RecorderError::new(ErrorKind::NotAvailable)
        }
        cpal::ErrorKind::PermissionDenied => RecorderError::new(ErrorKind::PermissionDenied),
        cpal::ErrorKind::UnsupportedConfig => RecorderError::new(ErrorKind::FormatNotSupported),
        cpal::ErrorKind::InvalidInput => RecorderError::new(ErrorKind::InvalidArgument),
        _ => RecorderError::new(ErrorKind::Backend),
    }
}

pub(crate) fn list() -> Result<Vec<InputDevice>, RecorderError> {
    let host = cpal::default_host();
    let default = host.default_input_device().and_then(|d| d.id().ok());
    let mut found: Vec<(bool, InputDevice)> = host
        .input_devices()
        .map_err(map_error)?
        .filter_map(|device| {
            let id = device.id().ok()?;
            let label = device.description().ok().map(|d| d.name().to_owned());
            let other = Some(&id) != default.as_ref();
            Some((
                other,
                InputDevice {
                    id: id.to_string(),
                    label,
                },
            ))
        })
        .collect();
    found.sort_by_key(|(other, _)| *other);
    Ok(found.into_iter().map(|(_, device)| device).collect())
}

fn device(wanted: Option<&str>) -> Result<Device, RecorderError> {
    let host = cpal::default_host();
    let found = match wanted {
        Some(id) => DeviceId::from_str(id)
            .ok()
            .and_then(|id| host.device_by_id(&id))
            .filter(DeviceTrait::supports_input),
        None => host.default_input_device(),
    };
    found.ok_or_else(|| RecorderError::new(ErrorKind::NotAvailable))
}

fn paused(answer: Result<(), cpal::Error>) -> Result<(), RecorderError> {
    match answer {
        Err(error) if error.kind() != cpal::ErrorKind::UnsupportedOperation => {
            Err(map_error(error))
        }
        _ => Ok(()),
    }
}

struct Slot {
    stream: Option<Stream>,
    closed: bool,
    paused: bool,
}

struct Source {
    wanted: Option<String>,
    take: Arc<Take>,
    broken: AtomicBool,
    slot: Mutex<Slot>,
}

impl Source {
    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn open(self: &Arc<Self>) -> Result<Stream, RecorderError> {
        let device = device(self.wanted.as_deref())?;
        let native = device.default_input_config().map_err(map_error)?;
        match native.sample_format() {
            SampleFormat::F32 => self.build::<f32>(&device, &native, |value| value),
            SampleFormat::I16 => {
                self.build::<i16>(&device, &native, |value| f32::from(value) / 32768.0)
            }
            SampleFormat::U16 => self.build::<u16>(&device, &native, |value| {
                (f32::from(value) - 32768.0) / 32768.0
            }),
            SampleFormat::I32 => {
                self.build::<i32>(&device, &native, |value| value as f32 / 2_147_483_648.0)
            }
            _ => Err(RecorderError::new(ErrorKind::FormatNotSupported)),
        }
    }

    fn build<T>(
        self: &Arc<Self>,
        device: &Device,
        native: &cpal::SupportedStreamConfig,
        to_float: fn(T) -> f32,
    ) -> Result<Stream, RecorderError>
    where
        T: cpal::SizedSample + 'static,
    {
        let (rate, channels) = (native.sample_rate(), native.channels());
        let take = Arc::clone(&self.take);
        let source = Arc::downgrade(self);
        let stream = device
            .build_input_stream::<T, _, _>(
                native.config(),
                move |data: &[T], _info: &InputCallbackInfo| {
                    let samples: Vec<f32> = data.iter().map(|value| to_float(*value)).collect();
                    take.push(&samples, rate, channels);
                },
                move |error: cpal::Error| failed(&source, error),
                Some(OPEN_WINDOW),
            )
            .map_err(map_error)?;
        stream.play().map_err(map_error)?;
        Ok(stream)
    }

    fn reopen(self: &Arc<Self>) -> Result<(), RecorderError> {
        let mut slot = self.slot();
        if slot.closed {
            return Ok(());
        }
        slot.stream = None;
        self.broken.store(false, Ordering::Release);
        let stream = self.open()?;
        if slot.paused {
            let _ = stream.pause();
        }
        slot.stream = Some(stream);
        Ok(())
    }
}

fn failed(source: &Weak<Source>, error: cpal::Error) {
    let Some(source) = source.upgrade() else {
        return;
    };
    match error.kind() {
        cpal::ErrorKind::Xrun
        | cpal::ErrorKind::DeviceChanged
        | cpal::ErrorKind::RealtimeDenied => {}
        cpal::ErrorKind::StreamInvalidated | cpal::ErrorKind::DeviceNotAvailable => {
            source.broken.store(true, Ordering::Release);
        }
        _ => source.take.fail(map_error(error)),
    }
}

fn watch(source: &Weak<Source>) {
    let mut watch = Watch::new(MOST_REOPENS, Instant::now());
    loop {
        thread::sleep(TICK);
        let Some(source) = source.upgrade() else {
            return;
        };
        if source.slot().closed {
            return;
        }
        let broken = source.broken.swap(false, Ordering::AcqRel);
        watch.check(&source.take, broken, Instant::now(), || source.reopen());
    }
}

struct CpalInput(Arc<Source>);

impl Input for CpalInput {
    fn pause(&mut self) -> Result<(), RecorderError> {
        let mut slot = self.0.slot();
        if let Some(stream) = &slot.stream {
            paused(stream.pause())?;
        }
        slot.paused = true;
        Ok(())
    }

    fn resume(&mut self) -> Result<(), RecorderError> {
        let mut slot = self.0.slot();
        if let Some(stream) = &slot.stream {
            stream.play().map_err(map_error)?;
        }
        slot.paused = false;
        Ok(())
    }
}

impl Drop for CpalInput {
    fn drop(&mut self) {
        let stream = {
            let mut slot = self.0.slot();
            slot.closed = true;
            slot.stream.take()
        };
        drop(stream);
    }
}

pub(crate) fn open(wanted: Option<&str>, take: Arc<Take>) -> Result<Box<dyn Input>, RecorderError> {
    let source = Arc::new(Source {
        wanted: wanted.map(str::to_owned),
        take,
        broken: AtomicBool::new(false),
        slot: Mutex::new(Slot {
            stream: None,
            closed: false,
            paused: false,
        }),
    });
    let stream = source.open()?;
    source.slot().stream = Some(stream);
    let watched = Arc::downgrade(&source);
    thread::Builder::new()
        .name("nsh-microphone-watch".to_owned())
        .spawn(move || watch(&watched))
        .map_err(RecorderError::from_io)?;
    Ok(Box::new(CpalInput(source)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_input_that_cannot_pause_is_still_paused() {
        let cannot = cpal::Error::new(cpal::ErrorKind::UnsupportedOperation);
        assert!(paused(Err(cannot)).is_ok());
        assert!(paused(Ok(())).is_ok());
        let gone = cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable);
        assert_eq!(
            paused(Err(gone)).map_err(|error| error.kind()),
            Err(ErrorKind::NotAvailable)
        );
    }

    #[test]
    fn an_access_denial_from_windows_is_a_refused_permission() {
        let denied = cpal::Error::with_message(
            cpal::ErrorKind::BackendError,
            "Access is denied. (os error -2147024891)",
        );
        assert_eq!(map_error(denied).kind(), ErrorKind::PermissionDenied);
        assert_eq!(
            map_error(cpal::Error::new(cpal::ErrorKind::BackendError)).kind(),
            ErrorKind::Backend
        );
    }
}
