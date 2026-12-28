use std::{
    cell::{Cell, RefCell},
    future::ready,
    rc::Rc,
};

use js_sys::{Array, Float32Array, Function, Object, Promise, Reflect, Uint8Array};
use tokio::sync::oneshot;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    AudioContext, AudioContextState, AudioNode, AudioWorkletNode, AudioWorkletNodeOptions, Blob,
    BlobEvent, BlobPropertyBag, ChannelCountMode, MediaDeviceInfo, MediaDeviceKind, MediaDevices,
    MediaRecorder, MediaRecorderOptions, MediaStream, MediaStreamConstraints, MediaStreamTrack,
    MessageEvent, MessagePort, PermissionStatus, RecordingState, Url,
};

use crate::{
    backend::{Backend, BackendEvent, BackendFuture, ChunkSink, EventSink},
    error::{ErrorKind, RecorderError},
    options::{
        Amplitude, AudioChunk, Encoder, InputDevice, Output, PermissionState, RecordConfig,
        StoppedRecording,
    },
    pipeline::{Pipeline, unheard},
    wav,
};

const PROMPT_WINDOW: i32 = 60_000;
const LOAD_WINDOW: i32 = 10_000;
const RESUME_WINDOW: i32 = 5_000;
const FLUSH_WINDOW: i32 = 1_000;
const STOP_WINDOW: i32 = 10_000;
const SLICE: i32 = 1_000;
const UNNAMED_DEVICE: &str = "default";
const TIMED_OUT: &str = "nsh-microphone-timed-out";
const PROCESSOR: &str = "nsh-microphone";
const WORKLET: &str = r#"
class NshMicrophone extends AudioWorkletProcessor {
  constructor() {
    super();
    this.held = [];
    this.length = 0;
    this.port.onmessage = () => {
      this.emit();
      this.port.postMessage(null);
    };
  }
  emit() {
    if (this.length === 0) return;
    const all = new Float32Array(this.length);
    let at = 0;
    for (const part of this.held) {
      all.set(part, at);
      at += part.length;
    }
    this.held = [];
    this.length = 0;
    this.port.postMessage(all, [all.buffer]);
  }
  process(inputs) {
    const input = inputs[0];
    if (input.length === 0) return true;
    const channels = input.length;
    const frames = input[0].length;
    const block = new Float32Array(frames * channels);
    for (let channel = 0; channel < channels; channel += 1) {
      for (let frame = 0; frame < frames; frame += 1) {
        block[frame * channels + channel] = input[channel][frame];
      }
    }
    this.held.push(block);
    this.length += block.length;
    if (this.length >= 2048 * channels) this.emit();
    return true;
  }
}
registerProcessor("nsh-microphone", NshMicrophone);
"#;

fn refused(kind: ErrorKind) -> RecorderError {
    RecorderError::new(kind)
}

fn property(object: &JsValue, name: &str) -> JsValue {
    Reflect::get(object, &JsValue::from_str(name)).unwrap_or(JsValue::UNDEFINED)
}

fn dictionary(entries: &[(&str, &JsValue)]) -> Object {
    let object = Object::new();
    for (name, value) in entries {
        let _ = Reflect::set(&object, &JsValue::from_str(name), value);
    }
    object
}

fn failure(error: &JsValue) -> RecorderError {
    if error.as_string().as_deref() == Some(TIMED_OUT) {
        return refused(ErrorKind::Cancelled);
    }
    refused(match property(error, "name").as_string().as_deref() {
        Some("NotAllowedError" | "SecurityError") => ErrorKind::PermissionDenied,
        Some("NotFoundError" | "NotReadableError" | "OverconstrainedError") => {
            ErrorKind::NotAvailable
        }
        Some("NotSupportedError") => ErrorKind::FormatNotSupported,
        _ => ErrorKind::Backend,
    })
}

async fn bounded(promise: &Promise, window: i32) -> Result<JsValue, JsValue> {
    let timer = Promise::new(&mut |_, reject: Function| {
        if let Some(scope) = web_sys::window() {
            let expire = Closure::once_into_js(move || {
                let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(TIMED_OUT));
            });
            let _ = scope.set_timeout_with_callback_and_timeout_and_arguments_0(
                expire.unchecked_ref(),
                window,
            );
        }
    });
    JsFuture::from(Promise::race(&Array::of2(promise, &timer))).await
}

fn media_devices() -> Result<MediaDevices, RecorderError> {
    let navigator = web_sys::window()
        .ok_or_else(|| refused(ErrorKind::NotAvailable))?
        .navigator();
    if property(&navigator, "mediaDevices").is_undefined() {
        return Err(refused(ErrorKind::NotAvailable));
    }
    navigator
        .media_devices()
        .map_err(|_| refused(ErrorKind::NotAvailable))
}

fn stop_tracks(stream: &MediaStream) {
    for track in stream.get_tracks().iter() {
        if let Ok(track) = track.dyn_into::<MediaStreamTrack>() {
            track.set_onended(None);
            track.stop();
        }
    }
}

async fn user_media(device: Option<&str>, channels: u16) -> Result<MediaStream, RecorderError> {
    let devices = media_devices()?;
    let audio = dictionary(&[("channelCount", &JsValue::from(channels))]);
    if let Some(id) = device.filter(|id| *id != UNNAMED_DEVICE) {
        let exact = dictionary(&[("exact", &JsValue::from_str(id))]);
        let _ = Reflect::set(&audio, &JsValue::from_str("deviceId"), &exact);
    }
    let constraints = MediaStreamConstraints::new();
    constraints.set_audio(&audio);
    let asked = devices
        .get_user_media_with_constraints(&constraints)
        .map_err(|error| failure(&error))?;
    match bounded(&asked, PROMPT_WINDOW).await {
        Ok(stream) => stream
            .dyn_into::<MediaStream>()
            .map_err(|_| refused(ErrorKind::Backend)),
        Err(error) => {
            spawn_local(async move {
                if let Ok(late) = JsFuture::from(asked).await
                    && let Ok(late) = late.dyn_into::<MediaStream>()
                {
                    stop_tracks(&late);
                }
            });
            Err(failure(&error))
        }
    }
}

async fn permission() -> Result<PermissionState, RecorderError> {
    media_devices()?;
    let Some(window) = web_sys::window() else {
        return Err(refused(ErrorKind::NotAvailable));
    };
    let navigator = window.navigator();
    if property(&navigator, "permissions").is_undefined() {
        return Ok(PermissionState::Undetermined);
    }
    let descriptor = dictionary(&[("name", &JsValue::from_str("microphone"))]);
    let Ok(query) = navigator
        .permissions()
        .and_then(|permissions| permissions.query(&descriptor))
    else {
        return Ok(PermissionState::Undetermined);
    };
    let Ok(status) = bounded(&query, LOAD_WINDOW).await else {
        return Ok(PermissionState::Undetermined);
    };
    Ok(match status.unchecked_into::<PermissionStatus>().state() {
        web_sys::PermissionState::Granted => PermissionState::Granted,
        web_sys::PermissionState::Denied => PermissionState::Denied,
        _ => PermissionState::Undetermined,
    })
}

async fn ask() -> Result<PermissionState, RecorderError> {
    match user_media(None, 1).await {
        Ok(stream) => {
            stop_tracks(&stream);
            Ok(PermissionState::Granted)
        }
        Err(error) if error.kind() == ErrorKind::PermissionDenied => Ok(PermissionState::Denied),
        Err(error) => Err(error),
    }
}

async fn devices() -> Result<Vec<InputDevice>, RecorderError> {
    let asked = media_devices()?
        .enumerate_devices()
        .map_err(|error| failure(&error))?;
    let listed = bounded(&asked, LOAD_WINDOW)
        .await
        .map_err(|error| failure(&error))?;
    let mut found: Vec<InputDevice> = Vec::new();
    for device in Array::from(&listed).iter() {
        let Ok(device) = device.dyn_into::<MediaDeviceInfo>() else {
            continue;
        };
        if device.kind() != MediaDeviceKind::Audioinput {
            continue;
        }
        let id = Some(device.device_id())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| UNNAMED_DEVICE.to_owned());
        if found.iter().all(|known| known.id != id) {
            let label = Some(device.label()).filter(|label| !label.is_empty());
            found.push(InputDevice { id, label });
        }
    }
    Ok(found)
}

fn is_pcm(encoder: Encoder) -> bool {
    matches!(encoder, Encoder::Wav | Encoder::Pcm16bits)
}

fn mime_type(encoder: Encoder) -> Option<&'static str> {
    let wanted: &[&str] = match encoder {
        Encoder::AacLc => &["audio/mp4;codecs=mp4a.40.2"],
        Encoder::Opus => &[
            "audio/webm;codecs=opus",
            "audio/ogg;codecs=opus",
            "audio/mp4;codecs=opus",
        ],
        Encoder::Vorbis => &["audio/ogg;codecs=vorbis", "audio/webm;codecs=vorbis"],
        _ => &[],
    };
    let present =
        web_sys::window().is_some_and(|window| !property(&window, "MediaRecorder").is_undefined());
    wanted
        .iter()
        .copied()
        .find(|mime| present && MediaRecorder::is_type_supported(mime))
}

struct Take {
    pipeline: Pipeline,
    rate: u32,
    channels: u16,
    source_rate: u32,
    paused: bool,
    closed: bool,
    frames: u64,
    samples: Option<Vec<i16>>,
    failure: Option<RecorderError>,
    sink: ChunkSink,
    events: EventSink,
    flushed: Option<oneshot::Sender<()>>,
}

type Shared = Rc<RefCell<Take>>;

fn deliver(take: &Shared, data: Vec<i16>) {
    if data.is_empty() {
        return;
    }
    let (sink, chunk) = {
        let mut take = take.borrow_mut();
        take.frames += (data.len() / usize::from(take.channels.max(1))) as u64;
        if let Some(samples) = take.samples.as_mut() {
            samples.extend_from_slice(&data);
        }
        let chunk = AudioChunk {
            data,
            sample_rate: take.rate,
            channels: take.channels,
        };
        (std::sync::Arc::clone(&take.sink), chunk)
    };
    sink(chunk);
}

fn heard(take: &Shared, message: &JsValue) {
    if message.is_null() {
        let done = take.borrow_mut().flushed.take();
        if let Some(done) = done {
            let _ = done.send(());
        }
        return;
    }
    let data = {
        let mut take = take.borrow_mut();
        if take.paused || take.closed {
            return;
        }
        let samples = Float32Array::new(message).to_vec();
        let (rate, channels) = (take.source_rate, take.channels);
        take.pipeline.process(&samples, rate, channels)
    };
    deliver(take, data);
}

fn halt(take: &Shared, recorder: Option<&MediaRecorder>, event: BackendEvent) {
    let events = {
        let mut take = take.borrow_mut();
        if take.closed {
            return;
        }
        match &event {
            BackendEvent::Failed(error) => {
                if take.failure.is_some() {
                    return;
                }
                take.failure = Some(error.clone());
            }
            _ if take.paused => return,
            _ => {}
        }
        take.paused = true;
        std::sync::Arc::clone(&take.events)
    };
    if let Some(recorder) = recorder
        && recorder.state() == RecordingState::Recording
    {
        let _ = recorder.pause();
    }
    events(event);
}

struct Graph {
    stream: MediaStream,
    context: Option<AudioContext>,
    port: Option<MessagePort>,
    node: Option<AudioWorkletNode>,
    source: Option<AudioNode>,
    recorder: Option<MediaRecorder>,
    parts: Array,
    on_samples: Option<Closure<dyn FnMut(MessageEvent)>>,
    on_data: Option<Closure<dyn FnMut(BlobEvent)>>,
    on_ended: Option<Closure<dyn FnMut()>>,
    on_state: Option<Closure<dyn FnMut()>>,
}

impl Drop for Graph {
    fn drop(&mut self) {
        if let Some(recorder) = &self.recorder {
            recorder.set_ondataavailable(None);
            recorder.set_onstop(None);
            if recorder.state() != RecordingState::Inactive {
                let _ = recorder.stop();
            }
        }
        if let Some(port) = &self.port {
            port.set_onmessage(None);
        }
        if let Some(source) = &self.source {
            let _ = source.disconnect();
        }
        if let Some(node) = &self.node {
            let _ = node.disconnect();
        }
        stop_tracks(&self.stream);
        if let Some(context) = &self.context {
            context.set_onstatechange(None);
            let _ = context.close();
        }
    }
}

struct Active {
    take: Shared,
    graph: Graph,
    file: bool,
}

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
    static TICKET: Cell<u64> = const { Cell::new(0) };
}

fn next_ticket() -> u64 {
    TICKET.with(|ticket| {
        ticket.set(ticket.get() + 1);
        ticket.get()
    })
}

fn busy() -> bool {
    ACTIVE.with(|active| active.borrow().is_some())
}

async fn load_worklet(context: &AudioContext) -> Result<(), RecorderError> {
    let parts = Array::of1(&JsValue::from_str(WORKLET));
    let kind = BlobPropertyBag::new();
    kind.set_type("text/javascript");
    let blob =
        Blob::new_with_str_sequence_and_options(&parts, &kind).map_err(|error| failure(&error))?;
    let url = Url::create_object_url_with_blob(&blob).map_err(|error| failure(&error))?;
    let added = context
        .audio_worklet()
        .and_then(|worklet| worklet.add_module(&url));
    let loaded = match added {
        Ok(added) => bounded(&added, LOAD_WINDOW).await,
        Err(error) => Err(error),
    };
    let _ = Url::revoke_object_url(&url);
    loaded.map(drop).map_err(|error| failure(&error))
}

fn connect(graph: &mut Graph, take: &Shared, channels: u16) -> Result<(), JsValue> {
    let Some(context) = graph.context.clone() else {
        return Err(JsValue::NULL);
    };
    let options = AudioWorkletNodeOptions::new();
    options.set_number_of_inputs(1);
    options.set_number_of_outputs(0);
    options.set_channel_count(u32::from(channels));
    options.set_channel_count_mode(ChannelCountMode::Explicit);
    let node = AudioWorkletNode::new_with_options(&context, PROCESSOR, &options)?;
    let port = node.port()?;
    let heard_by = Rc::clone(take);
    let on_samples = Closure::<dyn FnMut(MessageEvent)>::new(move |message: MessageEvent| {
        heard(&heard_by, &message.data());
    });
    port.set_onmessage(Some(on_samples.as_ref().unchecked_ref()));
    graph.on_samples = Some(on_samples);
    graph.port = Some(port);
    let source: AudioNode = context.create_media_stream_source(&graph.stream)?.into();
    source.connect_with_audio_node(&node)?;
    graph.source = Some(source);
    graph.node = Some(node);
    Ok(())
}

fn watch(graph: &mut Graph, take: &Shared) {
    let (ended, recorder) = (Rc::clone(take), graph.recorder.clone());
    let on_ended = Closure::<dyn FnMut()>::new(move || {
        halt(
            &ended,
            recorder.as_ref(),
            BackendEvent::Failed(refused(ErrorKind::NotAvailable)),
        );
    });
    for track in graph.stream.get_audio_tracks().iter() {
        if let Ok(track) = track.dyn_into::<MediaStreamTrack>() {
            track.set_onended(Some(on_ended.as_ref().unchecked_ref()));
        }
    }
    graph.on_ended = Some(on_ended);
    let Some(context) = graph.context.clone() else {
        return;
    };
    let (changed, recorder) = (Rc::clone(take), graph.recorder.clone());
    let watched = context.clone();
    let on_state = Closure::<dyn FnMut()>::new(move || {
        let state = watched.state();
        if state != AudioContextState::Running && state != AudioContextState::Closed {
            halt(&changed, recorder.as_ref(), BackendEvent::Interrupted);
        }
    });
    context.set_onstatechange(Some(on_state.as_ref().unchecked_ref()));
    graph.on_state = Some(on_state);
}

fn media_recorder(graph: &mut Graph, mime: &str, bit_rate: u32) -> Result<(), JsValue> {
    let options = MediaRecorderOptions::new();
    options.set_mime_type(mime);
    options.set_audio_bits_per_second(bit_rate);
    let recorder =
        MediaRecorder::new_with_media_stream_and_media_recorder_options(&graph.stream, &options)?;
    let parts = graph.parts.clone();
    let on_data = Closure::<dyn FnMut(BlobEvent)>::new(move |event: BlobEvent| {
        if let Some(data) = event.data() {
            parts.push(&data);
        }
    });
    recorder.set_ondataavailable(Some(on_data.as_ref().unchecked_ref()));
    graph.on_data = Some(on_data);
    recorder.start_with_time_slice(SLICE)?;
    graph.recorder = Some(recorder);
    Ok(())
}

async fn open(
    config: &RecordConfig,
    sink: ChunkSink,
    events: EventSink,
) -> Result<(), RecorderError> {
    if busy() {
        return Err(refused(ErrorKind::InProgress));
    }
    let ticket = next_ticket();
    let file = matches!(config.output, Output::File { .. });
    let pcm = is_pcm(config.encoder);
    let mime = if file && !pcm {
        Some(mime_type(config.encoder).ok_or_else(|| refused(ErrorKind::FormatNotSupported))?)
    } else {
        None
    };
    let stream = user_media(config.device_id.as_deref(), config.channels).await?;
    let mut graph = Graph {
        stream,
        context: None,
        port: None,
        node: None,
        source: None,
        recorder: None,
        parts: Array::new(),
        on_samples: None,
        on_data: None,
        on_ended: None,
        on_state: None,
    };
    let context = AudioContext::new().map_err(|error| failure(&error))?;
    graph.context = Some(context.clone());
    load_worklet(&context).await?;
    let resumed = context.resume().map_err(|error| failure(&error))?;
    bounded(&resumed, RESUME_WINDOW)
        .await
        .map_err(|_| refused(ErrorKind::NotAvailable))?;
    let take = Rc::new(RefCell::new(Take {
        pipeline: Pipeline::new(config.sample_rate, config.channels),
        rate: config.sample_rate,
        channels: config.channels,
        source_rate: context.sample_rate().round() as u32,
        paused: false,
        closed: false,
        frames: 0,
        samples: (file && pcm).then(Vec::new),
        failure: None,
        sink,
        events,
        flushed: None,
    }));
    connect(&mut graph, &take, config.channels).map_err(|error| failure(&error))?;
    if let Some(mime) = mime {
        media_recorder(&mut graph, mime, config.bit_rate).map_err(|error| failure(&error))?;
    }
    watch(&mut graph, &take);
    if TICKET.with(Cell::get) != ticket || busy() {
        return Err(refused(ErrorKind::Cancelled));
    }
    ACTIVE.with(|active| *active.borrow_mut() = Some(Active { take, graph, file }));
    Ok(())
}

fn set_paused(paused: bool) -> Result<(), RecorderError> {
    ACTIVE.with(|active| {
        let active = active.borrow();
        let Some(active) = active.as_ref() else {
            return Err(refused(ErrorKind::InvalidState));
        };
        if let Some(error) = &active.take.borrow().failure {
            return Err(error.clone());
        }
        if let Some(recorder) = &active.graph.recorder {
            let changed = match (paused, recorder.state()) {
                (true, RecordingState::Recording) => recorder.pause(),
                (false, RecordingState::Paused) => recorder.resume(),
                _ => Ok(()),
            };
            changed.map_err(|error| failure(&error))?;
        }
        if !paused && let Some(context) = &active.graph.context {
            let _ = context.resume();
        }
        active.take.borrow_mut().paused = paused;
        Ok(())
    })
}

async fn flush(active: &Active) {
    let Some(port) = &active.graph.port else {
        return;
    };
    let (done, flushed) = oneshot::channel();
    active.take.borrow_mut().flushed = Some(done);
    if port.post_message(&JsValue::TRUE).is_err() {
        return;
    }
    let waited = Promise::new(&mut |resolve: Function, _| {
        if let Some(window) = web_sys::window() {
            let _ = window
                .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, FLUSH_WINDOW);
        }
    });
    let mut flushed = std::pin::pin!(flushed);
    let mut waited = std::pin::pin!(JsFuture::from(waited));
    std::future::poll_fn(|cx| {
        if std::future::Future::poll(flushed.as_mut(), cx).is_ready() {
            return std::task::Poll::Ready(());
        }
        std::future::Future::poll(waited.as_mut(), cx).map(drop)
    })
    .await;
}

fn object_url(blob: Result<Blob, JsValue>) -> Result<String, RecorderError> {
    blob.and_then(|blob| Url::create_object_url_with_blob(&blob))
        .map_err(|error| failure(&error))
}

async fn compressed(graph: &Graph, recorder: &MediaRecorder) -> Result<String, RecorderError> {
    if recorder.state() != RecordingState::Inactive {
        let mut asked = Ok(());
        let stopped = Promise::new(&mut |resolve: Function, _| {
            recorder.set_onstop(Some(&resolve));
            asked = recorder.stop();
        });
        asked.map_err(|error| failure(&error))?;
        bounded(&stopped, STOP_WINDOW)
            .await
            .map_err(|_| refused(ErrorKind::Backend))?;
    }
    let kind = BlobPropertyBag::new();
    kind.set_type(&recorder.mime_type());
    object_url(Blob::new_with_blob_sequence_and_options(
        &graph.parts,
        &kind,
    ))
}

fn wave(rate: u32, channels: u16, samples: &[i16]) -> Result<String, RecorderError> {
    let length = u32::try_from(samples.len() * 2).map_err(|_| refused(ErrorKind::Backend))?;
    let mut data = wav::header(rate, channels, length).to_vec();
    data.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    let parts = Array::of1(&Uint8Array::from(data.as_slice()));
    let kind = BlobPropertyBag::new();
    kind.set_type("audio/wav");
    object_url(Blob::new_with_u8_array_sequence_and_options(&parts, &kind))
}

async fn finish(active: Active) -> Result<StoppedRecording, RecorderError> {
    if active.take.borrow().failure.is_none() {
        flush(&active).await;
    }
    let tail = active.take.borrow_mut().pipeline.tail();
    deliver(&active.take, tail);
    let (samples, rate, channels, frames, lost) = {
        let mut take = active.take.borrow_mut();
        take.closed = true;
        let lost = take.failure.is_some();
        (
            take.samples.take(),
            take.rate,
            take.channels,
            take.frames,
            lost,
        )
    };
    let path = match (&active.graph.recorder, samples) {
        (Some(recorder), _) => Some(compressed(&active.graph, recorder).await?),
        (None, Some(samples)) => Some(wave(rate, channels, &samples)?),
        (None, None) => None,
    };
    if unheard(lost, frames, rate) {
        return Err(refused(ErrorKind::Backend));
    }
    let rate = u64::from(rate.max(1));
    Ok(StoppedRecording {
        path,
        duration_ms: Some((frames * 1000 + rate / 2) / rate),
    })
}

fn discard() -> Result<(), RecorderError> {
    next_ticket();
    let Some(active) = ACTIVE.with(|active| active.borrow_mut().take()) else {
        return Err(refused(ErrorKind::InvalidState));
    };
    active.take.borrow_mut().closed = true;
    drop(active);
    Ok(())
}

pub(crate) struct WebBackend;

impl Backend for WebBackend {
    fn check_permissions(&self) -> BackendFuture<'_, Result<PermissionState, RecorderError>> {
        Box::pin(permission())
    }

    fn request_permissions(&self) -> BackendFuture<'_, Result<PermissionState, RecorderError>> {
        Box::pin(ask())
    }

    fn list_input_devices(&self) -> BackendFuture<'_, Result<Vec<InputDevice>, RecorderError>> {
        Box::pin(devices())
    }

    fn is_encoder_supported(
        &self,
        encoder: Encoder,
    ) -> BackendFuture<'_, Result<bool, RecorderError>> {
        Box::pin(ready(Ok(is_pcm(encoder) || mime_type(encoder).is_some())))
    }

    fn supports<'a>(
        &'a self,
        config: &'a RecordConfig,
    ) -> BackendFuture<'a, Result<bool, RecorderError>> {
        match config.output {
            Output::Stream => Box::pin(ready(Ok(true))),
            Output::File { .. } => self.is_encoder_supported(config.encoder),
        }
    }

    fn start(&self, _config: &RecordConfig, _sink: ChunkSink) -> Result<(), RecorderError> {
        Err(refused(ErrorKind::NotAvailable))
    }

    fn open<'a>(
        &'a self,
        config: &'a RecordConfig,
        sink: ChunkSink,
        events: EventSink,
    ) -> BackendFuture<'a, Result<(), RecorderError>> {
        Box::pin(open(config, sink, events))
    }

    fn pause(&self) -> Result<(), RecorderError> {
        set_paused(true)
    }

    fn resume(&self) -> Result<(), RecorderError> {
        set_paused(false)
    }

    fn amplitude(&self) -> BackendFuture<'_, Result<Amplitude, RecorderError>> {
        let answer = ACTIVE.with(|active| match active.borrow().as_ref() {
            Some(active) => {
                let take = active.take.borrow();
                match &take.failure {
                    Some(error) => Err(error.clone()),
                    None => Ok(take.pipeline.level()),
                }
            }
            None => Err(refused(ErrorKind::InvalidState)),
        });
        Box::pin(ready(answer))
    }

    fn stop(&self) -> BackendFuture<'_, Result<StoppedRecording, RecorderError>> {
        let Some(active) = ACTIVE.with(|active| active.borrow_mut().take()) else {
            return Box::pin(ready(Err(refused(ErrorKind::InvalidState))));
        };
        let lost = {
            let take = active.take.borrow();
            take.failure
                .clone()
                .filter(|_| !active.file && !unheard(true, take.frames, take.rate))
        };
        if let Some(error) = lost {
            ACTIVE.with(|slot| *slot.borrow_mut() = Some(active));
            return Box::pin(ready(Err(error)));
        }
        Box::pin(finish(active))
    }

    fn cancel(&self) -> BackendFuture<'_, Result<(), RecorderError>> {
        Box::pin(ready(discard()))
    }

    fn dispose(&self) -> BackendFuture<'_, Result<(), RecorderError>> {
        let _ = discard();
        Box::pin(ready(Ok(())))
    }
}
