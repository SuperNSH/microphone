use std::path::PathBuf;

use gstreamer::{self as gst, glib, prelude::*};
use gstreamer_app::AppSrc;

use crate::{
    error::{ErrorKind, RecorderError},
    options::{Encoder, RecordConfig},
    take::{Encode, Format, OpenEncoder},
};

const FINISH: gst::ClockTime = gst::ClockTime::from_seconds(20);

struct Recipe {
    encoders: &'static [&'static str],
    profile: Option<&'static str>,
    muxer: Option<&'static str>,
}

fn recipe(encoder: Encoder) -> Option<Recipe> {
    let (encoders, profile, muxer): (&[&str], _, _) = match encoder {
        Encoder::AacLc => (
            &["fdkaacenc", "voaacenc", "avenc_aac"],
            Some("audio/mpeg,profile=lc"),
            Some("mp4mux"),
        ),
        Encoder::AacHe => (
            &["fdkaacenc"],
            Some("audio/mpeg,profile=he-aac-v1"),
            Some("mp4mux"),
        ),
        Encoder::AmrNb => (&["amrnbenc"], None, Some("3gppmux")),
        Encoder::AmrWb => (&["voamrwbenc"], None, Some("3gppmux")),
        Encoder::Flac => (&["flacenc"], None, None),
        Encoder::Opus => (&["opusenc"], None, Some("oggmux")),
        Encoder::Vorbis => (&["vorbisenc"], None, Some("oggmux")),
        _ => return None,
    };
    Some(Recipe {
        encoders,
        profile,
        muxer,
    })
}

fn exists(name: &str) -> bool {
    gst::ElementFactory::find(name).is_some()
}

fn choose(encoder: Encoder) -> Option<(&'static str, Recipe)> {
    gst::init().ok()?;
    let recipe = recipe(encoder)?;
    if recipe.muxer.is_some_and(|muxer| !exists(muxer)) {
        return None;
    }
    let element = recipe.encoders.iter().copied().find(|name| exists(name))?;
    Some((element, recipe))
}

pub(super) fn supported(encoder: Encoder) -> bool {
    choose(encoder).is_some()
}

pub(super) fn missing(_encoder: Encoder) -> Option<RecorderError> {
    None
}

struct Pipeline {
    pipeline: gst::Pipeline,
    source: AppSrc,
    bus: gst::Bus,
    rate: u64,
    channels: u64,
    frames: u64,
}

fn broken<E>(_: E) -> RecorderError {
    RecorderError::new(ErrorKind::Backend)
}

fn amr_mode(encoder: Encoder, bit_rate: u32) -> Option<i32> {
    let modes: &[u32] = match encoder {
        Encoder::AmrNb => &[4750, 5150, 5900, 6700, 7400, 7950, 10200, 12200],
        Encoder::AmrWb => &[6600, 8850, 12650, 14250, 15850, 18250, 19850, 23050, 23850],
        _ => return None,
    };
    let below = modes.iter().filter(|mode| **mode <= bit_rate).count();
    Some(below.saturating_sub(1) as i32)
}

fn set_rate(element: &gst::Element, encoder: Encoder, bit_rate: u32) {
    if let Some(mode) = amr_mode(encoder, bit_rate) {
        if let Some(value) = element
            .find_property("band-mode")
            .and_then(|spec| glib::EnumClass::with_type(spec.value_type()))
            .and_then(|class| class.to_value(mode))
        {
            element.set_property_from_value("band-mode", &value);
        }
        return;
    }
    let Some(spec) = element.find_property("bitrate") else {
        return;
    };
    let wanted = i32::try_from(bit_rate).unwrap_or(i32::MAX);
    if let Some(range) = spec.downcast_ref::<glib::ParamSpecInt>() {
        element.set_property("bitrate", wanted.clamp(range.minimum(), range.maximum()));
    }
}

fn build(path: PathBuf, config: &RecordConfig) -> Result<Pipeline, RecorderError> {
    let (name, recipe) =
        choose(config.encoder).ok_or_else(|| RecorderError::new(ErrorKind::FormatNotSupported))?;
    let caps = gst::Caps::builder("audio/x-raw")
        .field("format", "S16LE")
        .field("layout", "interleaved")
        .field("rate", i32::try_from(config.sample_rate).map_err(broken)?)
        .field("channels", i32::from(config.channels))
        .build();
    let source = AppSrc::builder()
        .caps(&caps)
        .format(gst::Format::Time)
        .build();
    let make = |name: &str| gst::ElementFactory::make(name).build().map_err(broken);
    let encoder = make(name)?;
    set_rate(&encoder, config.encoder, config.bit_rate);
    let sink = make("filesink")?;
    sink.set_property("location", path.to_string_lossy().into_owned());
    let mut chain = vec![
        source.clone().upcast(),
        make("audioconvert")?,
        make("audioresample")?,
        encoder,
    ];
    if let Some(profile) = recipe.profile {
        let filter = make("capsfilter")?;
        let wanted: gst::Caps = profile.parse().map_err(broken)?;
        filter.set_property("caps", wanted);
        chain.push(filter);
    }
    if let Some(muxer) = recipe.muxer {
        chain.push(make(muxer)?);
    }
    chain.push(sink);
    let pipeline = gst::Pipeline::new();
    pipeline.add_many(&chain).map_err(broken)?;
    gst::Element::link_many(&chain).map_err(broken)?;
    let bus = pipeline.bus().ok_or_else(|| broken(()))?;
    if pipeline.set_state(gst::State::Playing).is_err() {
        let _ = pipeline.set_state(gst::State::Null);
        return Err(broken(()));
    }
    Ok(Pipeline {
        pipeline,
        source,
        bus,
        rate: u64::from(config.sample_rate),
        channels: u64::from(config.channels),
        frames: 0,
    })
}

impl Encode for Pipeline {
    fn write(&mut self, samples: &[i16]) -> Result<(), RecorderError> {
        if self.bus.pop_filtered(&[gst::MessageType::Error]).is_some() {
            return Err(broken(()));
        }
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let frames = samples.len() as u64 / self.channels.max(1);
        let at =
            |frames: u64| gst::ClockTime::from_nseconds(frames * 1_000_000_000 / self.rate.max(1));
        let mut buffer = gst::Buffer::from_slice(data);
        if let Some(buffer) = buffer.get_mut() {
            buffer.set_pts(at(self.frames));
            buffer.set_duration(at(frames));
        }
        self.frames += frames;
        self.source.push_buffer(buffer).map(drop).map_err(broken)
    }

    fn finish(self: Box<Self>) -> Result<(), RecorderError> {
        self.source.end_of_stream().map_err(broken)?;
        let message = self
            .bus
            .timed_pop_filtered(FINISH, &[gst::MessageType::Eos, gst::MessageType::Error]);
        match message.map(|message| message.type_()) {
            Some(gst::MessageType::Eos) => Ok(()),
            _ => Err(broken(())),
        }
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

pub(super) fn encoder(config: &RecordConfig) -> Result<OpenEncoder, RecorderError> {
    if !supported(config.encoder) {
        return Err(RecorderError::new(ErrorKind::FormatNotSupported));
    }
    let config = config.clone();
    Ok(Box::new(move |path| {
        let format = Format {
            rate: config.sample_rate,
            channels: config.channels,
        };
        let pipeline = build(path, &config)?;
        Ok((Box::new(pipeline) as Box<dyn Encode>, format))
    }))
}
