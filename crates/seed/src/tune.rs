//! The voices of what lives in a world, as short loops: birds, insects,
//! frogs, an owl, ringing crystal. Made from plain tones and the world's
//! number, so each world has its own; no recording is played.
//!
//! The arithmetic is the core's own: a world's sound files are the same
//! bytes on every machine, and are named by their hash like its meshes.

use crate::maths::{Pcg, TAU, clamp, exp, pow, sin, stream};

/// Samples a second. What is highest here is a cricket at 5 kHz.
pub const RATE: usize = 22050;

/// A loop being filled in.
struct Tape(Vec<f64>);

/// One tone: its pitch through time, and its loudness.
struct Tone<'a> {
    /// Seconds and hertz, straight lines between.
    pitch: &'a [(f64, f64)],
    /// Seconds and level, from silence at 0.
    level: &'a [(f64, f64)],
    /// Loudness of its second and third harmonics.
    colour: [f64; 2],
}

/// The value of a line drawn through `points` at `t`.
fn along(points: &[(f64, f64)], t: f64) -> f64 {
    let mut last = points[0];
    for &p in points {
        if t < p.0 {
            let k = (t - last.0) / (p.0 - last.0);
            return last.1 + (p.1 - last.1) * clamp(k, 0.0, 1.0);
        }
        last = p;
    }
    last.1
}

impl Tape {
    fn of(seconds: f64) -> Self {
        Self(vec![0.0; (seconds * RATE as f64) as usize])
    }

    fn seconds(&self) -> f64 {
        self.0.len() as f64 / RATE as f64
    }

    /// Add a tone at `at` seconds. One that runs past the end goes on at
    /// the start, so the loop has no seam.
    fn tone(&mut self, at: f64, loud: f64, tone: Tone) {
        let long = tone.level.last().map_or(0.0, |p| p.0);
        let first = (at * RATE as f64) as usize;
        let mut phase = 0.0;
        for i in 0..(long * RATE as f64) as usize {
            let t = i as f64 / RATE as f64;
            phase += along(tone.pitch, t) / RATE as f64;
            phase -= phase.floor();
            let a = phase * TAU;
            let v = sin(a) + tone.colour[0] * sin(a * 2.0) + tone.colour[1] * sin(a * 3.0);
            let n = self.0.len();
            self.0[(first + i) % n] += v * along(tone.level, t) * loud;
        }
    }

    /// A WAV file: 16 bits, one channel, as loud as it goes without
    /// clipping.
    fn wav(self) -> Vec<u8> {
        let most = self.0.iter().fold(1e-9f64, |m, v| m.max(v.abs()));
        let k = 0.8 * 32767.0 / most;
        let bytes = self.0.len() as u32 * 2;
        let rate = RATE as u32;
        let mut out = Vec::with_capacity(44 + bytes as usize);
        out.extend(b"RIFF");
        out.extend((36 + bytes).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(rate.to_le_bytes());
        out.extend((rate * 2).to_le_bytes());
        out.extend(2u16.to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend(bytes.to_le_bytes());
        for v in self.0 {
            out.extend(((v * k + 0.5).floor() as i16).to_le_bytes());
        }
        out
    }
}

/// One kind of bird's song.
struct Song {
    pitch: f64,
    notes: u32,
    long: f64,
    gap: f64,
    /// How far each note bends, and how the next one starts.
    bend: f64,
    step: f64,
    /// Every other note is higher.
    warble: bool,
}

fn song(r: &mut Pcg) -> Song {
    let quick = r.f() < 0.4;
    Song {
        pitch: 2100.0 + 2900.0 * r.f(),
        notes: if quick {
            6 + (r.f() * 7.0) as u32
        } else {
            2 + (r.f() * 4.0) as u32
        },
        long: if quick {
            0.028 + 0.03 * r.f()
        } else {
            0.07 + 0.13 * r.f()
        },
        gap: if quick {
            0.014 + 0.03 * r.f()
        } else {
            0.05 + 0.1 * r.f()
        },
        bend: (r.f() - 0.42) * 0.75,
        step: (r.f() - 0.5) * 0.12,
        warble: r.f() < 0.35,
    }
}

/// Birds in a tree: `flock` is 0, 1 or 2, and no two sing alike.
pub fn birds(number: u32, flock: u32) -> Vec<u8> {
    let mut r = stream(
        number,
        ["birds one", "birds two", "birds three"][flock as usize % 3],
    );
    let song = song(&mut r);
    let mut tape = Tape::of(11.0 + f64::from(flock));
    let mut at = r.f() * 1.5;
    while at < tape.seconds() - 1.5 {
        let base = song.pitch * (0.97 + 0.06 * r.f());
        let loud = 0.4 + 0.6 * r.f();
        let mut t = at;
        for i in 0..song.notes {
            let high = if song.warble && i % 2 == 1 { 1.19 } else { 1.0 };
            let f = base * (1.0 + song.step * f64::from(i)) * high;
            let l = song.long * (0.85 + 0.3 * r.f());
            tape.tone(
                t,
                loud,
                Tone {
                    pitch: &[(0.0, f), (l, f * (1.0 + song.bend))],
                    level: &[(0.0, 0.0), (l * 0.25, 1.0), (l * 0.7, 0.7), (l, 0.0)],
                    colour: [0.08, 0.0],
                },
            );
            t += l + song.gap;
        }
        at = t + 1.2 + 3.0 * r.f();
    }
    tape.wav()
}

/// A field of crickets: seven, each keeping its own time.
pub fn crickets(number: u32) -> Vec<u8> {
    let mut r = stream(number, "crickets");
    let mut tape = Tape::of(8.0);
    let long = tape.seconds();
    for _ in 0..7 {
        let f = 3700.0 + 1300.0 * r.f();
        let chirps = 14 + (r.f() * 9.0) as u32;
        let pulses = 3 + (r.f() * 2.0) as u32;
        let loud = 0.3 + 0.7 * r.f();
        let early = r.f() * 0.5;
        for q in 0..chirps {
            for p in 0..pulses {
                let at = (f64::from(q) + early) * long / f64::from(chirps) + f64::from(p) * 0.021;
                tape.tone(
                    at,
                    loud,
                    Tone {
                        pitch: &[(0.0, f)],
                        level: &[
                            (0.0, 0.0),
                            (0.004, 0.8),
                            (0.0068, 1.0),
                            (0.0095, 0.8),
                            (0.0135, 0.0),
                        ],
                        colour: [0.0, 0.0],
                    },
                );
            }
        }
    }
    tape.wav()
}

/// Two or three frogs in the reeds, in turn.
pub fn frogs(number: u32) -> Vec<u8> {
    let mut r = stream(number, "frogs");
    let voices: Vec<f64> = (0..3).map(|_| 420.0 + 380.0 * r.f()).collect();
    let mut tape = Tape::of(9.0);
    let mut at = r.f() * 0.8;
    let mut who = 0;
    while at < tape.seconds() - 0.6 {
        let f = voices[who % voices.len()];
        let pulses = 7 + (r.f() * 5.0) as u32;
        let loud = 0.5 + 0.5 * r.f();
        for i in 0..pulses {
            let t = f64::from(i) / f64::from(pulses);
            let swell = sin((f64::from(i) + 0.7) / (f64::from(pulses) + 0.4) * TAU / 2.0);
            let f = f * (1.0 + 0.22 * t);
            tape.tone(
                at + f64::from(i) * 0.024,
                loud * swell,
                Tone {
                    pitch: &[(0.0, f)],
                    level: &[(0.0, 0.0), (0.007, 1.0), (0.023, 0.0)],
                    colour: [0.4, 0.2],
                },
            );
        }
        at += 0.3
            + if r.f() < 0.7 {
                0.5 + 0.8 * r.f()
            } else {
                1.8 + 1.6 * r.f()
            };
        if r.f() < 0.4 {
            who += 1;
        }
    }
    tape.wav()
}

/// An owl, now and then.
pub fn owl(number: u32) -> Vec<u8> {
    let mut r = stream(number, "owl");
    let f = 330.0 + 60.0 * r.f();
    let mut tape = Tape::of(19.0);
    let at = 2.0 + 3.0 * r.f();
    for (from, long) in [(0.0, 0.32), (0.62, 0.16), (0.9, 0.5)] {
        tape.tone(
            at + from,
            1.0,
            Tone {
                pitch: &[(0.0, f * 0.94), (long * 0.4, f), (long, f * 0.93)],
                level: &[
                    (0.0, 0.0),
                    (long * 0.3, 1.0),
                    (long * 0.7, 0.8),
                    (long, 0.0),
                ],
                colour: [0.05, 0.02],
            },
        );
    }
    tape.wav()
}

/// The note this world's lamps and crystals are tuned from, in hertz.
pub fn root(number: u32) -> f64 {
    let semitones = f64::from(stream(number, "voices").u32() % 8) - 24.0;
    440.0 * pow(2.0, semitones / 12.0)
}

/// The five notes that never clash.
pub const FIVE: [f64; 5] = [0.0, 2.0, 4.0, 7.0, 9.0];

/// The note `n` of the five above a root.
pub fn note(root: f64, n: usize) -> f64 {
    root * pow(2.0, (FIVE[n % 5] + 12.0 * (n / 5) as f64) / 12.0)
}

/// Crystals ringing.
pub fn chimes(number: u32) -> Vec<u8> {
    let mut r = stream(number, "chimes");
    let root = root(number) * 4.0;
    let mut tape = Tape::of(12.0);
    let mut at = 0.2;
    while at < tape.seconds() - 0.3 {
        let f = note(root, (r.f() * 8.0) as usize);
        let loud = 0.25 + 0.75 * r.f();
        for (k, a, long) in [(1.0, 1.0, 2.6), (2.76, 0.35, 1.3), (5.4, 0.12, 0.6)] {
            if f * k > RATE as f64 * 0.45 {
                continue;
            }
            // It fades by the same share every moment.
            let fade: Vec<(f64, f64)> = [(0.0, 0.0), (0.004, 1.0)]
                .into_iter()
                .chain((1..=8).map(|i| {
                    let t = f64::from(i) / 8.0;
                    (0.004 + long * t, exp(-5.0 * t) * (1.0 - t))
                }))
                .collect();
            tape.tone(
                at,
                loud * a,
                Tone {
                    pitch: &[(0.0, f * k)],
                    level: &fade,
                    colour: [0.0, 0.0],
                },
            );
        }
        at += 0.35 + 1.5 * r.f() * r.f();
    }
    tape.wav()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The samples back out of a file.
    fn samples(wav: &[u8]) -> Vec<i16> {
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(
            wav.len() as u32 - 8,
            u32::from_le_bytes(wav[4..8].try_into().unwrap())
        );
        wav[44..]
            .chunks(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect()
    }

    #[test]
    fn every_voice_sounds_and_clips_nowhere() {
        for (name, wav) in [
            ("birds", birds(7, 0)),
            ("birds", birds(7, 1)),
            ("birds", birds(7, 2)),
            ("crickets", crickets(7)),
            ("frogs", frogs(7)),
            ("owl", owl(7)),
            ("chimes", chimes(7)),
        ] {
            let s = samples(&wav);
            let most = s.iter().map(|v| i32::from(*v).abs()).max().unwrap();
            assert!((25000..27000).contains(&most), "{name} peaks at {most}");
            let sounding = s.iter().filter(|v| i32::from(**v).abs() > 200).count();
            assert!(sounding > s.len() / 50, "{name} is all but silent");
        }
    }

    #[test]
    fn the_number_gives_each_world_its_own_voices() {
        assert_eq!(birds(7, 0), birds(7, 0));
        assert_ne!(birds(7, 0), birds(8, 0));
        assert_ne!(birds(7, 0), birds(7, 1));
        let root = root(3);
        assert!((100.0..220.0).contains(&root), "{root}");
        assert!((note(root, 5) - root * 2.0).abs() < 1e-6);
    }
}
