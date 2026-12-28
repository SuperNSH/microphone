use std::{
    future::ready,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use tokio::sync::oneshot;

use crate::{
    backend::{Backend, BackendFuture, ChunkSink, EventSink},
    error::{ErrorKind, RecorderError},
    options::{
        Amplitude, Encoder, InputDevice, Output, PermissionState, RecordConfig, StoppedRecording,
    },
    take::{Encode, Format, OpenEncoder, Take},
    wav::WavFile,
};

const CALM: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(crate) struct Restarts {
    count: u32,
    last: Option<Instant>,
}

impl Restarts {
    pub(crate) fn allow(&mut self, most: u32, now: Instant) -> bool {
        if self
            .last
            .is_some_and(|last| now.duration_since(last) > CALM)
        {
            self.count = 0;
        }
        self.last = Some(now);
        self.count = self.count.saturating_add(1);
        self.count <= most
    }
}

pub(crate) trait Input: Send {
    fn pause(&mut self) -> Result<(), RecorderError>;
    fn resume(&mut self) -> Result<(), RecorderError>;
}

pub(crate) type Answer<'a, T> = BackendFuture<'a, Result<T, RecorderError>>;

pub(crate) trait Platform: Send + Sync + 'static {
    fn check_permissions(&self) -> Answer<'_, PermissionState>;
    fn request_permissions(&self) -> Answer<'_, PermissionState>;
    fn list_input_devices(&self) -> Answer<'_, Vec<InputDevice>>;
    fn is_encoder_supported(&self, encoder: Encoder) -> Answer<'_, bool>;
    fn encoder(&self, config: &RecordConfig) -> Result<OpenEncoder, RecorderError>;
    fn missing(&self, _encoder: Encoder) -> Option<RecorderError> {
        None
    }
    fn input(
        &self,
        config: &RecordConfig,
        take: Arc<Take>,
    ) -> Result<Box<dyn Input>, RecorderError>;
}

struct Active {
    take: Arc<Take>,
    input: Box<dyn Input>,
}

pub(crate) struct Session<P> {
    platform: P,
    active: Mutex<Option<Active>>,
}

fn refused(kind: ErrorKind) -> RecorderError {
    RecorderError::new(kind)
}

fn is_pcm(encoder: Encoder) -> bool {
    matches!(encoder, Encoder::Wav | Encoder::Pcm16bits)
}

fn wav(rate: u32, channels: u16) -> OpenEncoder {
    Box::new(move |path| {
        let file = WavFile::create(&path, rate, channels)?;
        Ok((Box::new(file) as Box<dyn Encode>, Format { rate, channels }))
    })
}

pub(crate) fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, RecorderError> + Send + 'static,
) -> Answer<'static, T> {
    let (answered, listening) = oneshot::channel();
    let spawned = thread::Builder::new()
        .name("nsh-microphone".to_owned())
        .spawn(move || {
            let _ = answered.send(work());
        });
    Box::pin(async move {
        spawned.map_err(RecorderError::from_io)?;
        listening
            .await
            .unwrap_or_else(|_| Err(refused(ErrorKind::Backend)))
    })
}

impl<P: Platform> Session<P> {
    pub(crate) fn new(platform: P) -> Self {
        Self {
            platform,
            active: Mutex::new(None),
        }
    }

    fn active(&self) -> MutexGuard<'_, Option<Active>> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn open_now(
        &self,
        config: &RecordConfig,
        sink: ChunkSink,
        events: EventSink,
    ) -> Result<(), RecorderError> {
        let mut slot = self.active();
        if slot.is_some() {
            return Err(refused(ErrorKind::InProgress));
        }
        let file = match &config.output {
            Output::Stream => None,
            Output::File { path } if path.trim().is_empty() => {
                return Err(refused(ErrorKind::InvalidArgument));
            }
            Output::File { path } if is_pcm(config.encoder) => {
                Some((path, wav(config.sample_rate, config.channels)))
            }
            Output::File { path } => Some((path, self.platform.encoder(config)?)),
        };
        let take = Take::new(config, sink, events);
        let input = self.platform.input(config, Arc::clone(&take))?;
        if let Some((path, encoder)) = file {
            take.open_file(path, encoder)?;
        }
        take.set_paused(false);
        *slot = Some(Active { take, input });
        Ok(())
    }

    fn set_paused(&self, paused: bool) -> Result<(), RecorderError> {
        let mut slot = self.active();
        let Some(active) = slot.as_mut() else {
            return Err(refused(ErrorKind::InvalidState));
        };
        if let Some(failure) = active.take.failure() {
            return Err(failure);
        }
        if paused {
            active.input.pause()?;
        } else {
            active.input.resume()?;
        }
        active.take.set_paused(paused);
        Ok(())
    }

    fn discard(&self) -> Result<(), RecorderError> {
        let Some(active) = self.active().take() else {
            return Err(refused(ErrorKind::InvalidState));
        };
        drop(active.input);
        active.take.discard();
        Ok(())
    }
}

impl<P: Platform> Backend for Session<P> {
    fn check_permissions(&self) -> Answer<'_, PermissionState> {
        self.platform.check_permissions()
    }

    fn request_permissions(&self) -> Answer<'_, PermissionState> {
        self.platform.request_permissions()
    }

    fn list_input_devices(&self) -> Answer<'_, Vec<InputDevice>> {
        self.platform.list_input_devices()
    }

    fn is_encoder_supported(&self, encoder: Encoder) -> Answer<'_, bool> {
        if is_pcm(encoder) {
            return Box::pin(ready(Ok(true)));
        }
        self.platform.is_encoder_supported(encoder)
    }

    fn supports<'a>(&'a self, config: &'a RecordConfig) -> Answer<'a, bool> {
        match config.output {
            Output::Stream => Box::pin(ready(Ok(true))),
            Output::File { .. } => match self.platform.missing(config.encoder) {
                Some(error) => Box::pin(ready(Err(error))),
                None => self.is_encoder_supported(config.encoder),
            },
        }
    }

    fn start(&self, config: &RecordConfig, sink: ChunkSink) -> Result<(), RecorderError> {
        self.open_now(config, sink, Arc::new(|_| {}))
    }

    fn open<'a>(
        &'a self,
        config: &'a RecordConfig,
        sink: ChunkSink,
        events: EventSink,
    ) -> Answer<'a, ()> {
        Box::pin(async move { self.open_now(config, sink, events) })
    }

    fn pause(&self) -> Result<(), RecorderError> {
        self.set_paused(true)
    }

    fn resume(&self) -> Result<(), RecorderError> {
        self.set_paused(false)
    }

    fn amplitude(&self) -> Answer<'_, Amplitude> {
        let answer = match self.active().as_ref() {
            Some(active) => active.take.amplitude(),
            None => Err(refused(ErrorKind::InvalidState)),
        };
        Box::pin(ready(answer))
    }

    fn stop(&self) -> Answer<'_, StoppedRecording> {
        let mut slot = self.active();
        let Some(active) = slot.take() else {
            return Box::pin(ready(Err(refused(ErrorKind::InvalidState))));
        };
        active.take.stopping();
        if let Some(failure) = active.take.lost_stream() {
            *slot = Some(active);
            return Box::pin(ready(Err(failure)));
        }
        drop(slot);
        drop(active.input);
        off_thread(move || active.take.finish())
    }

    fn cancel(&self) -> Answer<'_, ()> {
        Box::pin(ready(self.discard()))
    }

    fn dispose(&self) -> Answer<'_, ()> {
        let _ = self.discard();
        Box::pin(ready(Ok(())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recorder::Recorder;

    struct Lacking;

    impl Platform for Lacking {
        fn check_permissions(&self) -> Answer<'_, PermissionState> {
            Box::pin(ready(Ok(PermissionState::Granted)))
        }

        fn request_permissions(&self) -> Answer<'_, PermissionState> {
            self.check_permissions()
        }

        fn list_input_devices(&self) -> Answer<'_, Vec<InputDevice>> {
            Box::pin(ready(Ok(Vec::new())))
        }

        fn is_encoder_supported(&self, _encoder: Encoder) -> Answer<'_, bool> {
            Box::pin(ready(Ok(false)))
        }

        fn encoder(&self, _config: &RecordConfig) -> Result<OpenEncoder, RecorderError> {
            Err(refused(ErrorKind::FormatNotSupported))
        }

        fn missing(&self, _encoder: Encoder) -> Option<RecorderError> {
            Some(RecorderError::with_message(
                ErrorKind::FormatNotSupported,
                "Turn the codec on.",
            ))
        }

        fn input(
            &self,
            _config: &RecordConfig,
            _take: Arc<Take>,
        ) -> Result<Box<dyn Input>, RecorderError> {
            Err(refused(ErrorKind::NotAvailable))
        }
    }

    #[tokio::test]
    async fn a_missing_part_is_named_when_a_file_is_started() {
        let recorder = Recorder::with_backend(Session::new(Lacking));
        let config = RecordConfig {
            output: Output::File {
                path: std::env::temp_dir()
                    .join("nsh-microphone-lacking.m4a")
                    .to_string_lossy()
                    .into_owned(),
            },
            ..RecordConfig::default()
        };
        let error = recorder.start(&config, Arc::new(|_| {})).await.unwrap_err();
        assert_eq!(error.code(), "ERR_MICROPHONE_FORMAT_NOT_SUPPORTED");
        assert_eq!(error.to_string(), "Turn the codec on.");
    }

    #[test]
    fn restarts_are_counted_until_a_calm_stretch() {
        let start = Instant::now();
        let mut restarts = Restarts::default();
        assert!(restarts.allow(2, start));
        assert!(restarts.allow(2, start + Duration::from_secs(1)));
        assert!(!restarts.allow(2, start + Duration::from_secs(2)));
        assert!(restarts.allow(2, start + Duration::from_secs(13)));
    }
}
