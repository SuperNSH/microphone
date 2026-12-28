use std::{path::PathBuf, ptr, thread};

use windows::{
    Win32::{
        Media::MediaFoundation::{
            IMFActivate, IMFAttributes, IMFMediaType, IMFSinkWriter,
            MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
            MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
            MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_TRANSCODE_CONTAINERTYPE, MF_VERSION,
            MFAudioFormat_AAC, MFAudioFormat_FLAC, MFAudioFormat_PCM, MFCreateAttributes,
            MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL,
            MFMediaType_Audio, MFSTARTUP_FULL, MFShutdown, MFStartup, MFT_CATEGORY_AUDIO_ENCODER,
            MFT_ENUM_FLAG_ALL, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFTranscodeContainerType_FLAC,
            MFTranscodeContainerType_MPEG4,
        },
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    },
    core::{GUID, HSTRING},
};

use crate::{
    error::{ErrorKind, RecorderError},
    options::{Encoder, RecordConfig},
    take::{Encode, Format, OpenEncoder},
};

const AAC_BYTES_PER_SECOND: [u32; 4] = [12_000, 16_000, 20_000, 24_000];
const TICKS_PER_SECOND: u64 = 10_000_000;

fn failed(error: windows::core::Error) -> RecorderError {
    RecorderError::new(ErrorKind::Backend).with_status(i64::from(error.code().0))
}

struct Runtime;

impl Runtime {
    fn start() -> Result<Self, RecorderError> {
        // SAFETY: paired with CoUninitialize and MFShutdown in drop on the same thread.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(failed)?;
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                CoUninitialize();
                return Err(failed(error));
            }
        }
        Ok(Self)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: this thread initialised both in start.
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

fn subtype(encoder: Encoder) -> Option<GUID> {
    match encoder {
        Encoder::AacLc => Some(MFAudioFormat_AAC),
        Encoder::Flac => Some(MFAudioFormat_FLAC),
        _ => None,
    }
}

fn has_encoder(subtype: GUID) -> Result<bool, RecorderError> {
    let _runtime = Runtime::start()?;
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Audio,
        guidSubtype: subtype,
    };
    let mut found: *mut Option<IMFActivate> = ptr::null_mut();
    let mut count = 0;
    // SAFETY: the out pointers are valid, and the returned array is released below.
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_AUDIO_ENCODER,
            MFT_ENUM_FLAG_ALL,
            None,
            Some(&output),
            &mut found,
            &mut count,
        )
        .map_err(failed)?;
        if !found.is_null() {
            for index in 0..count as usize {
                drop(ptr::read(found.add(index)));
            }
            CoTaskMemFree(Some(found.cast()));
        }
    }
    Ok(count > 0)
}

pub(super) fn supported(encoder: Encoder) -> bool {
    let Some(subtype) = subtype(encoder) else {
        return false;
    };
    thread::spawn(move || has_encoder(subtype).unwrap_or(false))
        .join()
        .unwrap_or(false)
}

fn codec_rate(encoder: Encoder, rate: u32) -> u32 {
    match encoder {
        Encoder::AacLc if rate == 44_100 || rate == 48_000 => rate,
        Encoder::AacLc if rate % 11_025 == 0 => 44_100,
        Encoder::AacLc => 48_000,
        _ => rate,
    }
}

fn media_type(
    subtype: GUID,
    rate: u32,
    channels: u16,
    bytes_per_second: Option<u32>,
) -> Result<IMFMediaType, RecorderError> {
    let block = u32::from(channels) * 2;
    // SAFETY: plain attribute setters on a media type this function owns.
    unsafe {
        let kind = MFCreateMediaType().map_err(failed)?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .and_then(|()| kind.SetGUID(&MF_MT_SUBTYPE, &subtype))
            .and_then(|()| kind.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate))
            .and_then(|()| kind.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(channels)))
            .and_then(|()| kind.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16))
            .map_err(failed)?;
        if subtype == MFAudioFormat_PCM {
            kind.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block)
                .and_then(|()| kind.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * block))
                .map_err(failed)?;
        }
        if let Some(bytes) = bytes_per_second {
            kind.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes)
                .map_err(failed)?;
        }
        Ok(kind)
    }
}

struct SinkFile {
    writer: IMFSinkWriter,
    stream: u32,
    rate: u32,
    channels: u16,
    frames: u64,
    _runtime: Runtime,
}

impl SinkFile {
    fn create(path: PathBuf, config: &RecordConfig, rate: u32) -> Result<Self, RecorderError> {
        let runtime = Runtime::start()?;
        let channels = config.channels;
        let (container, codec, bytes) = match config.encoder {
            Encoder::AacLc => {
                let wanted = config.bit_rate / 8;
                let bytes = AAC_BYTES_PER_SECOND
                    .into_iter()
                    .min_by_key(|bytes| bytes.abs_diff(wanted))
                    .unwrap_or(16_000);
                (
                    MFTranscodeContainerType_MPEG4,
                    MFAudioFormat_AAC,
                    Some(bytes),
                )
            }
            Encoder::Flac => (MFTranscodeContainerType_FLAC, MFAudioFormat_FLAC, None),
            _ => return Err(RecorderError::new(ErrorKind::FormatNotSupported)),
        };
        let output = media_type(codec, rate, channels, bytes)?;
        let input = media_type(MFAudioFormat_PCM, rate, channels, None)?;
        let mut attributes: Option<IMFAttributes> = None;
        // SAFETY: the pointers outlive each call, and the writer owns what it is given.
        let (writer, stream) = unsafe {
            MFCreateAttributes(&mut attributes, 1).map_err(failed)?;
            let attributes = attributes.ok_or_else(|| RecorderError::new(ErrorKind::Backend))?;
            attributes
                .SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &container)
                .map_err(failed)?;
            let url = HSTRING::from(path.as_path());
            let writer = MFCreateSinkWriterFromURL(&url, None, &attributes).map_err(failed)?;
            let stream = writer.AddStream(&output).map_err(failed)?;
            writer
                .SetInputMediaType(stream, &input, None)
                .and_then(|()| writer.BeginWriting())
                .map_err(failed)?;
            (writer, stream)
        };
        Ok(Self {
            writer,
            stream,
            rate,
            channels,
            frames: 0,
            _runtime: runtime,
        })
    }
}

impl Encode for SinkFile {
    fn write(&mut self, samples: &[i16]) -> Result<(), RecorderError> {
        if samples.is_empty() {
            return Ok(());
        }
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let length = u32::try_from(data.len())
            .map_err(|_| RecorderError::new(ErrorKind::InvalidArgument))?;
        let frames = samples.len() as u64 / u64::from(self.channels.max(1));
        let ticks = |frames: u64| (frames * TICKS_PER_SECOND / u64::from(self.rate)) as i64;
        // SAFETY: the buffer is locked for exactly the length it was created with.
        unsafe {
            let buffer = MFCreateMemoryBuffer(length).map_err(failed)?;
            let mut target = ptr::null_mut();
            buffer.Lock(&mut target, None, None).map_err(failed)?;
            ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
            buffer.Unlock().map_err(failed)?;
            buffer.SetCurrentLength(length).map_err(failed)?;
            let sample = MFCreateSample().map_err(failed)?;
            sample
                .AddBuffer(&buffer)
                .and_then(|()| sample.SetSampleTime(ticks(self.frames)))
                .and_then(|()| sample.SetSampleDuration(ticks(frames)))
                .and_then(|()| self.writer.WriteSample(self.stream, &sample))
                .map_err(failed)?;
        }
        self.frames += frames;
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<(), RecorderError> {
        // SAFETY: called once, on the thread that created the writer.
        unsafe { self.writer.Finalize() }.map_err(failed)
    }
}

pub(super) fn encoder(config: &RecordConfig) -> Result<OpenEncoder, RecorderError> {
    if !supported(config.encoder) {
        return Err(RecorderError::new(ErrorKind::FormatNotSupported));
    }
    let config = config.clone();
    Ok(Box::new(move |path| {
        let rate = codec_rate(config.encoder, config.sample_rate);
        let format = Format {
            rate,
            channels: config.channels,
        };
        let file = SinkFile::create(path, &config, rate)?;
        Ok((Box::new(file) as Box<dyn Encode>, format))
    }))
}
