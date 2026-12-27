use std::{
    future::ready,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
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
            Output::File { .. } => self.is_encoder_supported(config.encoder),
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
