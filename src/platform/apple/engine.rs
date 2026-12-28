use std::{
    ptr::NonNull,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Instant,
};

use block2::{Block, RcBlock};
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject, runtime::Bool, sel};
use objc2_avf_audio::{
    AVAudioEngine, AVAudioEngineConfigurationChangeNotification, AVAudioFormat, AVAudioFrameCount,
    AVAudioNode, AVAudioNodeBus, AVAudioPCMBuffer, AVAudioTime,
};
use objc2_foundation::{NSError, NSString};

#[cfg(target_os = "macos")]
use super::hal;
#[cfg(not(target_os = "macos"))]
use super::session;
use crate::{
    error::{ErrorKind, RecorderError},
    options::RecordConfig,
    session::Input,
    take::Take,
    watch::{TICK, Watch},
};

const BUS: AVAudioNodeBus = 0;
const TAP_FRAMES: AVAudioFrameCount = 4096;
const MOST_REBUILDS: u32 = 8;

fn refused(error: &NSError) -> RecorderError {
    RecorderError::new(ErrorKind::Backend).with_status(error.code() as i64)
}

struct Observer(Retained<AnyObject>);

// SAFETY: the token is an opaque handle used only for removeObserver:, from any thread.
unsafe impl Send for Observer {}

fn center() -> Retained<AnyObject> {
    // SAFETY: a class method returning the shared notification center.
    unsafe { msg_send![class!(NSNotificationCenter), defaultCenter] }
}

fn observe(
    name: &NSString,
    object: Option<&AnyObject>,
    act: impl Fn(&AnyObject) + 'static,
) -> Option<Observer> {
    let block = RcBlock::new(move |note: NonNull<AnyObject>| {
        // SAFETY: the center passes a live notification for the duration of the call.
        act(unsafe { note.as_ref() });
    });
    // SAFETY: the center copies the block and hands back a token removeObserver: accepts.
    let token: Option<Retained<AnyObject>> = unsafe {
        msg_send![
            &*center(),
            addObserverForName: name,
            object: object,
            queue: Option::<&AnyObject>::None,
            usingBlock: &*block
        ]
    };
    token.map(Observer)
}

impl Drop for Observer {
    fn drop(&mut self) {
        // SAFETY: the token only ever names this observer.
        unsafe {
            let _: () = msg_send![&*center(), removeObserver: &*self.0];
        }
    }
}

type Tap = Block<dyn Fn(NonNull<AVAudioPCMBuffer>, NonNull<AVAudioTime>)>;

fn tap_block(
    format: &AVAudioFormat,
    take: Arc<Take>,
) -> RcBlock<dyn Fn(NonNull<AVAudioPCMBuffer>, NonNull<AVAudioTime>)> {
    // SAFETY: property reads on a live format.
    let (rate, channels, interleaved) = unsafe {
        (
            format.sampleRate(),
            format.channelCount(),
            format.isInterleaved(),
        )
    };
    let channels = u16::try_from(channels).unwrap_or(u16::MAX);
    RcBlock::new(
        move |buffer: NonNull<AVAudioPCMBuffer>, _when: NonNull<AVAudioTime>| {
            // SAFETY: the engine passes a live buffer for the duration of the call.
            let samples = interleaved_samples(unsafe { buffer.as_ref() }, channels, interleaved);
            take.push(&samples, rate.round() as u32, channels);
        },
    )
}

fn install_tap(
    node: &AVAudioNode,
    format: &AVAudioFormat,
    take: Arc<Take>,
) -> Result<(), RecorderError> {
    let block = tap_block(format, take);
    let with_error = sel!(installTapOnBus:bufferSize:format:error:block:);
    // SAFETY: a plain NSObject query.
    let checked: Bool = unsafe { msg_send![node, respondsToSelector: with_error] };
    if checked.as_bool() {
        install_tap_reporting(node, format, &block)
    } else {
        install_tap_before_27(node, format, &block);
        Ok(())
    }
}

fn install_tap_reporting(
    node: &AVAudioNode,
    format: &AVAudioFormat,
    block: &Tap,
) -> Result<(), RecorderError> {
    let mut error: *mut NSError = std::ptr::null_mut();
    // SAFETY: the selector returns BOOL, and the block matches AVAudioNodeTapBlock.
    let installed: Bool = unsafe {
        msg_send![
            node,
            installTapOnBus: BUS,
            bufferSize: TAP_FRAMES,
            format: format,
            error: &mut error as *mut *mut NSError,
            block: block
        ]
    };
    if installed.as_bool() {
        return Ok(());
    }
    // SAFETY: the engine leaves null or an autoreleased NSError here.
    Err(match unsafe { error.as_ref() } {
        Some(error) => refused(error),
        None => RecorderError::new(ErrorKind::Backend),
    })
}

fn install_tap_before_27(node: &AVAudioNode, format: &AVAudioFormat, block: &Tap) {
    // SAFETY: the selector and block signature match AVAudioNodeTapBlock.
    unsafe {
        let _: () = msg_send![
            node,
            installTapOnBus: BUS,
            bufferSize: TAP_FRAMES,
            format: format,
            block: block
        ];
    }
}

fn interleaved_samples(buffer: &AVAudioPCMBuffer, channels: u16, interleaved: bool) -> Vec<f32> {
    // SAFETY: property reads on a live buffer.
    let (frames, planes, stride) = unsafe {
        (
            buffer.frameLength() as usize,
            buffer.floatChannelData(),
            buffer.stride(),
        )
    };
    let channels = usize::from(channels);
    if frames == 0 || planes.is_null() {
        return Vec::new();
    }
    let mut samples = Vec::with_capacity(frames * channels);
    for frame in 0..frames {
        for channel in 0..channels {
            let (plane, offset) = if interleaved {
                (0, channel)
            } else {
                (channel, 0)
            };
            // SAFETY: the tap format fixes the channel count and stride, so both indexes are in range.
            samples.push(unsafe { *(*planes.add(plane)).as_ptr().add(frame * stride + offset) });
        }
    }
    samples
}

struct Graph {
    engine: Retained<AVAudioEngine>,
    node: Retained<AVAudioNode>,
    _observer: Option<Observer>,
}

// SAFETY: a graph only lives behind the source's lock, which serializes every use.
unsafe impl Send for Graph {}

impl Drop for Graph {
    fn drop(&mut self) {
        // SAFETY: this graph installed the tap on this node.
        unsafe {
            self.node.removeTapOnBus(BUS);
            self.engine.stop();
        }
    }
}

struct State {
    graph: Option<Graph>,
    paused: bool,
    stale: bool,
    closed: bool,
}

struct Source {
    device: Option<String>,
    take: Arc<Take>,
    broken: AtomicBool,
    state: Mutex<State>,
}

impl Source {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn build(self: &Arc<Self>) -> Result<Graph, RecorderError> {
        // SAFETY: a fresh engine and its own input node.
        let (engine, input) = unsafe {
            let engine = AVAudioEngine::new();
            let input = engine.inputNode();
            (engine, input)
        };
        #[cfg(target_os = "macos")]
        if let Some(device) = &self.device {
            hal::select(&input, hal::find(device)?)?;
        }
        let node: Retained<AVAudioNode> = Retained::into_super(Retained::into_super(input));
        // SAFETY: property reads on the live input node.
        let (format, rate, channels) = unsafe {
            let format = node.inputFormatForBus(BUS);
            let (rate, channels) = (format.sampleRate(), format.channelCount());
            (format, rate, channels)
        };
        if channels == 0 || rate <= 0.0 {
            return Err(RecorderError::new(ErrorKind::NotAvailable));
        }
        install_tap(&node, &format, Arc::clone(&self.take))?;
        let mut graph = Graph {
            engine,
            node,
            _observer: None,
        };
        // SAFETY: the engine is configured, with a tap on its input node.
        unsafe { graph.engine.startAndReturnError() }.map_err(|error| refused(&error))?;
        let source = Arc::downgrade(self);
        // SAFETY: an extern constant of the framework.
        let name = unsafe { AVAudioEngineConfigurationChangeNotification };
        let engine: &AnyObject = &graph.engine;
        graph._observer = observe(name, Some(engine), move |_| reconfigure(&source));
        Ok(graph)
    }

    fn rebuild(self: &Arc<Self>, state: &mut State) -> Result<(), RecorderError> {
        state.graph = None;
        state.graph = Some(self.build()?);
        state.stale = false;
        Ok(())
    }
}

fn reconfigure(source: &Weak<Source>) {
    if let Some(source) = source.upgrade() {
        source.broken.store(true, Ordering::Release);
    }
}

fn watch(source: &Weak<Source>) {
    let mut watch = Watch::new(MOST_REBUILDS, Instant::now());
    loop {
        thread::sleep(TICK);
        let Some(source) = source.upgrade() else {
            return;
        };
        let reconfigured = source.broken.swap(false, Ordering::AcqRel);
        let broken = {
            let mut state = source.state();
            if state.closed {
                return;
            }
            if state.paused {
                state.stale |= reconfigured;
                watch.rest(Instant::now());
                continue;
            }
            reconfigured
                && !state
                    .graph
                    .as_ref()
                    // SAFETY: a property read on the live engine.
                    .is_some_and(|graph| unsafe { graph.engine.isRunning() })
        };
        watch.check(&source.take, broken, Instant::now(), || {
            let mut state = source.state();
            if state.closed || state.paused {
                return Ok(());
            }
            #[cfg(not(target_os = "macos"))]
            session::activate(source.device.as_deref())?;
            source.rebuild(&mut state)
        });
    }
}

#[cfg(not(target_os = "macos"))]
fn on_interruption(source: &Weak<Source>, note: &AnyObject) {
    use objc2_avf_audio::{AVAudioSessionInterruptionType, AVAudioSessionInterruptionTypeKey};

    let Some(source) = source.upgrade() else {
        return;
    };
    // SAFETY: an extern constant of the framework.
    let Some(key) = (unsafe { AVAudioSessionInterruptionTypeKey }) else {
        return;
    };
    // SAFETY: the object is an NSNotification whose userInfo maps this key to an NSNumber.
    let kind: usize = unsafe {
        let info: Option<Retained<AnyObject>> = msg_send![note, userInfo];
        let Some(info) = info else {
            return;
        };
        let value: Option<Retained<AnyObject>> = msg_send![&*info, objectForKey: key];
        let Some(value) = value else {
            return;
        };
        msg_send![&*value, unsignedIntegerValue]
    };
    if kind == AVAudioSessionInterruptionType::Began.0 {
        {
            let mut state = source.state();
            state.stale = true;
            state.paused = true;
        }
        source.take.interrupt();
    }
}

struct Capture {
    source: Arc<Source>,
    #[cfg(not(target_os = "macos"))]
    _interruptions: Option<Observer>,
}

impl Input for Capture {
    fn pause(&mut self) -> Result<(), RecorderError> {
        let mut state = self.source.state();
        if let Some(graph) = &state.graph {
            // SAFETY: a call on the live engine.
            unsafe { graph.engine.pause() };
        }
        state.paused = true;
        Ok(())
    }

    fn resume(&mut self) -> Result<(), RecorderError> {
        #[cfg(not(target_os = "macos"))]
        session::activate(self.source.device.as_deref())?;
        let mut state = self.source.state();
        let restarted = !state.stale
            && state
                .graph
                .as_ref()
                // SAFETY: the paused engine still has its tap.
                .is_some_and(|graph| unsafe { graph.engine.startAndReturnError() }.is_ok());
        if !restarted {
            self.source.rebuild(&mut state)?;
        }
        state.paused = false;
        Ok(())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let graph = {
            let mut state = self.source.state();
            state.closed = true;
            state.graph.take()
        };
        drop(graph);
        #[cfg(not(target_os = "macos"))]
        session::deactivate();
    }
}

pub(super) fn open(
    config: &RecordConfig,
    take: Arc<Take>,
) -> Result<Box<dyn Input>, RecorderError> {
    #[cfg(not(target_os = "macos"))]
    if config.background && !session::records_in_background() {
        return Err(RecorderError::new(ErrorKind::NotAvailable));
    }
    let source = Arc::new(Source {
        device: config.device_id.clone(),
        take,
        broken: AtomicBool::new(false),
        state: Mutex::new(State {
            graph: None,
            paused: false,
            stale: false,
            closed: false,
        }),
    });
    #[cfg_attr(target_os = "macos", allow(unused_mut))]
    let mut capture = Capture {
        source: Arc::clone(&source),
        #[cfg(not(target_os = "macos"))]
        _interruptions: None,
    };
    #[cfg(not(target_os = "macos"))]
    {
        session::activate(source.device.as_deref())?;
        // SAFETY: an extern constant of the framework.
        if let Some(name) = unsafe { objc2_avf_audio::AVAudioSessionInterruptionNotification } {
            let weak = Arc::downgrade(&source);
            capture._interruptions = observe(name, None, move |note| on_interruption(&weak, note));
        }
    }
    let graph = capture.source.build()?;
    capture.source.state().graph = Some(graph);
    let watched = Arc::downgrade(&capture.source);
    thread::Builder::new()
        .name("nsh-microphone-watch".to_owned())
        .spawn(move || watch(&watched))
        .map_err(RecorderError::from_io)?;
    Ok(Box::new(capture))
}

#[cfg(test)]
mod tests {
    use objc2_avf_audio::AVAudioMixerNode;

    use super::*;
    use crate::options::Output;

    fn stream_take() -> Arc<Take> {
        Take::new(
            &RecordConfig {
                output: Output::Stream,
                ..RecordConfig::default()
            },
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        )
    }

    fn with_mixer(install: impl FnOnce(&AVAudioNode, &AVAudioFormat)) {
        // SAFETY: an engine with one attached mixer, which needs no microphone.
        let (engine, mixer) = unsafe {
            let engine = AVAudioEngine::new();
            let mixer = AVAudioMixerNode::new();
            engine.attachNode(&mixer);
            (engine, mixer)
        };
        // SAFETY: the mixer is attached to the engine.
        let format = unsafe { mixer.outputFormatForBus(BUS) };
        install(&mixer, &format);
        // SAFETY: the tap was installed on this bus above.
        unsafe {
            mixer.removeTapOnBus(BUS);
            engine.stop();
        }
    }

    #[test]
    fn a_tap_installs_on_a_mixer_node() {
        with_mixer(|node, format| install_tap(node, format, stream_take()).unwrap());
    }

    #[test]
    fn the_tap_of_systems_before_27_installs() {
        with_mixer(|node, format| {
            install_tap_before_27(node, format, &tap_block(format, stream_take()));
        });
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn an_interruption_leaves_the_source_paused() {
        use objc2_avf_audio::{AVAudioSessionInterruptionType, AVAudioSessionInterruptionTypeKey};

        let source = Arc::new(Source {
            device: None,
            take: stream_take(),
            broken: AtomicBool::new(false),
            state: Mutex::new(State {
                graph: None,
                paused: false,
                stale: false,
                closed: false,
            }),
        });
        // SAFETY: an extern constant of the framework.
        let key = unsafe { AVAudioSessionInterruptionTypeKey }.unwrap();
        let name = NSString::from_str("nsh-microphone-test");
        // SAFETY: class methods that build a number, a dictionary and a notification.
        let note: Retained<AnyObject> = unsafe {
            let began: Retained<AnyObject> = msg_send![
                class!(NSNumber),
                numberWithUnsignedInteger: AVAudioSessionInterruptionType::Began.0
            ];
            let info: Retained<AnyObject> =
                msg_send![class!(NSDictionary), dictionaryWithObject: &*began, forKey: key];
            msg_send![
                class!(NSNotification),
                notificationWithName: &*name,
                object: Option::<&AnyObject>::None,
                userInfo: &*info
            ]
        };
        on_interruption(&Arc::downgrade(&source), &note);
        let state = source.state();
        assert!(state.paused && state.stale);
    }
}
