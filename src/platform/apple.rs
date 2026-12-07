use std::{
    future::ready,
    ptr::NonNull,
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
};

use block2::RcBlock;
use objc2::{msg_send, rc::Retained, sel};
use objc2_avf_audio::{
    AVAudioEngine, AVAudioFormat, AVAudioFrameCount, AVAudioInputNode, AVAudioNodeBus,
    AVAudioPCMBuffer, AVAudioTime,
};
use objc2_foundation::NSError;

use super::write_wav;
use crate::{
    backend::{Backend, BackendFuture, ChunkSink},
    error::{ErrorKind, RecorderError},
    options::{
        Amplitude, AudioChunk, Encoder, InputDevice, Output, PermissionState, RecordConfig,
        StoppedRecording,
    },
};

#[cfg(not(target_os = "macos"))]
use objc2::{
    RefEncode, class,
    rc::autoreleasepool,
    runtime::{AnyObject, Bool},
};

#[cfg(not(target_os = "macos"))]
use tokio::sync::oneshot;

#[cfg(not(target_os = "macos"))]
use objc2_avf_audio::{
    AVAudioSession, AVAudioSessionCategoryPlayAndRecord, AVAudioSessionInterruptionNotification,
    AVAudioSessionRecordPermission, AVAudioSessionRouteChangeNotification,
};

pub(crate) struct NativeBackend;

const BUS: AVAudioNodeBus = 0;
const TAP_FRAMES: AVAudioFrameCount = 4096;

struct Graph {
    engine: Retained<AVAudioEngine>,
    node: Retained<AVAudioInputNode>,
}
// SAFETY: the graph only ever lives behind the recording lock, which serializes all uses.
unsafe impl Send for Graph {}

#[cfg(not(target_os = "macos"))]
struct ObserverToken(Retained<AnyObject>);
// SAFETY: the token is an opaque registration handle used only for removeObserver:, never aliased.
#[cfg(not(target_os = "macos"))]
unsafe impl Send for ObserverToken {}

struct Resampler {
    step: f64,
    frac: f64,
    prev: Vec<f32>,
}

impl Resampler {
    fn new(hw_rate: f64, rate: u32) -> Self {
        let step = if hw_rate > 0.0 && rate > 0 {
            hw_rate / f64::from(rate)
        } else {
            1.0
        };
        Self {
            step,
            frac: 0.0,
            prev: Vec::new(),
        }
    }
}

struct TapData {
    sink: ChunkSink,
    file: bool,
    rate: u32,
    channels: u16,
    paused: bool,
    interrupted: bool,
    samples: Vec<i16>,
    frames: u64,
    average: f32,
    peak: f32,
    resample: Resampler,
    frame: Vec<f32>,
}

impl TapData {
    fn new(config: &RecordConfig, sink: ChunkSink) -> Self {
        Self {
            sink,
            file: matches!(config.output, Output::File { .. }),
            rate: config.sample_rate,
            channels: config.channels,
            paused: false,
            interrupted: false,
            samples: Vec::new(),
            frames: 0,
            average: 0.0,
            peak: 0.0,
            resample: Resampler::new(0.0, config.sample_rate),
            frame: Vec::new(),
        }
    }

    fn push_frame(&mut self, hw_frame: &[f32], out: &mut Vec<i16>) {
        let channels = usize::from(self.channels.max(1));
        self.frame.clear();
        remap_frame(hw_frame, &mut self.frame, channels);
        if self.resample.prev.len() != channels {
            self.resample.prev.resize(channels, 0.0);
        }
        while self.resample.frac < 1.0 {
            let t = self.resample.frac as f32;
            for channel in 0..channels {
                let value = self.resample.prev[channel] * (1.0 - t) + self.frame[channel] * t;
                let loudness = value.abs().min(1.0);
                self.peak = f32::max(self.peak * 0.9995, loudness);
                self.average += 0.02 * (loudness - self.average);
                out.push((value.clamp(-1.0, 1.0) * 32767.0) as i16);
            }
            self.resample.frac += self.resample.step;
        }
        self.resample.frac -= 1.0;
        self.resample.prev.copy_from_slice(&self.frame);
    }
}

fn remap_frame(hw: &[f32], out: &mut Vec<f32>, channels: usize) {
    match (hw.len(), channels) {
        (1, 1) => out.push(hw[0]),
        (2, 2) => out.extend_from_slice(hw),
        (1, 2) => {
            out.push(hw[0]);
            out.push(hw[0]);
        }
        (2, 1) => out.push((hw[0] + hw[1]) / 2.0),
        (width, 1) => out.push(hw.iter().sum::<f32>() / width as f32),
        (_, width) => {
            let mix = hw.iter().sum::<f32>() / hw.len() as f32;
            out.resize(width, mix);
        }
    }
}

struct Active {
    graph: Graph,
    tap: Arc<Mutex<TapData>>,
    config: RecordConfig,
    path: Option<String>,
    #[cfg(not(target_os = "macos"))]
    observers: Vec<ObserverToken>,
}

enum Phase {
    Idle,
    Active(Active),
    Disposed,
}

struct Shared {
    phase: Phase,
}

static SHARED: LazyLock<Mutex<Shared>> =
    LazyLock::new(|| Mutex::new(Shared { phase: Phase::Idle }));

fn lock_shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn millis(frames: u64, rate: u32) -> u64 {
    if rate == 0 {
        0
    } else {
        (frames * 1000 + u64::from(rate) / 2) / u64::from(rate)
    }
}

#[cfg(target_os = "macos")]
fn has_input() -> bool {
    let engine = unsafe { AVAudioEngine::new() };
    let node = unsafe { engine.inputNode() };
    (unsafe { node.outputFormatForBus(BUS).channelCount() }) > 0
}

#[cfg(not(target_os = "macos"))]
#[allow(deprecated)]
fn session_permission() -> PermissionState {
    let value = unsafe { AVAudioSession::sharedInstance().recordPermission() };
    match value {
        AVAudioSessionRecordPermission::Granted => PermissionState::Granted,
        AVAudioSessionRecordPermission::Denied => PermissionState::Denied,
        _ => PermissionState::Undetermined,
    }
}

#[cfg(not(target_os = "macos"))]
fn activate_session() -> Result<(), RecorderError> {
    let session = unsafe { AVAudioSession::sharedInstance() };
    let category = match unsafe { AVAudioSessionCategoryPlayAndRecord } {
        Some(category) => category,
        None => return Err(RecorderError::new(ErrorKind::Backend)),
    };
    unsafe { session.setCategory_error(category) }
        .map_err(|error| RecorderError::new(ErrorKind::Backend).with_status(error.code() as i64))?;
    unsafe { session.setActive_error(true) }
        .map_err(|error| RecorderError::new(ErrorKind::Backend).with_status(error.code() as i64))?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn deactivate_session() {
    let session = unsafe { AVAudioSession::sharedInstance() };
    let _ = unsafe { session.setActive_error(false) };
}

#[cfg(not(target_os = "macos"))]
fn input_devices() -> Vec<InputDevice> {
    autoreleasepool(|pool| {
        let session = unsafe { AVAudioSession::sharedInstance() };
        let Some(ports) = (unsafe { session.availableInputs() }) else {
            return Vec::new();
        };
        let mut devices = Vec::with_capacity(ports.count());
        for index in 0..ports.count() {
            let port = ports.objectAtIndex(index);
            let uid = unsafe { port.UID() };
            let name = unsafe { port.portName() };
            devices.push(InputDevice {
                id: unsafe { uid.to_str(pool) }.to_owned(),
                label: Some(unsafe { name.to_str(pool) }.to_owned()),
            });
        }
        devices
    })
}

fn build_graph(tap: &Arc<Mutex<TapData>>) -> Result<Graph, RecorderError> {
    let engine = unsafe { AVAudioEngine::new() };
    let node = unsafe { engine.inputNode() };
    let format = unsafe { node.outputFormatForBus(BUS) };
    let channels = unsafe { format.channelCount() };
    if channels == 0 {
        return Err(RecorderError::new(ErrorKind::NotAvailable));
    }
    {
        let mut data = tap.lock().unwrap_or_else(PoisonError::into_inner);
        data.resample = Resampler::new(unsafe { format.sampleRate() }, data.rate);
    }
    install_tap(&node, &format, tap.clone());
    unsafe { engine.startAndReturnError() }
        .map_err(|error| RecorderError::new(ErrorKind::Backend).with_status(error.code() as i64))?;
    Ok(Graph { engine, node })
}

fn install_tap(node: &AVAudioInputNode, format: &AVAudioFormat, tap: Arc<Mutex<TapData>>) {
    let hw_channels = u16::try_from(unsafe { format.channelCount() }).unwrap_or(u16::MAX);
    let interleaved = unsafe { format.isInterleaved() };
    let block = RcBlock::new(
        move |buffer: NonNull<AVAudioPCMBuffer>, _when: NonNull<AVAudioTime>| {
            deliver(unsafe { buffer.as_ref() }, &tap, hw_channels, interleaved);
        },
    );
    // SAFETY: the selector and block signature match AVAudioNodeTapBlock; the format is the
    // node's own, which the engine accepts for an input tap.

    let new_sel = sel!(installTapOnBus:bufferSize:format:error:block:);
    // let old_sel = sel!(installTapOnBus:bufferSize:format:usingBlock:);
    let has_new_api: bool = unsafe { msg_send![node, respondsToSelector: new_sel] };
    // let has_old_api: bool = unsafe { msg_send![node, respondsToSelector: old_sel] };

    if has_new_api {
        let mut error: *mut NSError = std::ptr::null_mut();
        unsafe {
            let _: () = msg_send![
                node,
                installTapOnBus: BUS,
                bufferSize: TAP_FRAMES,
                format: format,
                error: &mut error as *mut *mut NSError,
                block: &*block
            ];
        }
    } else {
        unsafe {
            let _: () = msg_send![
                node,
                installTapOnBus: BUS,
                bufferSize: TAP_FRAMES,
                format: format,
                usingBlock: &*block
            ];
        }
    }
}

fn deliver(buffer: &AVAudioPCMBuffer, tap: &Mutex<TapData>, hw_channels: u16, interleaved: bool) {
    let (sink, chunk) = {
        let mut data = tap.lock().unwrap_or_else(PoisonError::into_inner);
        if data.paused || data.interrupted {
            return;
        }
        let frames = unsafe { buffer.frameLength() } as usize;
        let channels = unsafe { buffer.floatChannelData() };
        if frames == 0 || channels.is_null() {
            return;
        }
        let stride = unsafe { buffer.stride() };
        let hw = usize::from(hw_channels);
        let mut out = Vec::with_capacity(frames * usize::from(data.channels.max(1)));
        let mut hw_frame = Vec::with_capacity(hw);
        for frame in 0..frames {
            hw_frame.clear();
            for channel in 0..hw {
                let (slot, offset) = if interleaved {
                    (0, channel)
                } else {
                    (channel, 0)
                };
                // SAFETY: the tap format fixes the channel count and stride, so both indexes
                let sample =
                    unsafe { *(*channels.add(slot)).as_ptr().add(frame * stride + offset) };
                hw_frame.push(sample);
            }
            data.push_frame(&hw_frame, &mut out);
        }
        let chunk = AudioChunk {
            data: out,
            sample_rate: data.rate,
            channels: data.channels,
        };
        data.frames += u64::try_from(chunk.data.len() / usize::from(chunk.channels.max(1)))
            .unwrap_or(u64::MAX);
        if data.file {
            data.samples.extend_from_slice(&chunk.data);
        }
        (data.sink.clone(), chunk)
    };
    sink(chunk);
}

#[cfg(not(target_os = "macos"))]
fn observe() -> Vec<ObserverToken> {
    let mut observers = Vec::new();
    if let Some(name) = unsafe { AVAudioSessionInterruptionNotification } {
        observers.extend(add_observer(name, on_interruption));
    }
    if let Some(name) = unsafe { AVAudioSessionRouteChangeNotification } {
        observers.extend(add_observer(name, on_route_change));
    }
    observers
}

#[cfg(not(target_os = "macos"))]
fn add_observer<T: RefEncode + ?Sized>(name: &T, act: fn()) -> Option<ObserverToken> {
    let block = RcBlock::new(move |_note: NonNull<AnyObject>| {
        act();
    });
    // SAFETY: the center copies the block and hands back a token removeObserver: accepts.
    let center: Retained<AnyObject> =
        unsafe { msg_send![class!(NSNotificationCenter), defaultCenter] };
    let token: Option<Retained<AnyObject>> = unsafe {
        msg_send![
            &*center,
            addObserverForName: name,
            object: Option::<&AnyObject>::None,
            queue: Option::<&AnyObject>::None,
            usingBlock: &*block
        ]
    };
    token.map(ObserverToken)
}

#[cfg(not(target_os = "macos"))]
fn remove_observers(tokens: &[ObserverToken]) {
    if tokens.is_empty() {
        return;
    }
    // SAFETY: defaultCenter is the same singleton the tokens came from.
    let center: Retained<AnyObject> =
        unsafe { msg_send![class!(NSNotificationCenter), defaultCenter] };
    for token in tokens {
        // SAFETY: the token only ever names this observer.
        unsafe {
            let _: () = msg_send![&*center, removeObserver: &*token.0];
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn on_interruption() {
    let mut guard = lock_shared();
    if let Phase::Active(active) = &mut guard.phase {
        active
            .tap
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .interrupted = true;
    }
}

#[cfg(not(target_os = "macos"))]
fn on_route_change() {
    let mut guard = lock_shared();
    if let Phase::Active(active) = &mut guard.phase {
        unsafe { active.graph.engine.stop() };
        let tap = active.tap.clone();
        match build_graph(&tap) {
            Ok(graph) => active.graph = graph,
            Err(_) => {
                active
                    .tap
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .interrupted = true;
            }
        }
    }
}

fn teardown(active: &mut Active) {
    #[cfg(not(target_os = "macos"))]
    remove_observers(&active.observers);
    unsafe { active.graph.node.removeTapOnBus(BUS) };
    unsafe { active.graph.engine.stop() };
    #[cfg(not(target_os = "macos"))]
    deactivate_session();
}

fn finish(discard: bool) -> Result<StoppedRecording, RecorderError> {
    let mut guard = lock_shared();
    match std::mem::replace(&mut guard.phase, Phase::Idle) {
        Phase::Active(mut active) => {
            teardown(&mut active);
            if discard {
                return Ok(StoppedRecording::default());
            }
            let data = active.tap.lock().unwrap_or_else(PoisonError::into_inner);
            match active.path {
                Some(path) => write_wav(
                    &path,
                    active.config.sample_rate,
                    active.config.channels,
                    &data.samples,
                ),
                None => Ok(StoppedRecording {
                    path: None,
                    duration_ms: Some(millis(data.frames, active.config.sample_rate)),
                }),
            }
        }
        Phase::Disposed => {
            guard.phase = Phase::Disposed;
            Err(RecorderError::new(ErrorKind::NotAvailable))
        }
        Phase::Idle => Err(RecorderError::new(ErrorKind::InvalidState)),
    }
}

fn set_paused(paused: bool) -> Result<(), RecorderError> {
    let mut guard = lock_shared();
    match &mut guard.phase {
        Phase::Active(active) => {
            active
                .tap
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .paused = paused;
            Ok(())
        }
        Phase::Disposed => Err(RecorderError::new(ErrorKind::NotAvailable)),
        Phase::Idle => Err(RecorderError::new(ErrorKind::InvalidState)),
    }
}

impl Backend for NativeBackend {
    fn check_permissions(&self) -> BackendFuture<'_, Result<PermissionState, RecorderError>> {
        #[cfg(not(target_os = "macos"))]
        let answer = Ok(session_permission());
        #[cfg(target_os = "macos")]
        let answer = if has_input() {
            Ok(PermissionState::Granted)
        } else {
            Err(RecorderError::new(ErrorKind::NotAvailable))
        };
        Box::pin(ready(answer))
    }

    fn request_permissions(&self) -> BackendFuture<'_, Result<PermissionState, RecorderError>> {
        Box::pin(async move {
            #[cfg(not(target_os = "macos"))]
            {
                let (sender, receiver) = oneshot::channel::<PermissionState>();
                let sender = Mutex::new(Some(sender));
                let block = RcBlock::new(move |granted: Bool| {
                    let state = if bool::from(granted) {
                        PermissionState::Granted
                    } else {
                        PermissionState::Denied
                    };
                    let taken = sender.lock().unwrap_or_else(PoisonError::into_inner).take();
                    if let Some(sender) = taken {
                        let _ = sender.send(state);
                    }
                });
                let session = unsafe { AVAudioSession::sharedInstance() };
                // SAFETY: the block matches the requestRecordPermission: handler signature.
                unsafe {
                    let _: () = msg_send![&*session, requestRecordPermission: &*block];
                }
                receiver
                    .await
                    .map_err(|_| RecorderError::new(ErrorKind::Backend))
            }
            #[cfg(target_os = "macos")]
            {
                if has_input() {
                    Ok(PermissionState::Granted)
                } else {
                    Err(RecorderError::new(ErrorKind::NotAvailable))
                }
            }
        })
    }

    fn list_input_devices(&self) -> BackendFuture<'_, Result<Vec<InputDevice>, RecorderError>> {
        #[cfg(not(target_os = "macos"))]
        let devices = input_devices();
        #[cfg(target_os = "macos")]
        let devices = if has_input() {
            vec![InputDevice {
                id: "default-input".to_owned(),
                label: Some("Default input".to_owned()),
            }]
        } else {
            Vec::new()
        };
        Box::pin(ready(Ok(devices)))
    }

    fn is_encoder_supported(
        &self,
        encoder: Encoder,
    ) -> BackendFuture<'_, Result<bool, RecorderError>> {
        let supported = matches!(encoder, Encoder::Wav | Encoder::Pcm16bits);
        Box::pin(ready(Ok(supported)))
    }

    fn start(&self, config: &RecordConfig, sink: ChunkSink) -> Result<(), RecorderError> {
        let mut guard = lock_shared();
        match guard.phase {
            Phase::Disposed => return Err(RecorderError::new(ErrorKind::NotAvailable)),
            Phase::Active(_) => return Err(RecorderError::new(ErrorKind::InProgress)),
            Phase::Idle => {}
        }
        if !matches!(config.encoder, Encoder::Wav | Encoder::Pcm16bits) {
            return Err(RecorderError::new(ErrorKind::FormatNotSupported));
        }
        if matches!(&config.output, Output::File { path } if path.trim().is_empty()) {
            return Err(RecorderError::new(ErrorKind::InvalidArgument));
        }
        let path = match &config.output {
            Output::File { path } => Some(path.clone()),
            Output::Stream => None,
        };
        #[cfg(not(target_os = "macos"))]
        activate_session()?;
        let tap = Arc::new(Mutex::new(TapData::new(config, sink)));
        let graph = match build_graph(&tap) {
            Ok(graph) => graph,
            Err(error) => {
                #[cfg(not(target_os = "macos"))]
                deactivate_session();
                return Err(error);
            }
        };
        #[cfg(not(target_os = "macos"))]
        let observers = observe();
        guard.phase = Phase::Active(Active {
            graph,
            tap,
            config: config.clone(),
            path,
            #[cfg(not(target_os = "macos"))]
            observers,
        });
        Ok(())
    }

    fn pause(&self) -> Result<(), RecorderError> {
        set_paused(true)
    }

    fn resume(&self) -> Result<(), RecorderError> {
        set_paused(false)
    }

    fn amplitude(&self) -> BackendFuture<'_, Result<Amplitude, RecorderError>> {
        let guard = lock_shared();
        let answer = match &guard.phase {
            Phase::Active(active) => {
                let data = active.tap.lock().unwrap_or_else(PoisonError::into_inner);
                Ok(Amplitude {
                    average: data.average,
                    peak: data.peak,
                })
            }
            Phase::Disposed => Err(RecorderError::new(ErrorKind::NotAvailable)),
            Phase::Idle => Err(RecorderError::new(ErrorKind::InvalidState)),
        };
        drop(guard);
        Box::pin(ready(answer))
    }

    fn stop(&self) -> BackendFuture<'_, Result<StoppedRecording, RecorderError>> {
        Box::pin(ready(finish(false)))
    }

    fn cancel(&self) -> BackendFuture<'_, Result<(), RecorderError>> {
        Box::pin(ready(finish(true).map(|_| ())))
    }

    fn dispose(&self) -> BackendFuture<'_, Result<(), RecorderError>> {
        let mut guard = lock_shared();
        if let Phase::Active(mut active) = std::mem::replace(&mut guard.phase, Phase::Disposed) {
            teardown(&mut active);
        }
        drop(guard);
        Box::pin(ready(Ok(())))
    }
}
