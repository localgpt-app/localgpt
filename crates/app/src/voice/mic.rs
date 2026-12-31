//! The microphone: a stream opened when a dictation starts and closed when
//! it ends, its samples mixed to one channel and handed to the listener as
//! they come. They are held nowhere else and written nowhere.
//!
//! A thread owns the stream. Opening one can wait (a Mac asks the person the
//! first time), and the driver's own callback must not.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample};
use localgpt_audio_models::dictation::{self, Ask};

/// Kept recording this long after the person stops, for the end of a word
/// said as the key came up.
const TAIL: Duration = Duration::from_millis(200);
/// Exact zeros for this long are no quiet room: a microphone that is off, or
/// that the system gives as silence because the app may not hear it.
const MUTE: Duration = Duration::from_millis(1500);

/// A microphone the person can choose.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// What the choice is kept by, the same between launches.
    pub id: String,
    pub name: String,
}

/// The microphones here now. Asking can take a moment on some systems.
pub fn devices() -> Vec<Device> {
    let Ok(devices) = cpal::default_host().input_devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|d| {
            Some(Device {
                id: d.id().ok()?.to_string(),
                name: d.description().ok()?.name().to_string(),
            })
        })
        .collect()
}

/// What the recording's thread tells the window.
#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    /// It is recording; the chosen microphone was not there, so this is the
    /// system's own.
    Open { fell_back: bool },
    /// Only exact zeros so far.
    Mute,
    /// It could not record, or no longer can, and why, for the person.
    Lost(String),
}

/// How a recording ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum End {
    /// Write down what was said.
    Stop,
    /// Forget it.
    Cancel,
}

/// One recording. Dropped, it is cancelled.
pub struct Recording {
    end: Sender<End>,
    pub heard: Receiver<Heard>,
    level: Arc<AtomicU32>,
}

impl Recording {
    /// How loud it is now, 0 to 1, for the meter.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    pub fn end(&self, how: End) {
        let _ = self.end.send(how);
    }
}

/// Samples as they come, one channel, and how to stop them: dropped.
pub struct Source {
    pub rate: u32,
    pub fell_back: bool,
    pub samples: Receiver<Result<Vec<f32>, String>>,
    /// The driver's stream, or whatever else makes the samples.
    pub _keep: Box<dyn std::any::Any>,
}

/// Record dictation `id` from what `open` gives into `asks`, until told to
/// end. `wake` is called when there is something to show.
pub fn record(
    id: u64,
    open: impl FnOnce() -> Result<Source, String> + Send + 'static,
    asks: Sender<Ask>,
    wake: impl Fn() + Send + 'static,
) -> Recording {
    let (end, ending) = channel();
    let (tell, heard) = channel();
    let level = Arc::new(AtomicU32::new(0));
    let meter = level.clone();
    std::thread::spawn(move || {
        let say = |what: Heard| {
            let _ = tell.send(what);
            wake();
        };
        let source = match open() {
            Ok(source) => source,
            Err(why) => {
                say(Heard::Lost(why));
                return;
            }
        };
        let rate = source.rate;
        if asks.send(Ask::Start { id, rate }).is_err() {
            return;
        }
        say(Heard::Open {
            fell_back: source.fell_back,
        });
        let how = pump(id, &source, &asks, &ending, &meter, &say);
        meter.store(0, Ordering::Relaxed);
        drop(source);
        let _ = asks.send(match how {
            End::Stop => Ask::Stop { id },
            End::Cancel => Ask::Cancel { id },
        });
    });
    Recording { end, heard, level }
}

/// The samples on their way, until the person ends it or they stop coming.
fn pump(
    id: u64,
    source: &Source,
    asks: &Sender<Ask>,
    ending: &Receiver<End>,
    meter: &AtomicU32,
    say: &impl Fn(Heard),
) -> End {
    let mut until: Option<Instant> = None;
    let (mut zeros, mut told) = (0usize, false);
    loop {
        match ending.try_recv() {
            Ok(End::Stop) => {
                until.get_or_insert_with(|| Instant::now() + TAIL);
            }
            Ok(End::Cancel) => return End::Cancel,
            // Dropped without a word: nobody wants it.
            Err(TryRecvError::Disconnected) if until.is_none() => return End::Cancel,
            Err(_) => {}
        }
        if until.is_some_and(|t| Instant::now() >= t) {
            return End::Stop;
        }
        let samples = match source.samples.recv_timeout(Duration::from_millis(20)) {
            Ok(Ok(samples)) => samples,
            // What was said before it went is still written down.
            Ok(Err(why)) => {
                say(Heard::Lost(why));
                return End::Stop;
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return End::Stop,
        };
        if !told {
            zeros = if samples.iter().all(|s| *s == 0.0) {
                zeros + samples.len()
            } else {
                // One sound, and it is a microphone.
                told = true;
                0
            };
            if zeros as f32 / source.rate as f32 >= MUTE.as_secs_f32() {
                told = true;
                say(Heard::Mute);
            }
        }
        let was = f32::from_bits(meter.load(Ordering::Relaxed));
        meter.store(meter_level(&samples, was).to_bits(), Ordering::Relaxed);
        let pcm = dictation::encode(&samples);
        if asks.send(Ask::Audio { id, pcm }).is_err() {
            return End::Cancel;
        }
    }
}

/// The meter's next reading: quick up, slow down, -60 dB at the bottom.
fn meter_level(samples: &[f32], was: f32) -> f32 {
    let power = samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32;
    let now = ((10.0 * power.max(1e-9).log10() + 60.0) / 50.0).clamp(0.0, 1.0);
    if now > was {
        now
    } else {
        was + (now - was) * 0.15
    }
}

/// The microphone `wanted` names, or the system's own.
pub fn open(wanted: Option<&str>) -> Result<Source, String> {
    let host = cpal::default_host();
    let chosen = wanted.and_then(|id| host.device_by_id(&id.parse().ok()?));
    let fell_back = wanted.is_some() && chosen.is_none();
    let device = chosen
        .or_else(|| host.default_input_device())
        .ok_or("No microphone here. Connect one, then try again.")?;
    let config = device.default_input_config().map_err(|e| why(&e))?;
    let rate = config.sample_rate();
    let (tell, samples) = channel();
    let stream = match config.sample_format() {
        SampleFormat::F32 => stream::<f32>(&device, &config, tell),
        SampleFormat::F64 => stream::<f64>(&device, &config, tell),
        SampleFormat::I8 => stream::<i8>(&device, &config, tell),
        SampleFormat::I16 => stream::<i16>(&device, &config, tell),
        SampleFormat::I24 => stream::<cpal::I24>(&device, &config, tell),
        SampleFormat::I32 => stream::<i32>(&device, &config, tell),
        SampleFormat::U8 => stream::<u8>(&device, &config, tell),
        SampleFormat::U16 => stream::<u16>(&device, &config, tell),
        other => {
            return Err(format!(
                "The microphone records as {other}, which this can't read."
            ));
        }
    }
    .and_then(|stream| stream.play().map(|()| stream))
    .map_err(|e| why(&e))?;
    Ok(Source {
        rate,
        fell_back,
        samples,
        _keep: Box::new(stream),
    })
}

fn stream<T: SizedSample>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    tell: Sender<Result<Vec<f32>, String>>,
) -> Result<cpal::Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels()).max(1);
    let lost = tell.clone();
    device.build_input_stream(
        config.config(),
        move |data: &[T], _| {
            let _ = tell.send(Ok(mono(data, channels)));
        },
        move |e| match e.kind() {
            // Carried on by itself, or a moment's gap.
            ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied => {
                tracing::debug!("the microphone: {e}");
            }
            _ => {
                tracing::warn!("the microphone: {e}");
                let _ = lost.send(Err(why(&e)));
            }
        },
        None,
    )
}

/// The channels averaged.
fn mono<T: SizedSample>(data: &[T], channels: usize) -> Vec<f32>
where
    f32: FromSample<T>,
{
    data.chunks_exact(channels)
        .map(|frame| {
            let sum: f32 = frame.iter().map(|s| f32::from_sample_(*s)).sum();
            sum / channels as f32
        })
        .collect()
}

/// What to do about a microphone that will not record.
fn why(e: &cpal::Error) -> String {
    match e.kind() {
        ErrorKind::PermissionDenied => NOT_ALLOWED.to_string(),
        ErrorKind::DeviceBusy => {
            "Another program has the microphone. Close it there, then try again.".to_string()
        }
        ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => {
            "The microphone is gone. Connect it or choose another under Voice, then try again."
                .to_string()
        }
        _ => format!("The microphone did not start: {e}"),
    }
}

/// Where a person lets the app hear.
pub const NOT_ALLOWED: &str = if cfg!(target_os = "macos") {
    "The microphone gives only silence. In System Settings > Privacy & Security > Microphone, \
     turn on LocalGPT (or the terminal it was started from), then try again."
} else if cfg!(target_os = "windows") {
    "The microphone gives only silence. In Settings > Privacy & security > Microphone, let \
     desktop apps use it, then try again."
} else {
    "The microphone gives only silence. Check that it is on and not muted in the system's sound \
     settings, then try again."
};

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A microphone that hears `blocks`, one at once after another, and then
    /// nothing more until it is dropped.
    pub fn hears(rate: u32, blocks: Vec<Vec<f32>>) -> Source {
        let (tell, samples) = channel();
        for block in blocks {
            tell.send(Ok(block)).unwrap();
        }
        Source {
            rate,
            fell_back: false,
            samples,
            _keep: Box::new(tell),
        }
    }

    fn kinds(asks: &Receiver<Ask>) -> Vec<&'static str> {
        asks.iter()
            .map(|ask| match ask {
                Ask::Start { .. } => "start",
                Ask::Audio { .. } => "audio",
                Ask::Stop { .. } => "stop",
                Ask::Cancel { .. } => "cancel",
            })
            .collect()
    }

    #[test]
    fn a_recording_is_a_start_its_audio_and_a_stop() {
        let (asks, asked) = channel();
        let blocks = vec![vec![0.5; 160]; 3];
        let recording = record(1, || Ok(hears(16_000, blocks)), asks, || {});
        assert_eq!(recording.heard.recv(), Ok(Heard::Open { fell_back: false }));
        recording.end(End::Stop);
        assert_eq!(kinds(&asked), ["start", "audio", "audio", "audio", "stop"]);
    }

    #[test]
    fn a_dropped_recording_is_cancelled() {
        let (asks, asked) = channel();
        let recording = record(1, || Ok(hears(16_000, Vec::new())), asks, || {});
        assert_eq!(recording.heard.recv(), Ok(Heard::Open { fell_back: false }));
        drop(recording);
        assert_eq!(kinds(&asked), ["start", "cancel"]);
    }

    #[test]
    fn zeros_are_a_microphone_that_is_not_heard_and_quiet_is_not() {
        for (sample, mute) in [(0.0, true), (0.000_1, false)] {
            let (asks, _asked) = channel();
            let blocks = vec![vec![sample; 16_000]; 2];
            let recording = record(1, move || Ok(hears(16_000, blocks)), asks, || {});
            assert_eq!(recording.heard.recv(), Ok(Heard::Open { fell_back: false }));
            let next = recording.heard.recv_timeout(Duration::from_millis(300));
            assert_eq!(next == Ok(Heard::Mute), mute, "{sample}");
        }
    }

    #[test]
    fn a_microphone_that_goes_leaves_what_it_heard() {
        let (asks, asked) = channel();
        let recording = record(
            1,
            || {
                let (tell, samples) = channel();
                tell.send(Ok(vec![0.5; 160])).unwrap();
                tell.send(Err("gone".into())).unwrap();
                Ok(Source {
                    rate: 16_000,
                    fell_back: false,
                    samples,
                    _keep: Box::new(tell),
                })
            },
            asks,
            || {},
        );
        assert_eq!(kinds(&asked), ["start", "audio", "stop"]);
        let heard: Vec<Heard> = recording.heard.iter().collect();
        assert_eq!(heard.last(), Some(&Heard::Lost("gone".into())));
    }

    #[test]
    fn channels_are_averaged_and_the_meter_reads_loudness() {
        assert_eq!(mono(&[1.0f32, 0.0, 0.5, 0.5], 2), [0.5, 0.5]);
        assert_eq!(mono(&[i16::MIN, i16::MIN], 2), [-1.0]);
        assert_eq!(meter_level(&[0.0; 10], 0.0), 0.0);
        assert!(meter_level(&[0.5; 10], 0.0) > 0.9);
        let falling = meter_level(&[0.0; 10], 1.0);
        assert!((0.5..1.0).contains(&falling), "falls slowly");
    }
}
