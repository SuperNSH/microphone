use std::{fs::File, io::Write, path::Path};

use jni::{
    Env, JValue, jni_sig, jni_str,
    objects::{JByteArray, JObject, JString},
    refs::Global,
    sys::jint,
};

use super::{java, sdk_int};
use crate::{
    error::{ErrorKind, RecorderError},
    options::{Encoder, RecordConfig},
    take::{Encode, Format, OpenEncoder},
};

const MUXER_MPEG_4: jint = 0;
const MUXER_3GPP: jint = 1;
const MUXER_OGG: jint = 4;
const CONFIGURE_ENCODE: jint = 1;
const FLAG_CODEC_CONFIG: jint = 2;
const FLAG_END_OF_STREAM: jint = 4;
const TRY_AGAIN: jint = -1;
const FORMAT_CHANGED: jint = -2;
const INPUT_WAIT_US: i64 = 10_000;
const BLOCK_BYTES: usize = 4096;
const MOST_WAITS: u32 = 500;
const OPUS_SDK: jint = 29;

const AAC_RATES: [u32; 9] = [
    8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000,
];
const OPUS_RATES: [u32; 5] = [8_000, 12_000, 16_000, 24_000, 48_000];
const AMR_NB_RATES: [u32; 8] = [4750, 5150, 5900, 6700, 7400, 7950, 10_200, 12_200];
const AMR_WB_RATES: [u32; 9] = [
    6600, 8850, 12_650, 14_250, 15_850, 18_250, 19_850, 23_050, 23_850,
];

struct Profile {
    mime: &'static str,
    muxer: Option<jint>,
    rate: u32,
    channels: u16,
    bit_rate: u32,
    aac: Option<jint>,
}

fn at_least(rates: &[u32], wanted: u32) -> u32 {
    rates
        .iter()
        .copied()
        .find(|rate| *rate >= wanted)
        .or_else(|| rates.last().copied())
        .unwrap_or(wanted)
}

fn mode(modes: &[u32], wanted: u32) -> u32 {
    modes
        .iter()
        .copied()
        .min_by_key(|mode| mode.abs_diff(wanted))
        .unwrap_or(wanted)
}

fn profile(encoder: Encoder, rate: u32, channels: u16, bit_rate: u32) -> Option<Profile> {
    let aac = |object: jint, least: u32| Profile {
        mime: "audio/mp4a-latm",
        muxer: Some(MUXER_MPEG_4),
        rate: at_least(&AAC_RATES, rate.max(least)),
        channels,
        bit_rate,
        aac: Some(object),
    };
    let speech = |mime, rate, modes: &[u32]| Profile {
        mime,
        muxer: Some(MUXER_3GPP),
        rate,
        channels: 1,
        bit_rate: mode(modes, bit_rate),
        aac: None,
    };
    Some(match encoder {
        Encoder::AacLc => aac(2, 8_000),
        Encoder::AacHe => aac(5, 32_000),
        Encoder::AacEld => aac(39, 16_000),
        Encoder::AmrNb => speech("audio/3gpp", 8_000, &AMR_NB_RATES),
        Encoder::AmrWb => speech("audio/amr-wb", 16_000, &AMR_WB_RATES),
        Encoder::Opus => Profile {
            mime: "audio/opus",
            muxer: Some(MUXER_OGG),
            rate: at_least(&OPUS_RATES, rate),
            channels,
            bit_rate,
            aac: None,
        },
        Encoder::Flac => Profile {
            mime: "audio/flac",
            muxer: None,
            rate,
            channels,
            bit_rate,
            aac: None,
        },
        _ => return None,
    })
}

fn set_integer(
    env: &mut Env<'_>,
    format: &JObject<'_>,
    key: &str,
    value: jint,
) -> Result<(), RecorderError> {
    let key: JObject<'_> = JString::from_str(env, key)?.into();
    env.call_method(
        format,
        jni_str!("setInteger"),
        jni_sig!("(Ljava/lang/String;I)V"),
        &[JValue::Object(&key), JValue::Int(value)],
    )?;
    Ok(())
}

fn call(env: &mut Env<'_>, object: &JObject<'_>, name: &jni::strings::JNIStr) {
    env.exception_clear();
    if env.call_method(object, name, jni_sig!("()V"), &[]).is_err() {
        env.exception_clear();
    }
}

fn configured<'local>(
    env: &mut Env<'local>,
    profile: &Profile,
) -> Result<JObject<'local>, RecorderError> {
    if profile.muxer == Some(MUXER_OGG) && sdk_int(env)? < OPUS_SDK {
        return Err(RecorderError::new(ErrorKind::FormatNotSupported));
    }
    let mime: JObject<'_> = JString::from_str(env, profile.mime)?.into();
    let format = env
        .call_static_method(
            jni_str!("android/media/MediaFormat"),
            jni_str!("createAudioFormat"),
            jni_sig!("(Ljava/lang/String;II)Landroid/media/MediaFormat;"),
            &[
                JValue::Object(&mime),
                JValue::Int(profile.rate as jint),
                JValue::Int(jint::from(profile.channels)),
            ],
        )?
        .l()?;
    set_integer(env, &format, "bitrate", profile.bit_rate as jint)?;
    set_integer(env, &format, "max-input-size", 2 * BLOCK_BYTES as jint)?;
    if let Some(object) = profile.aac {
        set_integer(env, &format, "aac-profile", object)?;
    }
    let codec = env
        .call_static_method(
            jni_str!("android/media/MediaCodec"),
            jni_str!("createEncoderByType"),
            jni_sig!("(Ljava/lang/String;)Landroid/media/MediaCodec;"),
            &[JValue::Object(&mime)],
        )?
        .l()?;
    let none = JObject::null();
    let answer = env.call_method(
        &codec,
        jni_str!("configure"),
        jni_sig!(
            "(Landroid/media/MediaFormat;Landroid/view/Surface;Landroid/media/MediaCrypto;I)V"
        ),
        &[
            JValue::Object(&format),
            JValue::Object(&none),
            JValue::Object(&none),
            JValue::Int(CONFIGURE_ENCODE),
        ],
    );
    if let Err(error) = answer {
        call(env, &codec, jni_str!("release"));
        return Err(error.into());
    }
    Ok(codec)
}

pub(super) fn supported(encoder: Encoder) -> bool {
    let Some(profile) = profile(encoder, 44_100, 1, 64_000) else {
        return false;
    };
    java(|env| {
        let codec = configured(env, &profile)?;
        call(env, &codec, jni_str!("release"));
        Ok(())
    })
    .is_ok()
}

enum Sink {
    Muxer {
        muxer: Global<JObject<'static>>,
        track: Option<jint>,
    },
    Raw {
        file: File,
        header: Vec<u8>,
        begun: bool,
    },
}

struct MediaEncoder {
    codec: Global<JObject<'static>>,
    info: Global<JObject<'static>>,
    sink: Sink,
    rate: u64,
    channels: usize,
    frames: u64,
}

fn bytes_of(
    env: &mut Env<'_>,
    buffer: &JObject<'_>,
    length: usize,
) -> Result<Vec<u8>, RecorderError> {
    let array = JByteArray::new(env, length)?;
    env.call_method(
        buffer,
        jni_str!("get"),
        jni_sig!("([B)Ljava/nio/ByteBuffer;"),
        &[JValue::Object(array.as_ref())],
    )?;
    Ok(env.convert_byte_array(&array)?)
}

fn codec_header(env: &mut Env<'_>, format: &JObject<'_>) -> Result<Vec<u8>, RecorderError> {
    let key: JObject<'_> = JString::from_str(env, "csd-0")?.into();
    let buffer = env
        .call_method(
            format,
            jni_str!("getByteBuffer"),
            jni_sig!("(Ljava/lang/String;)Ljava/nio/ByteBuffer;"),
            &[JValue::Object(&key)],
        )?
        .l()?;
    if buffer.is_null() {
        return Ok(Vec::new());
    }
    let copy = env
        .call_method(
            &buffer,
            jni_str!("duplicate"),
            jni_sig!("()Ljava/nio/ByteBuffer;"),
            &[],
        )?
        .l()?;
    let length = env
        .call_method(&copy, jni_str!("remaining"), jni_sig!("()I"), &[])?
        .i()?;
    bytes_of(env, &copy, length.max(0) as usize)
}

impl MediaEncoder {
    fn create(env: &mut Env<'_>, path: &Path, profile: &Profile) -> Result<Self, RecorderError> {
        let sink = match profile.muxer {
            Some(kind) => {
                let path: JObject<'_> = JString::from_str(env, &path.to_string_lossy())?.into();
                let muxer = env.new_object(
                    jni_str!("android/media/MediaMuxer"),
                    jni_sig!("(Ljava/lang/String;I)V"),
                    &[JValue::Object(&path), JValue::Int(kind)],
                )?;
                Sink::Muxer {
                    muxer: env.new_global_ref(muxer)?,
                    track: None,
                }
            }
            None => Sink::Raw {
                file: File::create(path).map_err(RecorderError::from_io)?,
                header: Vec::new(),
                begun: false,
            },
        };
        let codec = configured(env, profile)?;
        env.call_method(&codec, jni_str!("start"), jni_sig!("()V"), &[])?;
        let info = env.new_object(
            jni_str!("android/media/MediaCodec$BufferInfo"),
            jni_sig!("()V"),
            &[],
        )?;
        Ok(Self {
            codec: env.new_global_ref(codec)?,
            info: env.new_global_ref(info)?,
            sink,
            rate: u64::from(profile.rate.max(1)),
            channels: usize::from(profile.channels.max(1)),
            frames: 0,
        })
    }

    fn queue(
        &mut self,
        env: &mut Env<'_>,
        data: &[u8],
        flags: jint,
    ) -> Result<bool, RecorderError> {
        let index = env
            .call_method(
                &*self.codec,
                jni_str!("dequeueInputBuffer"),
                jni_sig!("(J)I"),
                &[JValue::Long(INPUT_WAIT_US)],
            )?
            .i()?;
        if index < 0 {
            return Ok(false);
        }
        if !data.is_empty() {
            let buffer = env
                .call_method(
                    &*self.codec,
                    jni_str!("getInputBuffer"),
                    jni_sig!("(I)Ljava/nio/ByteBuffer;"),
                    &[JValue::Int(index)],
                )?
                .l()?;
            let array = env.byte_array_from_slice(data)?;
            env.call_method(
                &buffer,
                jni_str!("put"),
                jni_sig!("([B)Ljava/nio/ByteBuffer;"),
                &[JValue::Object(array.as_ref())],
            )?;
        }
        let micros = self.frames * 1_000_000 / self.rate;
        env.call_method(
            &*self.codec,
            jni_str!("queueInputBuffer"),
            jni_sig!("(IIIJI)V"),
            &[
                JValue::Int(index),
                JValue::Int(0),
                JValue::Int(data.len() as jint),
                JValue::Long(micros as i64),
                JValue::Int(flags),
            ],
        )?;
        self.frames += (data.len() / (2 * self.channels)) as u64;
        Ok(true)
    }

    fn field(&self, env: &mut Env<'_>, name: &jni::strings::JNIStr) -> Result<jint, RecorderError> {
        Ok(env.get_field(&*self.info, name, jni_sig!("I"))?.i()?)
    }

    fn drain_one(&mut self, env: &mut Env<'_>, wait_us: i64) -> Result<Drained, RecorderError> {
        let index = env
            .call_method(
                &*self.codec,
                jni_str!("dequeueOutputBuffer"),
                jni_sig!("(Landroid/media/MediaCodec$BufferInfo;J)I"),
                &[JValue::Object(&self.info), JValue::Long(wait_us)],
            )?
            .i()?;
        if index == TRY_AGAIN {
            return Ok(Drained::Empty);
        }
        if index == FORMAT_CHANGED {
            let format = env
                .call_method(
                    &*self.codec,
                    jni_str!("getOutputFormat"),
                    jni_sig!("()Landroid/media/MediaFormat;"),
                    &[],
                )?
                .l()?;
            match &mut self.sink {
                Sink::Muxer { muxer, track } => {
                    let added = env
                        .call_method(
                            &**muxer,
                            jni_str!("addTrack"),
                            jni_sig!("(Landroid/media/MediaFormat;)I"),
                            &[JValue::Object(&format)],
                        )?
                        .i()?;
                    env.call_method(&**muxer, jni_str!("start"), jni_sig!("()V"), &[])?;
                    *track = Some(added);
                }
                Sink::Raw { header, .. } => *header = codec_header(env, &format)?,
            }
            return Ok(Drained::More);
        }
        if index < 0 {
            return Ok(Drained::More);
        }
        let flags = self.field(env, jni_str!("flags"))?;
        let size = self.field(env, jni_str!("size"))?;
        if size > 0 {
            let buffer = env
                .call_method(
                    &*self.codec,
                    jni_str!("getOutputBuffer"),
                    jni_sig!("(I)Ljava/nio/ByteBuffer;"),
                    &[JValue::Int(index)],
                )?
                .l()?;
            match &mut self.sink {
                Sink::Muxer { muxer, track } => {
                    if let Some(track) = *track
                        && flags & FLAG_CODEC_CONFIG == 0
                    {
                        env.call_method(
                            &**muxer,
                            jni_str!("writeSampleData"),
                            jni_sig!(
                                "(ILjava/nio/ByteBuffer;Landroid/media/MediaCodec$BufferInfo;)V"
                            ),
                            &[
                                JValue::Int(track),
                                JValue::Object(&buffer),
                                JValue::Object(&self.info),
                            ],
                        )?;
                    }
                }
                Sink::Raw {
                    file,
                    header,
                    begun,
                } => {
                    let data = bytes_of(env, &buffer, size as usize)?;
                    if !*begun && !data.starts_with(b"fLaC") {
                        file.write_all(header).map_err(RecorderError::from_io)?;
                    }
                    *begun = true;
                    file.write_all(&data).map_err(RecorderError::from_io)?;
                }
            }
        }
        env.call_method(
            &*self.codec,
            jni_str!("releaseOutputBuffer"),
            jni_sig!("(IZ)V"),
            &[JValue::Int(index), JValue::Bool(false)],
        )?;
        Ok(if flags & FLAG_END_OF_STREAM != 0 {
            Drained::End
        } else {
            Drained::More
        })
    }

    fn drain(&mut self, env: &mut Env<'_>) -> Result<bool, RecorderError> {
        loop {
            match env.with_local_frame(8, |env| self.drain_one(env, 0))? {
                Drained::More => {}
                Drained::Empty => return Ok(false),
                Drained::End => return Ok(true),
            }
        }
    }

    fn feed(&mut self, env: &mut Env<'_>, data: &[u8], flags: jint) -> Result<(), RecorderError> {
        for _ in 0..MOST_WAITS {
            if env.with_local_frame(8, |env| self.queue(env, data, flags))? {
                return Ok(());
            }
            self.drain(env)?;
        }
        Err(RecorderError::new(ErrorKind::Backend))
    }

    fn close(&mut self, env: &mut Env<'_>) -> Result<(), RecorderError> {
        self.feed(env, &[], FLAG_END_OF_STREAM)?;
        for _ in 0..MOST_WAITS {
            match env.with_local_frame(8, |env| self.drain_one(env, INPUT_WAIT_US))? {
                Drained::End => {
                    return match &mut self.sink {
                        Sink::Muxer { muxer, track } => {
                            if track.is_none() {
                                return Err(RecorderError::new(ErrorKind::Backend));
                            }
                            env.call_method(&**muxer, jni_str!("stop"), jni_sig!("()V"), &[])?;
                            Ok(())
                        }
                        Sink::Raw { file, .. } => file.sync_all().map_err(RecorderError::from_io),
                    };
                }
                Drained::More | Drained::Empty => {}
            }
        }
        Err(RecorderError::new(ErrorKind::Backend))
    }
}

enum Drained {
    More,
    Empty,
    End,
}

impl Drop for MediaEncoder {
    fn drop(&mut self) {
        let _ = java(|env| {
            call(env, &self.codec, jni_str!("stop"));
            call(env, &self.codec, jni_str!("release"));
            if let Sink::Muxer { muxer, .. } = &self.sink {
                call(env, muxer, jni_str!("release"));
            }
            Ok(())
        });
    }
}

impl Encode for MediaEncoder {
    fn write(&mut self, samples: &[i16]) -> Result<(), RecorderError> {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let block = BLOCK_BYTES - BLOCK_BYTES % (2 * self.channels);
        java(|env| {
            for part in data.chunks(block) {
                self.feed(env, part, 0)?;
                self.drain(env)?;
            }
            Ok(())
        })
    }

    fn finish(mut self: Box<Self>) -> Result<(), RecorderError> {
        java(|env| self.close(env))
    }
}

pub(super) fn encoder(config: &RecordConfig) -> Result<OpenEncoder, RecorderError> {
    let profile = profile(
        config.encoder,
        config.sample_rate,
        config.channels,
        config.bit_rate,
    )
    .filter(|_| supported(config.encoder))
    .ok_or_else(|| RecorderError::new(ErrorKind::FormatNotSupported))?;
    Ok(Box::new(move |path| {
        let format = Format {
            rate: profile.rate,
            channels: profile.channels,
        };
        let encoder = java(|env| MediaEncoder::create(env, &path, &profile))?;
        Ok((Box::new(encoder) as Box<dyn Encode>, format))
    }))
}
