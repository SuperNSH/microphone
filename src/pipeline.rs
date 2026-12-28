use std::f64::consts::PI;

use crate::options::Amplitude;

const ZERO_CROSSINGS: usize = 16;
const TABLE_STEPS: usize = 256;
const TRANSITION: f64 = 0.92;

struct Resampler {
    channels: usize,
    step: f64,
    cutoff: f64,
    half: usize,
    table: Vec<f32>,
    held: Vec<f32>,
    position: f64,
}

impl Resampler {
    fn new(from: u32, to: u32, channels: usize) -> Self {
        let step = f64::from(from) / f64::from(to);
        let cutoff = (1.0 / step).min(1.0) * TRANSITION;
        let half = (ZERO_CROSSINGS as f64 / cutoff).ceil() as usize;
        let table = (0..=ZERO_CROSSINGS * TABLE_STEPS + 1)
            .map(|index| kernel(index as f64 / TABLE_STEPS as f64) as f32)
            .collect();
        Self {
            channels,
            step,
            cutoff,
            half,
            table,
            held: vec![0.0; half * channels],
            position: half as f64,
        }
    }

    fn weight(&self, distance: f64) -> f32 {
        let at = distance.abs() * self.cutoff * TABLE_STEPS as f64;
        let index = at as usize;
        if index >= ZERO_CROSSINGS * TABLE_STEPS {
            return 0.0;
        }
        let part = (at - index as f64) as f32;
        self.table[index] + (self.table[index + 1] - self.table[index]) * part
    }

    fn run(&mut self, input: &[f32], output: &mut Vec<f32>) {
        let channels = self.channels;
        self.held.extend_from_slice(input);
        let frames = self.held.len() / channels;
        let mut sums = vec![0.0f32; channels];
        while self.position + self.half as f64 + 1.0 < frames as f64 {
            let first = (self.position - self.half as f64).ceil().max(0.0) as usize;
            let last = (self.position + self.half as f64).floor() as usize;
            sums.fill(0.0);
            for frame in first..=last {
                let weight = self.weight(frame as f64 - self.position);
                for (channel, sum) in sums.iter_mut().enumerate() {
                    *sum += self.held[frame * channels + channel] * weight;
                }
            }
            output.extend(sums.iter().map(|sum| sum * self.cutoff as f32));
            self.position += self.step;
        }
        let spent = (self.position.floor() as usize)
            .saturating_sub(self.half)
            .min(frames);
        self.held.drain(..spent * channels);
        self.position -= spent as f64;
    }

    fn tail(&mut self, output: &mut Vec<f32>) {
        let silence = vec![0.0; (self.half + 1) * self.channels];
        self.run(&silence, output);
    }
}

fn kernel(x: f64) -> f64 {
    let span = ZERO_CROSSINGS as f64;
    if x >= span {
        return 0.0;
    }
    let sinc = if x == 0.0 {
        1.0
    } else {
        (PI * x).sin() / (PI * x)
    };
    sinc * (0.42 + 0.5 * (PI * x / span).cos() + 0.08 * (2.0 * PI * x / span).cos())
}

pub(crate) struct Pipeline {
    rate: u32,
    channels: u16,
    source: (u32, u16),
    resampler: Option<Resampler>,
    level: Amplitude,
}

pub(crate) fn unheard(lost: bool, frames: u64, rate: u32) -> bool {
    lost && frames < u64::from(rate / 5)
}

impl Pipeline {
    pub(crate) fn new(rate: u32, channels: u16) -> Self {
        Self {
            rate,
            channels: channels.max(1),
            source: (0, 0),
            resampler: None,
            level: Amplitude::default(),
        }
    }

    pub(crate) fn level(&self) -> Amplitude {
        self.level
    }

    pub(crate) fn process(&mut self, input: &[f32], rate: u32, channels: u16) -> Vec<i16> {
        let channels = channels.max(1);
        if self.source != (rate, channels) {
            self.source = (rate, channels);
            self.resampler = (rate != self.rate && rate > 0 && self.rate > 0)
                .then(|| Resampler::new(rate, self.rate, usize::from(self.channels)));
        }
        let mixed = remap(input, usize::from(channels), usize::from(self.channels));
        let resampled = match self.resampler.as_mut() {
            Some(resampler) => {
                let mut output = Vec::new();
                resampler.run(&mixed, &mut output);
                output
            }
            None => mixed,
        };
        self.emit(&resampled)
    }

    pub(crate) fn tail(&mut self) -> Vec<i16> {
        let mut output = Vec::new();
        if let Some(resampler) = self.resampler.as_mut() {
            resampler.tail(&mut output);
        }
        self.emit(&output)
    }

    fn emit(&mut self, samples: &[f32]) -> Vec<i16> {
        samples
            .iter()
            .map(|sample| {
                let loudness = sample.abs().min(1.0);
                self.level.peak = f32::max(self.level.peak * 0.9995, loudness);
                self.level.average += 0.02 * (loudness - self.level.average);
                (sample * 32768.0).clamp(-32768.0, 32767.0) as i16
            })
            .collect()
    }
}

fn remap(input: &[f32], from: usize, to: usize) -> Vec<f32> {
    if from == to {
        return input.to_vec();
    }
    let mut output = Vec::with_capacity(input.len() / from * to);
    for frame in input.chunks_exact(from) {
        let mix = frame.iter().sum::<f32>() / from as f32;
        output.extend(std::iter::repeat_n(mix, to));
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_lost_input_without_usable_sound_is_unheard() {
        assert!(unheard(true, 328, 8_000));
        assert!(!unheard(false, 328, 8_000));
        assert!(!unheard(true, 1_600, 8_000));
    }

    fn tone(hertz: f64, rate: u32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|n| (2.0 * PI * hertz * n as f64 / f64::from(rate)).sin() as f32 * 0.5)
            .collect()
    }

    fn strength(samples: &[i16]) -> f64 {
        let middle = &samples[200..samples.len() - 200];
        let power: f64 = middle.iter().map(|s| f64::from(*s).powi(2)).sum();
        (power / middle.len() as f64).sqrt() / 32768.0
    }

    fn converted(hertz: f64, from: u32, to: u32) -> Vec<i16> {
        let mut pipeline = Pipeline::new(to, 1);
        let input = tone(hertz, from, from as usize);
        let mut output = Vec::new();
        for block in input.chunks(441) {
            output.extend(pipeline.process(block, from, 1));
        }
        output.extend(pipeline.tail());
        output
    }

    #[test]
    fn a_tone_above_the_new_band_is_filtered_out() {
        let folded = strength(&converted(10_000.0, 48_000, 16_000));
        assert!(folded < 0.01, "{folded}");
    }

    #[test]
    fn a_tone_inside_the_band_keeps_its_level_and_length() {
        for (from, to) in [(48_000, 16_000), (44_100, 48_000), (48_000, 44_100)] {
            let output = converted(1_000.0, from, to);
            let level = strength(&output);
            assert!((level - 0.3535).abs() < 0.01, "{from} to {to}: {level}");
            assert!(output.len().abs_diff(to as usize) < 80, "{}", output.len());
        }
    }

    #[test]
    fn channels_are_mixed_down_and_copied_up() {
        let mut down = Pipeline::new(8_000, 1);
        assert_eq!(down.process(&[0.5, -0.5, 0.25, 0.25], 8_000, 2), [0, 8192]);
        let mut up = Pipeline::new(8_000, 2);
        assert_eq!(up.process(&[0.5], 8_000, 1), [16384, 16384]);
        assert!(up.level().peak > 0.49);
    }
}
