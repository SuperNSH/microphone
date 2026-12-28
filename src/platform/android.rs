mod codec;

use std::{
    future::{Future, poll_fn, ready},
    panic::catch_unwind,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    task::Poll,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use jni::{
    Env, JValue, jni_sig, jni_str,
    objects::{JObject, JShortArray, JString},
    sys::{jint, jshort},
    vm::JavaVM,
};
use nsh::permissions::{self, Permission, PermissionError};

use crate::{
    error::{ErrorKind, RecorderError},
    options::{Encoder, InputDevice, PermissionState, RecordConfig},
    session::{Answer, Input, Platform, off_thread},
    take::{OpenEncoder, Take},
    watch::Watch,
};

const AUDIO_SOURCE_MIC: jint = 1;
const CHANNEL_IN_MONO: jint = 16;
const CHANNEL_IN_STEREO: jint = 12;
const ENCODING_PCM_16BIT: jint = 2;
const STATE_INITIALIZED: jint = 1;
const RECORDSTATE_RECORDING: jint = 3;
const READ_NON_BLOCKING: jint = 1;
const GET_DEVICES_INPUTS: jint = 1;
const FALLBACK_RATE: u32 = 48_000;
const MOST_REOPENS: u32 = 3;
const RECORD_AUDIO: &str = "android.permission.RECORD_AUDIO";
const SERVICE: &str = "dev.supernsh.nsh.MicrophoneService";
const STOP_SERVICE: &str = "dev.supernsh.nsh.microphone.STOP";

const START_WINDOW: Duration = Duration::from_secs(5);
const STOP_WINDOW: Duration = Duration::from_secs(3);
const PROMPT_WINDOW: Duration = Duration::from_secs(120);
const POLL: Duration = Duration::from_millis(20);

impl From<jni::errors::Error> for RecorderError {
    fn from(error: jni::errors::Error) -> Self {
        match error {
            jni::errors::Error::ThrowFailed(status) => {
                RecorderError::new(ErrorKind::Backend).with_status(i64::from(status))
            }
            _ => RecorderError::new(ErrorKind::Backend),
        }
    }
}

fn java<R>(
    work: impl FnOnce(&mut Env<'_>) -> Result<R, RecorderError>,
) -> Result<R, RecorderError> {
    let vm = catch_unwind(|| ndk_context::android_context().vm())
        .map_err(|_| RecorderError::new(ErrorKind::NotAvailable))?;
    // SAFETY: NSH stored the process's own VM in `ndk-context`.
    let vm = unsafe { JavaVM::from_raw(vm.cast()) };
    vm.attach_current_thread(work)
}

fn app_context<'local>(env: &mut Env<'local>) -> Result<JObject<'local>, RecorderError> {
    let context = ndk_context::android_context().context();
    if context.is_null() {
        return Err(RecorderError::new(ErrorKind::NotAvailable));
    }
    // SAFETY: a global reference NSH holds for the life of the process.
    Ok(unsafe { JObject::from_raw(env, context.cast()) })
}

fn sdk_int(env: &mut Env<'_>) -> Result<jint, RecorderError> {
    Ok(env
        .get_static_field(
            jni_str!("android/os/Build$VERSION"),
            jni_str!("SDK_INT"),
            jni_sig!("I"),
        )?
        .i()?)
}

fn prompt_error(error: PermissionError) -> RecorderError {
    RecorderError::new(match error {
        PermissionError::NoActivity(_) => ErrorKind::Cancelled,
        _ => ErrorKind::NotAvailable,
    })
}

async fn within<T>(future: impl Future<Output = T>, window: Duration) -> Option<T> {
    let mut expired = off_thread(move || {
        thread::sleep(window);
        Ok(())
    });
    let mut future = pin!(future);
    poll_fn(|cx| {
        if let Poll::Ready(answer) = future.as_mut().poll(cx) {
            return Poll::Ready(Some(answer));
        }
        expired.as_mut().poll(cx).map(|_| None)
    })
    .await
}

fn input_devices(env: &mut Env<'_>) -> Result<Vec<InputDevice>, RecorderError> {
    let mut found = Vec::new();
    for_each_input(env, |env, device, id| {
        let name = env
            .call_method(
                device,
                jni_str!("getProductName"),
                jni_sig!("()Ljava/lang/CharSequence;"),
                &[],
            )?
            .l()?;
        let label = if name.is_null() {
            None
        } else {
            let text = env
                .call_method(
                    &name,
                    jni_str!("toString"),
                    jni_sig!("()Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            let text = env.cast_local::<JString>(text)?;
            Some(text.try_to_string(env)?)
        };
        found.push(InputDevice {
            id: id.to_string(),
            label,
        });
        Ok(false)
    })?;
    Ok(found)
}

fn for_each_input<'local>(
    env: &mut Env<'local>,
    mut visit: impl FnMut(&mut Env<'local>, &JObject<'local>, jint) -> Result<bool, RecorderError>,
) -> Result<Option<JObject<'local>>, RecorderError> {
    let context = app_context(env)?;
    let service: JObject<'_> = JString::from_str(env, "audio")?.into();
    let manager = env
        .call_method(
            &context,
            jni_str!("getSystemService"),
            jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
            &[JValue::Object(&service)],
        )?
        .l()?;
    let devices = env
        .call_method(
            &manager,
            jni_str!("getDevices"),
            jni_sig!("(I)[Landroid/media/AudioDeviceInfo;"),
            &[JValue::Int(GET_DEVICES_INPUTS)],
        )?
        .l()?;
    let list = env
        .call_static_method(
            jni_str!("java/util/Arrays"),
            jni_str!("asList"),
            jni_sig!("([Ljava/lang/Object;)Ljava/util/List;"),
            &[JValue::Object(&devices)],
        )?
        .l()?;
    let count = env
        .call_method(&list, jni_str!("size"), jni_sig!("()I"), &[])?
        .i()?;
    for index in 0..count {
        let device = env
            .call_method(
                &list,
                jni_str!("get"),
                jni_sig!("(I)Ljava/lang/Object;"),
                &[JValue::Int(index)],
            )?
            .l()?;
        let id = env
            .call_method(&device, jni_str!("getId"), jni_sig!("()I"), &[])?
            .i()?;
        if visit(env, &device, id)? {
            return Ok(Some(device));
        }
    }
    Ok(None)
}

fn foreground_service(env: &mut Env<'_>, run: bool) -> Result<(), RecorderError> {
    let context = app_context(env)?;
    let intent = env.new_object(jni_str!("android/content/Intent"), jni_sig!("()V"), &[])?;
    let class: JObject<'_> = JString::from_str(env, SERVICE)?.into();
    env.call_method(
        &intent,
        jni_str!("setClassName"),
        jni_sig!("(Landroid/content/Context;Ljava/lang/String;)Landroid/content/Intent;"),
        &[JValue::Object(&context), JValue::Object(&class)],
    )?;
    let started = if run {
        env.call_method(
            &context,
            jni_str!("startForegroundService"),
            jni_sig!("(Landroid/content/Intent;)Landroid/content/ComponentName;"),
            &[JValue::Object(&intent)],
        )?
        .l()?
    } else {
        let action: JObject<'_> = JString::from_str(env, STOP_SERVICE)?.into();
        env.call_method(
            &intent,
            jni_str!("setAction"),
            jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::Object(&action)],
        )?;
        env.call_method(
            &context,
            jni_str!("startService"),
            jni_sig!("(Landroid/content/Intent;)Landroid/content/ComponentName;"),
            &[JValue::Object(&intent)],
        )?
        .l()?
    };
    if started.is_null() {
        return Err(RecorderError::new(ErrorKind::NotAvailable));
    }
    Ok(())
}

struct Microphone<'local> {
    recorder: JObject<'local>,
    rate: u32,
    buffer: JShortArray<'local>,
    length: usize,
}

fn release(env: &mut Env<'_>, recorder: &JObject<'_>) {
    env.exception_clear();
    if env
        .call_method(recorder, jni_str!("release"), jni_sig!("()V"), &[])
        .is_err()
    {
        env.exception_clear();
    }
}

fn min_buffer(env: &mut Env<'_>, rate: u32, channels: jint) -> Result<jint, RecorderError> {
    Ok(env
        .call_static_method(
            jni_str!("android/media/AudioRecord"),
            jni_str!("getMinBufferSize"),
            jni_sig!("(III)I"),
            &[
                JValue::Int(rate as jint),
                JValue::Int(channels),
                JValue::Int(ENCODING_PCM_16BIT),
            ],
        )?
        .i()?)
}

fn start_recording(env: &mut Env<'_>, recorder: &JObject<'_>) -> Result<(), RecorderError> {
    env.call_method(recorder, jni_str!("startRecording"), jni_sig!("()V"), &[])?;
    let state = env
        .call_method(
            recorder,
            jni_str!("getRecordingState"),
            jni_sig!("()I"),
            &[],
        )?
        .i()?;
    if state != RECORDSTATE_RECORDING {
        return Err(RecorderError::new(ErrorKind::NotAvailable));
    }
    Ok(())
}

fn configure(
    env: &mut Env<'_>,
    recorder: &JObject<'_>,
    device: Option<jint>,
) -> Result<u32, RecorderError> {
    let state = env
        .call_method(recorder, jni_str!("getState"), jni_sig!("()I"), &[])?
        .i()?;
    if state != STATE_INITIALIZED {
        return Err(RecorderError::new(ErrorKind::NotAvailable));
    }
    if let Some(wanted) = device {
        let found = for_each_input(env, |_, _, id| Ok(id == wanted))?
            .ok_or_else(|| RecorderError::new(ErrorKind::NotAvailable))?;
        let accepted = env
            .call_method(
                recorder,
                jni_str!("setPreferredDevice"),
                jni_sig!("(Landroid/media/AudioDeviceInfo;)Z"),
                &[JValue::Object(&found)],
            )?
            .z()?;
        if !accepted {
            return Err(RecorderError::new(ErrorKind::NotAvailable));
        }
    }
    start_recording(env, recorder)?;
    let rate = env
        .call_method(recorder, jni_str!("getSampleRate"), jni_sig!("()I"), &[])?
        .i()?;
    Ok(rate as u32)
}

fn open_microphone<'local>(
    env: &mut Env<'local>,
    wanted_rate: u32,
    channels: u16,
    device: Option<jint>,
) -> Result<Microphone<'local>, RecorderError> {
    let mask = if channels == 2 {
        CHANNEL_IN_STEREO
    } else {
        CHANNEL_IN_MONO
    };
    let mut rate = wanted_rate;
    let mut minimum = min_buffer(env, rate, mask)?;
    if minimum <= 0 {
        rate = FALLBACK_RATE;
        minimum = min_buffer(env, rate, mask)?;
    }
    if minimum <= 0 {
        return Err(
            RecorderError::new(ErrorKind::FormatNotSupported).with_status(i64::from(minimum))
        );
    }
    let recorder = env.new_object(
        jni_str!("android/media/AudioRecord"),
        jni_sig!("(IIIII)V"),
        &[
            JValue::Int(AUDIO_SOURCE_MIC),
            JValue::Int(rate as jint),
            JValue::Int(mask),
            JValue::Int(ENCODING_PCM_16BIT),
            JValue::Int(minimum.saturating_mul(4)),
        ],
    )?;
    let length = minimum as usize / 2;
    let opened = configure(env, &recorder, device).and_then(|rate| {
        let buffer = JShortArray::new(env, length)?;
        Ok((rate, buffer))
    });
    match opened {
        Ok((rate, buffer)) => Ok(Microphone {
            recorder,
            rate,
            buffer,
            length,
        }),
        Err(error) => {
            release(env, &recorder);
            Err(error)
        }
    }
}

#[derive(Default)]
struct Flags {
    paused: AtomicBool,
    stopped: AtomicBool,
}

struct Request {
    rate: u32,
    channels: u16,
    device: Option<jint>,
}

fn read(
    env: &mut Env<'_>,
    microphone: &Microphone<'_>,
    samples: &mut [jshort],
) -> Result<usize, RecorderError> {
    let read = env
        .call_method(
            &microphone.recorder,
            jni_str!("read"),
            jni_sig!("([SIII)I"),
            &[
                JValue::Object(microphone.buffer.as_ref()),
                JValue::Int(0),
                JValue::Int(microphone.length as jint),
                JValue::Int(READ_NON_BLOCKING),
            ],
        )?
        .i()?;
    let count = usize::try_from(read)
        .map_err(|_| RecorderError::new(ErrorKind::Backend).with_status(i64::from(read)))?;
    microphone
        .buffer
        .get_region(env, 0, &mut samples[..count])?;
    Ok(count)
}

fn halt(env: &mut Env<'_>, recorder: &JObject<'_>) -> Result<(), RecorderError> {
    env.call_method(recorder, jni_str!("stop"), jni_sig!("()V"), &[])?;
    Ok(())
}

fn reopen<'local>(
    env: &mut Env<'local>,
    request: &Request,
) -> Result<Microphone<'local>, RecorderError> {
    open_microphone(env, request.rate, request.channels, request.device)
        .inspect_err(|_| env.exception_clear())
}

fn capture(
    env: &mut Env<'_>,
    request: &Request,
    flags: &Flags,
    take: &Take,
    opened: &mpsc::Sender<Result<(), RecorderError>>,
) -> Result<(), RecorderError> {
    let channels = request.channels.clamp(1, 2);
    let first = reopen(env, request)?;
    let mut samples: Vec<jshort> = vec![0; first.length];
    let mut microphone = Some(first);
    let mut watch = Watch::new(MOST_REOPENS, Instant::now());
    let mut recording = true;
    let _ = opened.send(Ok(()));
    while !flags.stopped.load(Ordering::Acquire) {
        let wanted = !flags.paused.load(Ordering::Acquire);
        let mut broken = false;
        let mut idle = true;
        if let Some(current) = &microphone {
            let outcome = if wanted != recording {
                recording = wanted;
                if wanted {
                    start_recording(env, &current.recorder)
                } else {
                    halt(env, &current.recorder)
                }
            } else {
                Ok(())
            };
            let outcome = outcome.and_then(|()| {
                if wanted {
                    read(env, current, &mut samples)
                } else {
                    Ok(0)
                }
            });
            match outcome {
                Ok(0) => {}
                Ok(count) => {
                    idle = false;
                    let floats: Vec<f32> = samples[..count]
                        .iter()
                        .map(|sample| f32::from(*sample) / 32768.0)
                        .collect();
                    take.push(&floats, current.rate, channels);
                }
                Err(_) => {
                    env.exception_clear();
                    broken = true;
                }
            }
        }
        watch.check(take, broken, Instant::now(), || {
            if let Some(old) = microphone.take() {
                release(env, &old.recorder);
            }
            let fresh = reopen(env, request)?;
            samples.resize(fresh.length, 0);
            microphone = Some(fresh);
            recording = true;
            Ok(())
        });
        if idle {
            thread::sleep(POLL);
        }
    }
    if let Some(current) = &microphone {
        release(env, &current.recorder);
    }
    Ok(())
}

struct AudioInput {
    flags: Arc<Flags>,
    finished: mpsc::Receiver<()>,
    reader: Option<JoinHandle<()>>,
    background: bool,
}

impl Input for AudioInput {
    fn pause(&mut self) -> Result<(), RecorderError> {
        self.flags.paused.store(true, Ordering::Release);
        Ok(())
    }

    fn resume(&mut self) -> Result<(), RecorderError> {
        self.flags.paused.store(false, Ordering::Release);
        Ok(())
    }
}

impl Drop for AudioInput {
    fn drop(&mut self) {
        self.flags.stopped.store(true, Ordering::Release);
        if !matches!(
            self.finished.recv_timeout(STOP_WINDOW),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) && let Some(reader) = self.reader.take()
        {
            let _ = reader.join();
        }
        if self.background {
            let _ = java(|env| foreground_service(env, false));
        }
    }
}

fn open_input(config: &RecordConfig, take: Arc<Take>) -> Result<AudioInput, RecorderError> {
    let device = match &config.device_id {
        Some(id) => Some(
            id.parse::<jint>()
                .map_err(|_| RecorderError::new(ErrorKind::NotAvailable))?,
        ),
        None => None,
    };
    if config.background {
        if !cfg!(feature = "background") {
            return Err(RecorderError::new(ErrorKind::NotAvailable));
        }
        java(|env| foreground_service(env, true))?;
    }
    let request = Request {
        rate: config.sample_rate,
        channels: config.channels,
        device,
    };
    let flags = Arc::new(Flags::default());
    let (opened, opening) = mpsc::channel();
    let (finish, finished) = mpsc::channel();
    let shared = Arc::clone(&flags);
    let reader = thread::Builder::new()
        .name("nsh-microphone-android".to_owned())
        .spawn(move || {
            let outcome = java(|env| capture(env, &request, &shared, &take, &opened));
            if let Err(error) = outcome {
                let _ = opened.send(Err(error.clone()));
                take.fail(error);
            }
            let _ = finish.send(());
        });
    let mut input = AudioInput {
        flags,
        finished,
        reader: None,
        background: config.background,
    };
    input.reader = Some(reader.map_err(RecorderError::from_io)?);
    opening
        .recv_timeout(START_WINDOW)
        .map_err(|_| RecorderError::new(ErrorKind::Backend))??;
    Ok(input)
}

pub(super) struct Android;

impl Platform for Android {
    fn check_permissions(&self) -> Answer<'_, PermissionState> {
        let answer = match permissions::state(RECORD_AUDIO) {
            Ok(Permission::Granted) => Ok(PermissionState::Granted),
            Ok(Permission::Denied | Permission::Undeclared) => Ok(PermissionState::Denied),
            Ok(_) => Ok(PermissionState::Undetermined),
            Err(error) => Err(prompt_error(error)),
        };
        Box::pin(ready(answer))
    }

    fn request_permissions(&self) -> Answer<'_, PermissionState> {
        let asked = permissions::request(&[RECORD_AUDIO]);
        Box::pin(async move {
            let states = within(asked, PROMPT_WINDOW)
                .await
                .ok_or_else(|| RecorderError::new(ErrorKind::Cancelled))?
                .map_err(prompt_error)?;
            Ok(match states.first() {
                Some(Permission::Granted) => PermissionState::Granted,
                _ => PermissionState::Denied,
            })
        })
    }

    fn list_input_devices(&self) -> Answer<'_, Vec<InputDevice>> {
        off_thread(|| java(input_devices))
    }

    fn is_encoder_supported(&self, encoder: Encoder) -> Answer<'_, bool> {
        off_thread(move || Ok(codec::supported(encoder)))
    }

    fn encoder(&self, config: &RecordConfig) -> Result<OpenEncoder, RecorderError> {
        codec::encoder(config)
    }

    fn input(
        &self,
        config: &RecordConfig,
        take: Arc<Take>,
    ) -> Result<Box<dyn Input>, RecorderError> {
        Ok(Box::new(open_input(config, take)?))
    }
}
