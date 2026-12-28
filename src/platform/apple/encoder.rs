use std::{ffi::c_void, mem, path::Path, ptr};

use objc2::rc::Retained;
use objc2_foundation::{NSString, NSURL};

use crate::{
    error::{ErrorKind, RecorderError},
    options::{Encoder, RecordConfig},
    take::{Encode, Format, OpenEncoder},
};

const fn code(name: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*name)
}

const LINEAR_PCM: u32 = code(b"lpcm");
const SIGNED_PACKED: u32 = 0x4 | 0x8;
const ERASE: u32 = 1;
const CLIENT_FORMAT: u32 = code(b"cfmt");
const CONVERTER: u32 = code(b"acnv");
const CONVERTER_CONFIG: u32 = code(b"accf");
const BIT_RATE: u32 = code(b"brat");
const BIT_RATES: u32 = code(b"aebr");
const ENCODERS: u32 = code(b"aven");
const FORMAT_INFO: u32 = code(b"fmti");
const UNSUPPORTED_FORMAT: i32 = i32::from_be_bytes(*b"fmt?");

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Description {
    sample_rate: f64,
    format: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

#[repr(C)]
struct Buffer {
    channels: u32,
    bytes: u32,
    data: *const c_void,
}

#[repr(C)]
struct BufferList {
    count: u32,
    buffers: [Buffer; 1],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Range {
    minimum: f64,
    maximum: f64,
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn ExtAudioFileCreateWithURL(
        url: *const c_void,
        file_type: u32,
        stream: *const Description,
        layout: *const c_void,
        flags: u32,
        file: *mut *mut c_void,
    ) -> i32;
    fn ExtAudioFileSetProperty(
        file: *mut c_void,
        property: u32,
        size: u32,
        data: *const c_void,
    ) -> i32;
    fn ExtAudioFileGetProperty(
        file: *mut c_void,
        property: u32,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
    fn ExtAudioFileWrite(file: *mut c_void, frames: u32, data: *const BufferList) -> i32;
    fn ExtAudioFileDispose(file: *mut c_void) -> i32;
    fn AudioConverterSetProperty(
        converter: *mut c_void,
        property: u32,
        size: u32,
        data: *const c_void,
    ) -> i32;
    fn AudioConverterGetProperty(
        converter: *mut c_void,
        property: u32,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
    fn AudioConverterGetPropertyInfo(
        converter: *mut c_void,
        property: u32,
        size: *mut u32,
        writable: *mut u8,
    ) -> i32;
    fn AudioFormatGetPropertyInfo(
        property: u32,
        specifier_size: u32,
        specifier: *const c_void,
        size: *mut u32,
    ) -> i32;
    fn AudioFormatGetProperty(
        property: u32,
        specifier_size: u32,
        specifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
}

fn size<T>() -> u32 {
    u32::try_from(mem::size_of::<T>()).unwrap_or(u32::MAX)
}

fn checked(status: i32) -> Result<(), RecorderError> {
    match status {
        0 => Ok(()),
        UNSUPPORTED_FORMAT => {
            Err(RecorderError::new(ErrorKind::FormatNotSupported).with_status(i64::from(status)))
        }
        status => Err(RecorderError::new(ErrorKind::Backend).with_status(i64::from(status))),
    }
}

fn target(encoder: Encoder) -> Option<(u32, u32)> {
    let (format, container) = match encoder {
        Encoder::AacLc => (b"aac ", b"m4af"),
        Encoder::AacEld => (b"aace", b"m4af"),
        Encoder::AacHe => (b"aach", b"m4af"),
        Encoder::AmrNb => (b"samr", b"amrf"),
        Encoder::AmrWb => (b"sawb", b"amrf"),
        Encoder::Flac => (b"flac", b"flac"),
        Encoder::Opus => (b"opus", b"caff"),
        _ => return None,
    };
    Some((code(format), code(container)))
}

pub(super) fn supported(encoder: Encoder) -> bool {
    let Some((format, _)) = target(encoder) else {
        return false;
    };
    let mut found = 0u32;
    // SAFETY: the specifier is the format id, and `found` receives a size.
    let status = unsafe {
        AudioFormatGetPropertyInfo(
            ENCODERS,
            size::<u32>(),
            (&raw const format).cast(),
            &mut found,
        )
    };
    status == 0 && found > 0
}

fn file_shape(encoder: Encoder, rate: u32, channels: u16) -> (u32, u16) {
    let speech = |least: u32| {
        if rate >= least {
            rate
        } else if rate % 11_025 == 0 {
            44_100
        } else {
            48_000
        }
    };
    match encoder {
        Encoder::AmrNb => (8_000, 1),
        Encoder::AmrWb => (16_000, 1),
        Encoder::AacHe => (speech(32_000), channels),
        Encoder::AacEld => (speech(16_000), channels),
        Encoder::Opus => {
            let rate = [8_000, 12_000, 16_000, 24_000]
                .into_iter()
                .find(|step| *step == rate)
                .unwrap_or(48_000);
            (rate, channels)
        }
        _ => (rate, channels),
    }
}

struct ExtFile {
    file: *mut c_void,
    channels: u16,
}

impl Drop for ExtFile {
    fn drop(&mut self) {
        if !self.file.is_null() {
            // SAFETY: the file is open and nothing uses it after this.
            unsafe { ExtAudioFileDispose(self.file) };
        }
    }
}

impl ExtFile {
    fn create(
        path: &Path,
        encoder: Encoder,
        source: (u32, u16),
        bit_rate: u32,
    ) -> Result<Self, RecorderError> {
        let (format, container) =
            target(encoder).ok_or_else(|| RecorderError::new(ErrorKind::FormatNotSupported))?;
        let (rate, channels) = source;
        let (file_rate, _) = file_shape(encoder, rate, channels);
        let mut output = Description {
            sample_rate: f64::from(file_rate),
            format,
            flags: u32::from(encoder == Encoder::Flac),
            channels: u32::from(channels),
            ..Description::default()
        };
        let mut length = size::<Description>();
        // SAFETY: the description is both input and output, of the declared size.
        unsafe {
            AudioFormatGetProperty(
                FORMAT_INFO,
                0,
                ptr::null(),
                &mut length,
                (&raw mut output).cast(),
            )
        };
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let mut file = ptr::null_mut();
        // SAFETY: NSURL is toll-free bridged to CFURL, and every pointer outlives the call.
        checked(unsafe {
            ExtAudioFileCreateWithURL(
                Retained::as_ptr(&url).cast(),
                container,
                &output,
                ptr::null(),
                ERASE,
                &mut file,
            )
        })?;
        let mut open = Self { file, channels };
        let block = u32::from(channels) * 2;
        let input = Description {
            sample_rate: f64::from(rate),
            format: LINEAR_PCM,
            flags: SIGNED_PACKED,
            bytes_per_packet: block,
            frames_per_packet: 1,
            bytes_per_frame: block,
            channels: u32::from(channels),
            bits: 16,
            reserved: 0,
        };
        // SAFETY: the property takes a stream description.
        checked(unsafe {
            ExtAudioFileSetProperty(
                open.file,
                CLIENT_FORMAT,
                size::<Description>(),
                (&raw const input).cast(),
            )
        })?;
        if encoder != Encoder::Flac {
            open.set_bit_rate(bit_rate)?;
        }
        Ok(open)
    }

    fn set_bit_rate(&mut self, wanted: u32) -> Result<(), RecorderError> {
        let mut converter: *mut c_void = ptr::null_mut();
        let mut length = size::<*mut c_void>();
        // SAFETY: the property writes one converter pointer.
        checked(unsafe {
            ExtAudioFileGetProperty(
                self.file,
                CONVERTER,
                &mut length,
                (&raw mut converter).cast(),
            )
        })?;
        if converter.is_null() {
            return Ok(());
        }
        let mut length = 0;
        let mut writable = 0;
        // SAFETY: the converter belongs to the open file.
        let status = unsafe {
            AudioConverterGetPropertyInfo(converter, BIT_RATES, &mut length, &mut writable)
        };
        let count = length as usize / mem::size_of::<Range>();
        if status != 0 || count == 0 {
            return Ok(());
        }
        let mut ranges = vec![Range::default(); count];
        // SAFETY: `ranges` holds `length` bytes.
        checked(unsafe {
            AudioConverterGetProperty(
                converter,
                BIT_RATES,
                &mut length,
                ranges.as_mut_ptr().cast(),
            )
        })?;
        let wanted = f64::from(wanted);
        let Some(nearest) = ranges
            .iter()
            .filter(|range| range.maximum > 0.0)
            .map(|range| wanted.clamp(range.minimum, range.maximum.max(range.minimum)))
            .min_by(|a, b| (a - wanted).abs().total_cmp(&(b - wanted).abs()))
        else {
            return Ok(());
        };
        let chosen = nearest as u32;
        let none: *const c_void = ptr::null();
        // SAFETY: a UInt32 bit rate, then a null configuration that makes the file reread the converter.
        unsafe {
            if AudioConverterSetProperty(
                converter,
                BIT_RATE,
                size::<u32>(),
                (&raw const chosen).cast(),
            ) == 0
            {
                checked(ExtAudioFileSetProperty(
                    self.file,
                    CONVERTER_CONFIG,
                    size::<*const c_void>(),
                    (&raw const none).cast(),
                ))?;
            }
        }
        Ok(())
    }
}

impl Encode for ExtFile {
    fn write(&mut self, samples: &[i16]) -> Result<(), RecorderError> {
        let frames = samples.len() / usize::from(self.channels.max(1));
        if frames == 0 {
            return Ok(());
        }
        let list = BufferList {
            count: 1,
            buffers: [Buffer {
                channels: u32::from(self.channels),
                bytes: u32::try_from(mem::size_of_val(samples))
                    .map_err(|_| RecorderError::new(ErrorKind::InvalidArgument))?,
                data: samples.as_ptr().cast(),
            }],
        };
        // SAFETY: the list describes `samples`, which the call only reads.
        checked(unsafe { ExtAudioFileWrite(self.file, frames as u32, &list) })
    }

    fn finish(mut self: Box<Self>) -> Result<(), RecorderError> {
        let file = mem::replace(&mut self.file, ptr::null_mut());
        // SAFETY: the file is open, and the null left behind keeps drop from closing it again.
        checked(unsafe { ExtAudioFileDispose(file) })
    }
}

pub(super) fn encoder(config: &RecordConfig) -> Result<OpenEncoder, RecorderError> {
    let encoder = config.encoder;
    if !supported(encoder) {
        return Err(RecorderError::new(ErrorKind::FormatNotSupported));
    }
    let (rate, bit_rate) = (config.sample_rate, config.bit_rate);
    let channels = file_shape(encoder, rate, config.channels).1;
    Ok(Box::new(move |path| {
        let file = ExtFile::create(&path, encoder, (rate, channels), bit_rate)?;
        Ok((Box::new(file) as Box<dyn Encode>, Format { rate, channels }))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(encoder_wanted: Encoder, sample_rate: u32) -> RecordConfig {
        RecordConfig {
            encoder: encoder_wanted,
            sample_rate,
            ..RecordConfig::default()
        }
    }

    fn encode_tone(open: OpenEncoder, name: &str) -> Vec<u8> {
        let path = std::env::temp_dir().join(format!("nsh-microphone-tone-{name}"));
        let _ = std::fs::remove_file(&path);
        let (mut encoder, format) = open(path.clone()).unwrap();
        let channels = usize::from(format.channels);
        for block in 0..50 {
            let samples: Vec<i16> = (0..format.rate as usize / 50)
                .flat_map(|frame| {
                    let at = (block * (format.rate as usize / 50) + frame) as f64;
                    let turns = 440.0 * at / f64::from(format.rate);
                    let value = ((turns * std::f64::consts::TAU).sin() * 12_000.0) as i16;
                    std::iter::repeat_n(value, channels)
                })
                .collect();
            encoder.write(&samples).unwrap();
        }
        encoder.finish().unwrap();
        let data = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        data
    }

    #[test]
    fn each_encoder_of_the_system_writes_its_container() {
        for (wanted, rate) in [
            (Encoder::AacLc, 44_100),
            (Encoder::AacLc, 16_000),
            (Encoder::AacEld, 44_100),
            (Encoder::AacHe, 44_100),
            (Encoder::Flac, 44_100),
            (Encoder::Opus, 44_100),
        ] {
            assert!(supported(wanted), "{}", wanted.name());
            let open = encoder(&config(wanted, rate)).unwrap();
            let data = encode_tone(open, &format!("{}-{rate}", wanted.name()));
            let magic = match wanted {
                Encoder::Flac => data.starts_with(b"fLaC"),
                Encoder::Opus => data.starts_with(b"caff"),
                _ => &data[4..8] == b"ftyp",
            };
            assert!(
                magic && data.len() > 1_000,
                "{}: {}",
                wanted.name(),
                data.len()
            );
        }
    }

    #[test]
    fn a_lower_bit_rate_makes_a_smaller_file() {
        let size_at = |bit_rate| {
            let open = encoder(&RecordConfig {
                bit_rate,
                ..config(Encoder::AacLc, 44_100)
            })
            .unwrap();
            encode_tone(open, &format!("rate-{bit_rate}")).len()
        };
        assert!(size_at(32_000) < size_at(128_000));
    }

    #[test]
    fn a_missing_encoder_and_a_bad_path_are_refused() {
        assert!(!supported(Encoder::Vorbis));
        assert!(encoder(&config(Encoder::Vorbis, 44_100)).is_err());
        let open = encoder(&config(Encoder::AacLc, 44_100)).unwrap();
        assert!(open("/nsh-microphone-missing/dir/take.m4a".into()).is_err());
    }
}
