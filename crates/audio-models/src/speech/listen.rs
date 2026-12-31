//! `localgpt audio listen`: a person's voice in, their words out, for the
//! desktop app's dictation. It speaks [`crate::dictation`]'s lines, over
//! stdin and stdout, until stdin closes.
//!
//! A thread reads the asks as they come, so audio is taken in while the
//! model loads or writes a phrase, and a cancel is seen before the audio
//! queued ahead of it is heard. Phrases are written down as they end
//! ([`Phrases`]); nothing is kept once it is.

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};

use anyhow::{Result, anyhow};

use super::phrases::{LONGEST_SECONDS, Phrase, Phrases};
use super::{Recognizer, SAMPLE_RATE};
use crate::decode::resample;
use crate::dictation::{self, Ask, PROTOCOL, Say};

/// What writes a phrase down: the model, or a test's stand-in.
pub trait Scribe {
    /// The words in 16 kHz mono.
    fn write(&mut self, samples: &[f32]) -> Result<String>;
}

impl Scribe for Recognizer {
    fn write(&mut self, samples: &[f32]) -> Result<String> {
        Ok(tidy(&super::text(&self.hear(samples)?)))
    }
}

/// Listen until `asks` ends, with the scribe `load` gives. Asks are read
/// from the start, so what is said while the model loads is not lost.
pub fn serve<W: Scribe>(
    asks: impl BufRead + Send + 'static,
    mut out: impl Write,
    load: impl FnOnce() -> Result<W>,
) -> Result<()> {
    // Ids only grow, so everything up to the last one cancelled is over.
    let cancelled = Arc::new(AtomicU64::new(0));
    let asks = reader(asks, cancelled.clone());
    let mut scribe = match load() {
        Ok(scribe) => scribe,
        Err(e) => {
            let why = format!("{e:#}");
            say(&mut out, &Say::Failed { id: None, why })?;
            return Err(e);
        }
    };
    say(&mut out, &Say::Ready { protocol: PROTOCOL })?;
    let mut open: Option<Dictation> = None;
    for ask in asks {
        match ask {
            Ask::Start { id, rate } => open = Some(Dictation::new(id, rate)),
            Ask::Audio { id, pcm } => {
                let Some(dictation) = open.as_mut().filter(|d| d.id == id) else {
                    continue;
                };
                if cancelled.load(Ordering::Relaxed) >= id {
                    continue;
                }
                match dictation::decode(&pcm) {
                    Some(samples) => dictation.hear(&samples, &mut scribe, &mut out)?,
                    None => say(
                        &mut out,
                        &Say::Failed {
                            id: Some(id),
                            why: "audio that is not samples".into(),
                        },
                    )?,
                }
            }
            Ask::Stop { id } => {
                if let Some(dictation) = open.take_if(|d| d.id == id)
                    && cancelled.load(Ordering::Relaxed) < id
                {
                    dictation.finish(&mut scribe, &mut out)?;
                }
                say(&mut out, &Say::Done { id })?;
            }
            Ask::Cancel { id } => {
                open.take_if(|d| d.id == id);
                say(&mut out, &Say::Done { id })?;
            }
        }
    }
    Ok(())
}

/// The asks as they arrive, on a thread of their own; a line that is none is
/// passed over.
fn reader(asks: impl BufRead + Send + 'static, cancelled: Arc<AtomicU64>) -> Receiver<Ask> {
    let (tell, told) = channel();
    std::thread::spawn(move || {
        for line in asks.lines() {
            let Ok(line) = line else { break };
            match serde_json::from_str(&line) {
                Ok(ask) => {
                    if let Ask::Cancel { id } = ask {
                        cancelled.fetch_max(id, Ordering::Relaxed);
                    }
                    if tell.send(ask).is_err() {
                        break;
                    }
                }
                Err(e) => tracing::warn!("a line that is no ask: {e}"),
            }
        }
    });
    told
}

fn say(out: &mut impl Write, what: &Say) -> Result<()> {
    let mut line = serde_json::to_string(what)?;
    line.push('\n');
    out.write_all(line.as_bytes())?;
    out.flush()?;
    Ok(())
}

struct Dictation {
    id: u64,
    rate: u32,
    phrases: Phrases,
    speaking: bool,
    /// All of it, while nothing in it has been taken for speech and it is
    /// short enough to be heard whole at the end.
    unheard: Option<Vec<f32>>,
}

impl Dictation {
    fn new(id: u64, rate: u32) -> Self {
        Self {
            id,
            rate,
            phrases: Phrases::new(rate),
            speaking: false,
            unheard: Some(Vec::new()),
        }
    }

    fn hear(
        &mut self,
        samples: &[f32],
        scribe: &mut impl Scribe,
        out: &mut impl Write,
    ) -> Result<()> {
        if let Some(unheard) = &mut self.unheard {
            unheard.extend_from_slice(samples);
            if unheard.len() as f32 > LONGEST_SECONDS * self.rate as f32 {
                self.unheard = None;
            }
        }
        for phrase in self.phrases.push(samples) {
            self.write(phrase, scribe, out)?;
        }
        let speech = self.phrases.speaking();
        if speech != self.speaking {
            self.speaking = speech;
            say(
                out,
                &Say::Hearing {
                    id: self.id,
                    speech,
                },
            )?;
        }
        Ok(())
    }

    fn finish(mut self, scribe: &mut impl Scribe, out: &mut impl Write) -> Result<()> {
        if let Some(phrase) = self.phrases.finish() {
            return self.write(phrase, scribe, out);
        }
        // Nothing stood out from the room. A soft voice may still be in it,
        // which the model hears better than a loudness does.
        match self.unheard.take() {
            Some(samples) if samples.len() as f32 >= 0.3 * self.rate as f32 => self.write(
                Phrase {
                    start: 0.0,
                    samples,
                },
                scribe,
                out,
            ),
            _ => Ok(()),
        }
    }

    /// A phrase written down and said. One that fails is reported and the
    /// dictation goes on: the next may not.
    fn write(
        &mut self,
        phrase: Phrase,
        scribe: &mut impl Scribe,
        out: &mut impl Write,
    ) -> Result<()> {
        self.unheard = None;
        let id = self.id;
        let text = resample(&phrase.samples, self.rate, SAMPLE_RATE)
            .map_err(|e| anyhow!("resampling: {e:#}"))
            .and_then(|samples| scribe.write(&samples));
        match text {
            Ok(text) if text.is_empty() => Ok(()),
            Ok(text) => say(out, &Say::Phrase { id, text }),
            Err(e) => say(
                out,
                &Say::Failed {
                    id: Some(id),
                    why: format!("{e:#}"),
                },
            ),
        }
    }
}

/// The sounds people make while they think, which a model that writes down
/// what it hears writes down too. Only those that are a word in none of the
/// model's languages: "um" is German for "at", and "er" for "he".
const FILLERS: [&str; 9] = ["uh", "uhh", "uhm", "umm", "erm", "hm", "hmm", "mm", "mmm"];

/// `text` without its fillers, and with the capital a removed first word had.
pub fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut capital = false;
    for word in text.split_whitespace() {
        let bare = word.trim_end_matches([',', '.', '…', '-']);
        if FILLERS.contains(&bare.to_lowercase().as_str()) {
            capital |= bare.starts_with(char::is_uppercase);
            // "ship it, uh." keeps the sentence's end.
            if word.ends_with('.') && !word.ends_with("..") && !out.is_empty() {
                let end = out.trim_end_matches(',').len();
                out.truncate(end);
                if !out.ends_with(['.', '!', '?']) {
                    out.push('.');
                }
            }
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        if std::mem::take(&mut capital) {
            let mut chars = word.chars();
            out.extend(chars.next().into_iter().flat_map(char::to_uppercase));
            out.push_str(chars.as_str());
        } else {
            out.push_str(word);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Says how much it was given, to the tenth of a second.
    struct Ruler;

    impl Scribe for Ruler {
        fn write(&mut self, samples: &[f32]) -> Result<String> {
            Ok(format!("{:.1} s", samples.len() as f32 / 16_000.0))
        }
    }

    fn tone(rate: u32, seconds: f32, loud: f32) -> Vec<f32> {
        (0..(rate as f32 * seconds) as usize)
            .map(|i| (i as f32 / rate as f32 * 220.0 * std::f32::consts::TAU).sin() * loud)
            .collect()
    }

    fn lines(asks: &[Ask]) -> Cursor<Vec<u8>> {
        let mut text = String::new();
        for ask in asks {
            text.push_str(&serde_json::to_string(ask).unwrap());
            text.push('\n');
        }
        Cursor::new(text.into_bytes())
    }

    fn listen(asks: &[Ask]) -> Vec<Say> {
        let mut out = Vec::new();
        serve(lines(asks), &mut out, || Ok(Ruler)).unwrap();
        said(&out)
    }

    fn said(out: &[u8]) -> Vec<Say> {
        String::from_utf8(out.to_vec())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn audio(id: u64, samples: &[f32]) -> Vec<Ask> {
        samples
            .chunks(960)
            .map(|c| Ask::Audio {
                id,
                pcm: dictation::encode(c),
            })
            .collect()
    }

    #[test]
    fn a_dictation_is_said_a_phrase_at_a_time() {
        const RATE: u32 = 48_000;
        let mut spoken = vec![0.0; RATE as usize / 2];
        spoken.extend(tone(RATE, 1.0, 0.2));
        spoken.extend(vec![0.0; RATE as usize]);
        spoken.extend(tone(RATE, 2.0, 0.2));
        let mut asks = vec![Ask::Start { id: 1, rate: RATE }];
        asks.extend(audio(1, &spoken));
        asks.push(Ask::Stop { id: 1 });
        let said = listen(&asks);
        // Each phrase with 0.4 s before it, and the first with 0.3 s after.
        assert_eq!(
            said,
            [
                Say::Ready { protocol: PROTOCOL },
                Say::Hearing {
                    id: 1,
                    speech: true
                },
                Say::Phrase {
                    id: 1,
                    text: "1.7 s".into()
                },
                Say::Hearing {
                    id: 1,
                    speech: false
                },
                Say::Hearing {
                    id: 1,
                    speech: true
                },
                Say::Phrase {
                    id: 1,
                    text: "2.4 s".into()
                },
                Say::Done { id: 1 },
            ]
        );
    }

    #[test]
    fn a_soft_dictation_is_heard_whole_at_its_end() {
        let mut asks = vec![Ask::Start {
            id: 1,
            rate: 16_000,
        }];
        asks.extend(audio(1, &tone(16_000, 1.0, 0.0004)));
        asks.push(Ask::Stop { id: 1 });
        assert_eq!(
            listen(&asks)[1..],
            [
                Say::Phrase {
                    id: 1,
                    text: "1.0 s".into()
                },
                Say::Done { id: 1 }
            ]
        );
    }

    #[test]
    fn a_cancelled_dictation_says_nothing_more_and_the_next_is_heard() {
        let loud = tone(16_000, 1.0, 0.2);
        let mut asks = vec![Ask::Start {
            id: 1,
            rate: 16_000,
        }];
        asks.extend(audio(1, &loud));
        asks.push(Ask::Cancel { id: 1 });
        asks.push(Ask::Start {
            id: 2,
            rate: 16_000,
        });
        // What was still on its way for the first is not the second's.
        asks.extend(audio(1, &loud));
        asks.extend(audio(2, &loud));
        asks.push(Ask::Stop { id: 2 });
        let said = listen(&asks);
        assert!(!said.iter().any(|s| matches!(s, Say::Phrase { id: 1, .. })));
        let last = &said[said.len() - 2..];
        assert_eq!(
            last,
            [
                Say::Phrase {
                    id: 2,
                    text: "1.0 s".into()
                },
                Say::Done { id: 2 }
            ]
        );
    }

    #[test]
    fn a_model_that_does_not_load_says_why() {
        let mut out = Vec::new();
        let failed = serve(lines(&[]), &mut out, || -> Result<Ruler> {
            Err(anyhow!("no such file"))
        });
        assert!(failed.is_err());
        assert_eq!(
            said(&out),
            [Say::Failed {
                id: None,
                why: "no such file".into()
            }]
        );
    }

    #[test]
    fn a_line_that_is_no_ask_is_passed_over() {
        let mut out = Vec::new();
        let asks = Cursor::new(b"what\n{\"ask\":\"stop\",\"id\":4}\n".to_vec());
        serve(asks, &mut out, || Ok(Ruler)).unwrap();
        assert_eq!(said(&out)[1..], [Say::Done { id: 4 }]);
    }

    #[test]
    fn fillers_go_and_words_stay() {
        assert_eq!(tidy("Uh, make the tower taller."), "Make the tower taller.");
        assert_eq!(tidy("Make it, uh, red."), "Make it, red.");
        assert_eq!(tidy("Ship it, hmm."), "Ship it.");
        assert_eq!(tidy("Hmm."), "");
        assert_eq!(tidy("Hmm? Is it?"), "Hmm? Is it?", "a question stays");
        assert_eq!(tidy("Er kommt um acht."), "Er kommt um acht.");
        assert_eq!(tidy("A human summer."), "A human summer.");
    }
}
