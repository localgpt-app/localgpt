//! Voice in the window: the key and the button that start a dictation, the
//! pill over the panels while one is on, and the words put where they were
//! for (`crate::voice` hears and writes them).
//!
//! Shift+⌘E starts one wherever the keys are. A tap leaves it on until the
//! next; a press held longer than [`HOLD`] ends it on release, as a radio's
//! does. Its words go to the terminal or the text field that had the keys,
//! and from anywhere else, the world above all, to the terminal in front: a
//! person says what to change while looking at it. They are typed there and
//! never sent. Words that have no place left to go are put on the clipboard
//! rather than lost.
//!
//! **Voice** in the bar installs the model and chooses the microphone. Until
//! the model is installed, the key opens that panel and records nothing.

use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};
use localgpt_audio_models::catalog::SPEECH;
use localgpt_world_agent::paths::Dirs;

use super::audio::Audio;
use super::document::Document;
use super::keys::Where;
use super::terminals::{Terminals, shorten};
use super::theme;
use crate::voice::{Hands, Phase, RUNS_HERE, Target, Voice, mic};
use crate::webui::link::ShellEnd;

/// A press held this long is a hold: it ends on release.
const HOLD: Duration = Duration::from_millis(400);
/// A field that lost the keys to a click on the pill is given them back, and
/// has this many frames to take them before the words go elsewhere.
const FIELD_FRAMES: u8 = 4;

/// The key, as it is written.
pub const KEY: &str = "Shift+⌘E";

/// The key's letter, and whether these are its modifiers.
fn chord(m: egui::Modifiers) -> bool {
    m.matches_exact(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT)
}

/// The panel is opened by the key as well as by its button.
fn panel_id() -> egui::Id {
    egui::Id::unique("the voice panel")
}

pub struct Speak {
    voice: Voice,
    /// When the key went down, while it is.
    held: Option<Instant>,
    /// Where the dictation is typed has the keys, or nothing did when it
    /// began, so it has them after a click on the pill: Enter goes there.
    has_keys: bool,
    /// Words written and not put anywhere yet, and for how many frames.
    waiting: Option<(Target, String, u8)>,
    /// The dictation has put words where it began.
    landed: bool,
    /// Its words that had nowhere to go, all of them, on the clipboard.
    missed: String,
    /// The microphones, listed when the panel opened.
    devices: Option<Vec<mic::Device>>,
}

impl Speak {
    pub fn new(ctx: &egui::Context) -> Self {
        let ctx = ctx.clone();
        let kept = Dirs::resolve().map(|dirs| dirs.state.join("app-voice.json"));
        Self::with(Voice::new(
            Hands::default(),
            std::sync::Arc::new(move || ctx.request_repaint()),
            kept,
        ))
    }

    fn with(voice: Voice) -> Self {
        Self {
            voice,
            held: None,
            has_keys: false,
            waiting: None,
            landed: false,
            missed: String::new(),
            devices: None,
        }
    }

    /// The key and the words, before any panel draws: `holder` is who had
    /// the keys as the last frame left them.
    pub fn frame(
        &mut self,
        ctx: &egui::Context,
        holder: Where,
        terminals: &mut Terminals,
        document: &Document,
        end: &ShellEnd,
    ) {
        if !RUNS_HERE {
            return;
        }
        let now = Instant::now();
        let (pressed, released) = self.keys(ctx);
        if pressed {
            if self.voice.busy() {
                self.held = None;
                self.done(ctx, terminals);
            } else {
                self.held = Some(now);
                self.start(ctx, holder, terminals);
            }
        }
        if released && self.held.take().is_some_and(|at| now - at >= HOLD) {
            self.done(ctx, terminals);
        }
        if std::mem::take(&mut terminals.microphone_pressed) {
            if self.voice.busy() {
                self.done(ctx, terminals);
            } else {
                // The press on the button took the keys from the grid, and
                // `start` gives them back.
                self.start(ctx, Where::Terminal, terminals);
            }
        }
        for (target, text) in self.voice.tick(now) {
            match &mut self.waiting {
                Some((_, words, _)) => {
                    words.push(' ');
                    words.push_str(&text);
                }
                none => *none = Some((target, text, 0)),
            }
        }
        self.land(ctx, terminals, document, end);
        terminals.microphone = Some(self.voice.busy());
    }

    /// Whether the key went down or came up, taken out of what the panels
    /// see: a terminal would send its Ctrl on, and the world act on its
    /// letter.
    fn keys(&self, ctx: &egui::Context) -> (bool, bool) {
        let held = self.held.is_some();
        let (mut pressed, mut released) = (false, false);
        ctx.input_mut(|i| {
            i.events.retain(|event| match event {
                egui::Event::Key {
                    key: egui::Key::E,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } if chord(*modifiers) => {
                    pressed |= !repeat;
                    false
                }
                egui::Event::Key {
                    key: egui::Key::E,
                    pressed: false,
                    ..
                } if held || pressed => {
                    released = true;
                    false
                }
                // The letter's own release may never come with ⌘ held, and a
                // hand that lets go of any of the three has let go.
                egui::Event::ModifiersChanged(now) if held && !chord(*now) => {
                    released = true;
                    true
                }
                _ => true,
            });
        });
        (pressed, released)
    }

    fn start(&mut self, ctx: &egui::Context, holder: Where, terminals: &mut Terminals) {
        if !self.voice.installed() {
            egui::Popup::open_id(ctx, panel_id());
            return;
        }
        let field = matches!(holder, Where::Field | Where::Document | Where::Find)
            .then(|| ctx.memory(|m| m.focused()))
            .flatten();
        let target = field
            .map(Target::Field)
            .or_else(|| Some(Target::Terminal(terminals.front()?.0.to_string())));
        let Some(target) = target else {
            self.voice.say(
                "Open a terminal, or click in a text field, for the words to go to.",
                false,
            );
            return;
        };
        // The world and the timeline keep the keys they have: a hand may be
        // flying while the words go to the terminal.
        self.has_keys = !matches!(holder, Where::World | Where::Canvas | Where::Timeline);
        self.landed = false;
        self.missed.clear();
        self.voice.start(target);
        self.give_back(ctx, terminals);
    }

    /// The person is done speaking.
    fn done(&mut self, ctx: &egui::Context, terminals: &mut Terminals) {
        self.give_back(ctx, terminals);
        self.voice.stop();
    }

    /// The keys, to where the words go, unless the person gave them to
    /// something else since.
    fn give_back(&self, ctx: &egui::Context, terminals: &mut Terminals) {
        if !self.has_keys || ctx.memory(|m| m.focused()).is_some() {
            return;
        }
        match self.voice.view().map(|view| view.target) {
            Some(Target::Terminal(id)) => terminals.take_keys(&id),
            Some(Target::Field(id)) => ctx.memory_mut(|m| m.request_focus(id)),
            None => {}
        }
    }

    /// The words waiting, put where they go.
    fn land(
        &mut self,
        ctx: &egui::Context,
        terminals: &mut Terminals,
        document: &Document,
        end: &ShellEnd,
    ) {
        let Some((target, text, frames)) = self.waiting.take() else {
            return;
        };
        let landed = match &target {
            Target::Terminal(id) => terminals.dictate(id, &text, !self.landed, end),
            Target::Field(id) => match ctx.memory(|m| m.focused()) {
                Some(focused) if focused == *id => {
                    let apart = match document.before_caret(ctx, *id) {
                        Some(before) => !before.is_whitespace(),
                        None => self.landed,
                    };
                    let words = if apart {
                        format!(" {text}")
                    } else {
                        text.clone()
                    };
                    // As typed: the field takes it when it draws, this frame.
                    ctx.input_mut(|i| i.events.push(egui::Event::Text(words)));
                    Ok(())
                }
                None if frames < FIELD_FRAMES => {
                    ctx.memory_mut(|m| m.request_focus(*id));
                    ctx.request_repaint();
                    self.waiting = Some((target, text, frames + 1));
                    return;
                }
                _ => Err("The text field you were speaking to no longer has the keys"),
            },
        };
        match landed {
            Ok(()) => self.landed = true,
            Err(why) => {
                if !self.missed.is_empty() {
                    self.missed.push(' ');
                }
                self.missed.push_str(&text);
                ctx.copy_text(self.missed.clone());
                self.voice
                    .say(format!("{why}, so the words are on the clipboard."), true);
            }
        }
    }

    /// The Voice button in the bar, and its panel.
    pub fn bar(&mut self, ui: &mut egui::Ui, audio: &mut Audio) {
        if !RUNS_HERE {
            return;
        }
        let ink = if self.voice.busy() {
            theme::ACCENT
        } else {
            theme::MUTED
        };
        let button = ui
            .add(egui::Button::new(RichText::new("Voice").color(ink)).frame_when_inactive(false))
            .on_hover_text(format!("Speak instead of typing ({KEY})"));
        let shown = egui::Popup::from_toggle_button_response(&button)
            .id(panel_id())
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::BOTTOM_END)
            .width(380.0)
            .show(|ui| self.panel(ui, audio));
        if shown.is_none() {
            self.devices = None;
        }
    }

    fn panel(&mut self, ui: &mut egui::Ui, audio: &mut Audio) {
        ui.set_width(380.0);
        ui.label(RichText::new("Voice").strong());
        ui.label(
            RichText::new(
                "Speak, and a model on this computer types your words where you were typing: an \
                 agent's terminal, or a text field. They are never sent for you: press Enter \
                 when they read right. What you say stays in this computer's memory, is \
                 written to no file, and goes to no service.",
            )
            .color(theme::MUTED),
        );
        ui.separator();
        audio.model(ui, &SPEECH);
        if !self.voice.installed() {
            return;
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(RichText::new(KEY).monospace().color(theme::INK));
            ui.label(
                RichText::new(
                    "starts it, and again ends it. Held down, it listens until you let go.",
                )
                .color(theme::MUTED),
            );
        });
        ui.add_space(4.0);
        ui.label(RichText::new("Microphone").strong());
        let devices = self.devices.get_or_insert_with(mic::devices);
        let chosen = self.voice.microphone().map(str::to_string);
        let mut pick = chosen.clone();
        // One to a row rather than a menu: a popup opened from this one
        // would close it.
        egui::ScrollArea::vertical()
            .max_height(160.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.radio_value(&mut pick, None, "The system's");
                for device in devices.iter() {
                    // Its start says which it is, not its end.
                    let mut name: String = device.name.chars().take(44).collect();
                    if name.len() < device.name.len() {
                        name.push('…');
                    }
                    ui.radio_value(&mut pick, Some(device.id.clone()), name);
                }
                if let Some(id) = &chosen
                    && !devices.iter().any(|d| d.id == *id)
                {
                    let away =
                        RichText::new("The one you chose, not connected").color(theme::FAINT);
                    ui.radio_value(&mut pick, chosen.clone(), away);
                }
            });
        if pick != chosen {
            self.voice.choose(pick);
        }
    }

    /// The pill at the foot of the window: what is happening while a
    /// dictation is on, and for a few seconds what went wrong with one.
    pub fn pill(&mut self, ctx: &egui::Context, terminals: &mut Terminals) {
        let (view, notice) = (self.voice.view(), self.voice.notice().cloned());
        if view.is_none() && notice.is_none() {
            return;
        }
        let (mut stop, mut cancel, mut dismiss) = (false, false, false);
        egui::Area::new(egui::Id::unique("the voice pill"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -40.0))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::RAISED)
                    .stroke(egui::Stroke::new(1.0, theme::LINE))
                    .corner_radius(10.0)
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_max_width(460.0);
                        if let Some(view) = &view {
                            ui.horizontal(|ui| {
                                meter(ui, view.phase, view.level);
                                ui.label(RichText::new(status(view.phase, view.loading)).strong());
                                let to = match &view.target {
                                    Target::Terminal(id) => {
                                        shorten(terminals.label(id).unwrap_or("Terminal"), 28)
                                    }
                                    Target::Field(_) => "the text field".to_string(),
                                };
                                ui.label(RichText::new(format!("to {to}")).color(theme::MUTED));
                                let s = view.elapsed.as_secs();
                                ui.label(
                                    RichText::new(format!("{}:{:02}", s / 60, s % 60))
                                        .monospace()
                                        .color(theme::FAINT),
                                );
                                if view.phase != Phase::Finishing {
                                    stop = ui
                                        .small_button("Done")
                                        .on_hover_text(format!("Write the rest ({KEY})"))
                                        .clicked();
                                }
                                cancel = ui
                                    .small_button("×")
                                    .on_hover_text("Stop, and drop what isn't written yet")
                                    .clicked();
                            });
                        }
                        if let Some(notice) = &notice {
                            ui.horizontal(|ui| {
                                let ink = if notice.bad {
                                    theme::DANGER
                                } else {
                                    theme::INK
                                };
                                ui.add(
                                    egui::Label::new(RichText::new(&notice.text).color(ink)).wrap(),
                                );
                                if view.is_none() {
                                    dismiss = ui.small_button("×").on_hover_text("Close").clicked();
                                }
                            });
                        }
                    });
            });
        if stop {
            self.done(ctx, terminals);
        }
        if cancel {
            self.give_back(ctx, terminals);
            self.voice.cancel();
            self.waiting = None;
        }
        if dismiss {
            self.voice.dismiss();
        }
    }
}

fn status(phase: Phase, loading: bool) -> &'static str {
    match (phase, loading) {
        (Phase::Opening, _) => "Opening the microphone",
        // What is said meanwhile is kept, so it says to go on.
        (Phase::Listening, true) => "Listening, the model is loading",
        (Phase::Listening, false) => "Listening",
        (Phase::Finishing, _) => "Writing the rest",
    }
}

/// Five bars that move with the voice: whether it is heard at all.
fn meter(ui: &mut egui::Ui, phase: Phase, level: f32) {
    const SHAPE: [f32; 5] = [0.45, 0.8, 1.0, 0.7, 0.4];
    let (rect, _) = ui.allocate_exact_size(egui::vec2(22.0, 16.0), egui::Sense::hover());
    let ink = if phase == Phase::Listening {
        theme::DANGER
    } else {
        theme::FAINT
    };
    for (i, shape) in SHAPE.iter().enumerate() {
        let height = 3.0 + 13.0 * level * shape;
        let x = rect.left() + 2.0 + i as f32 * 4.5;
        let bar =
            egui::Rect::from_center_size(egui::pos2(x, rect.center().y), egui::vec2(2.5, height));
        ui.painter().rect_filled(bar, 1.25, ink);
    }
}

/// The microphone button in the terminals' strip, drawn rather than typeset:
/// egui's fonts have no microphone.
pub(super) fn button(ui: &mut egui::Ui, on: bool) -> egui::Response {
    let size = egui::vec2(20.0, ui.spacing().interact_size.y);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let hint = if on {
        format!("Done speaking ({KEY})")
    } else {
        format!("Speak into this terminal ({KEY})")
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Speak"));
    let ink = if on {
        theme::DANGER
    } else {
        ui.style().interact(&response).text_color()
    };
    microphone(ui.painter(), rect.center(), ink);
    response.on_hover_text(hint)
}

fn microphone(painter: &egui::Painter, at: egui::Pos2, ink: Color32) {
    let line = egui::Stroke::new(1.3, ink);
    let head = egui::Rect::from_center_size(at - egui::vec2(0.0, 2.5), egui::vec2(5.0, 8.5));
    painter.rect_filled(head, 2.5, ink);
    // The cradle under it, half a circle, and its stand.
    let cradle: Vec<egui::Pos2> = (0..=10)
        .map(|i| {
            let turn = std::f32::consts::PI * i as f32 / 10.0;
            at + egui::vec2(-turn.cos() * 4.8, -1.0 + turn.sin() * 4.8)
        })
        .collect();
    painter.add(egui::Shape::line(cradle, line));
    let foot = at + egui::vec2(0.0, 3.8);
    painter.line_segment([foot, foot + egui::vec2(0.0, 2.7)], line);
    painter.line_segment(
        [foot + egui::vec2(-2.5, 2.7), foot + egui::vec2(2.5, 2.7)],
        line,
    );
}

#[cfg(test)]
pub mod tests {
    use std::sync::mpsc::{Receiver, channel};

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use localgpt_audio_models::dictation::{PROTOCOL, Say};

    use super::*;
    use crate::voice::tests::{Played, says, voice};
    use crate::webui::FromPage;

    /// One that never opens a microphone, for the other panels' tests.
    pub fn silent() -> Speak {
        Speak::with(voice(Err("no microphone in a test")).0)
    }

    /// The window as far as a dictation sees it: terminals, a text field, and
    /// the pill over them.
    struct Window {
        speak: Speak,
        terminals: Option<Terminals>,
        document: Document,
        text: String,
        focus_text: bool,
        end: ShellEnd,
        /// The clipboard, as last written.
        copied: Option<String>,
        audio: Audio,
    }

    fn window() -> (Harness<'static, Window>, Receiver<FromPage>, Played) {
        let (voice, played) = voice(Ok(vec![vec![0.1; 320]]));
        let (asks, asked) = channel();
        let (_tell, events) = channel();
        let window = Window {
            speak: Speak::with(voice),
            terminals: None,
            document: Document::new(),
            text: String::new(),
            focus_text: false,
            end: ShellEnd { events, asks },
            copied: None,
            audio: Audio::default(),
        };
        let harness = Harness::builder()
            .with_size(egui::vec2(700.0, 600.0))
            .allow_missing_glyphs()
            .build_ui_state(
                |ui, w: &mut Window| {
                    let ctx = ui.ctx().clone();
                    let terminals = w
                        .terminals
                        .get_or_insert_with(|| Terminals::new(&ctx, false));
                    let holder = if terminals.has_keys(&ctx) {
                        Where::Terminal
                    } else if ctx.text_edit_focused() {
                        Where::Field
                    } else {
                        Where::Anywhere
                    };
                    w.speak.frame(&ctx, holder, terminals, &w.document, &w.end);
                    w.speak.bar(ui, &mut w.audio);
                    let name = ui.label("A field");
                    let field = ui.text_edit_singleline(&mut w.text).labelled_by(name.id);
                    if std::mem::take(&mut w.focus_text) {
                        field.request_focus();
                    }
                    let rest = egui::vec2(ui.available_width(), 380.0);
                    ui.allocate_ui(rest, |ui| {
                        ui.set_min_size(rest);
                        terminals.ui(ui, &w.end);
                    });
                    w.speak.pill(&ctx, terminals);
                    let copied = ctx.output(|o| {
                        o.commands.iter().find_map(|c| match c {
                            egui::OutputCommand::CopyText(text) => Some(text.clone()),
                            _ => None,
                        })
                    });
                    w.copied = copied.or(w.copied.take());
                },
                window,
            );
        (harness, asked, played)
    }

    const CHORD: egui::Modifiers = egui::Modifiers {
        shift: true,
        ..egui::Modifiers::COMMAND
    };

    fn key(harness: &mut Harness<'_, Window>, pressed: bool) {
        harness.event(egui::Event::Key {
            key: egui::Key::E,
            physical_key: Some(egui::Key::E),
            pressed,
            repeat: false,
            modifiers: CHORD,
        });
        harness.run_steps(1);
    }

    fn tap(harness: &mut Harness<'_, Window>) {
        key(harness, true);
        key(harness, false);
    }

    fn phase(harness: &Harness<'_, Window>) -> Option<Phase> {
        harness.state().speak.voice.view().map(|v| v.phase)
    }

    /// Frames until the microphone's thread has opened it.
    fn listening(harness: &mut Harness<'_, Window>) {
        for _ in 0..500 {
            if phase(harness) == Some(Phase::Listening) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
            harness.run_steps(1);
        }
        panic!("never listened: {:?}", phase(harness));
    }

    fn phrase(played: &Played, id: u64, text: &str) {
        let text = text.to_string();
        says(played, Say::Phrase { id, text });
    }

    fn typed(asked: &Receiver<FromPage>) -> Vec<String> {
        asked
            .try_iter()
            .filter_map(|ask| match ask {
                FromPage::TermInput { data, .. } => Some(data),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_tap_speaks_into_the_terminal_until_the_next() {
        let (mut harness, asked, played) = window();
        harness.run_steps(2);
        harness.get_by_label("+").click();
        harness.run_steps(3);
        tap(&mut harness);
        listening(&mut harness);
        assert!(harness.query_by_label("to Terminal").is_some());
        says(&played, Say::Ready { protocol: PROTOCOL });
        phrase(&played, 1, "Make the tower taller.");
        harness.run_steps(2);
        phrase(&played, 1, "And red.");
        harness.run_steps(2);
        tap(&mut harness);
        assert_eq!(phase(&harness), Some(Phase::Finishing));
        says(&played, Say::Done { id: 1 });
        harness.run_steps(2);
        assert_eq!(phase(&harness), None);
        assert!(harness.query_by_label("to Terminal").is_none(), "no pill");
        // The words and nothing else: neither the key nor an Enter. The test
        // echoes nothing, so its cursor stays at the start of the line.
        assert_eq!(typed(&asked), ["Make the tower taller.", "And red."]);
        // Enter is the person's.
        harness.key_press(egui::Key::Enter);
        harness.run_steps(1);
        assert_eq!(typed(&asked), ["\r"]);
    }

    #[test]
    fn a_held_key_ends_it_when_let_go() {
        for letter in [true, false] {
            let (mut harness, _asked, _played) = window();
            harness.run_steps(2);
            harness.get_by_label("+").click();
            harness.run_steps(3);
            key(&mut harness, true);
            listening(&mut harness);
            std::thread::sleep(HOLD);
            // The letter let go, or with ⌘ held on a Mac, only the ⌘.
            if letter {
                key(&mut harness, false);
            } else {
                harness.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
                harness.run_steps(1);
            }
            assert_eq!(phase(&harness), Some(Phase::Finishing));
        }
    }

    #[test]
    fn words_go_into_the_field_that_had_the_keys() {
        let (mut harness, asked, played) = window();
        harness.state_mut().focus_text = true;
        harness.run_steps(2);
        tap(&mut harness);
        listening(&mut harness);
        phrase(&played, 1, "A harbour");
        harness.run_steps(2);
        phrase(&played, 1, "at dusk.");
        harness.run_steps(2);
        assert_eq!(harness.state().text, "A harbour at dusk.");
        assert!(typed(&asked).is_empty());
        // A click on Done takes the keys from the field, and it has them
        // back for the last words.
        harness.get_by_label("Done").click();
        harness.run_steps(3);
        assert_eq!(phase(&harness), Some(Phase::Finishing));
        phrase(&played, 1, "Rain.");
        says(&played, Say::Done { id: 1 });
        harness.run_steps(4);
        assert_eq!(harness.state().text, "A harbour at dusk. Rain.");
        harness.event(egui::Event::Text(" Snow.".into()));
        harness.run_steps(1);
        assert_eq!(harness.state().text, "A harbour at dusk. Rain. Snow.");
    }

    #[test]
    fn words_with_no_place_left_go_to_the_clipboard() {
        let (mut harness, asked, played) = window();
        harness.run_steps(2);
        harness.get_by_label("+").click();
        harness.run_steps(3);
        tap(&mut harness);
        listening(&mut harness);
        // The tab's own ×, drawn before the pill's.
        harness.get_all_by_label("×").next().unwrap().click();
        harness.run_steps(2);
        phrase(&played, 1, "One.");
        harness.run_steps(2);
        phrase(&played, 1, "Two.");
        harness.run_steps(2);
        assert!(typed(&asked).is_empty());
        assert_eq!(harness.state().copied.as_deref(), Some("One. Two."));
        let _ = harness.get_by_label_contains("on the clipboard");
    }

    #[test]
    fn with_nowhere_to_type_or_no_model_it_records_nothing() {
        let (mut harness, _asked, played) = window();
        harness.run_steps(2);
        tap(&mut harness);
        harness.run_steps(2);
        assert_eq!(phase(&harness), None);
        assert!(played.borrow().is_none(), "no listener was started");
        let _ = harness.get_by_label_contains("Open a terminal");
        // Without the model, the key opens the panel that installs it.
        let hands = Hands {
            installed: Box::new(|| false),
            listener: Box::new(|_| panic!("a listener without a model")),
            microphone: Box::new(|_| panic!("a microphone without a model")),
        };
        let voice = Voice::new(hands, std::sync::Arc::new(|| {}), None);
        harness.state_mut().speak = Speak::with(voice);
        tap(&mut harness);
        harness.run_steps(2);
        let _ = harness.get_by_label(SPEECH.name);
        assert!(harness.query_by_label("Microphone").is_none());
    }

    #[test]
    fn the_strips_microphone_speaks_and_leaves_the_terminal_the_keys() {
        let (mut harness, asked, played) = window();
        harness.run_steps(2);
        harness.get_by_label("+").click();
        harness.run_steps(3);
        harness.get_by_label("Speak").click();
        harness.run_steps(2);
        listening(&mut harness);
        phrase(&played, 1, "Hello.");
        harness.run_steps(2);
        harness.get_by_label("Speak").click();
        harness.run_steps(2);
        assert_eq!(phase(&harness), Some(Phase::Finishing));
        harness.event(egui::Event::Text("!".into()));
        harness.run_steps(2);
        assert_eq!(typed(&asked), ["Hello.", "!"]);
    }

    #[test]
    fn the_keys_go_where_the_words_do_unless_a_hand_took_them() {
        let (mut harness, asked, played) = window();
        harness.run_steps(2);
        harness.get_by_label("+").click();
        harness.run_steps(3);
        // Nothing has the keys: the terminal takes them, so Enter sends what
        // was said.
        harness
            .ctx
            .memory_mut(|m| m.focused().map(|id| m.surrender_focus(id)));
        harness.run_steps(1);
        tap(&mut harness);
        listening(&mut harness);
        phrase(&played, 1, "Hello.");
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(1);
        assert_eq!(typed(&asked), ["Hello.", "\r"]);
        // The person goes to the field meanwhile, and keeps it.
        harness.state_mut().focus_text = true;
        harness.run_steps(2);
        tap(&mut harness);
        assert_eq!(phase(&harness), Some(Phase::Finishing));
        harness.event(egui::Event::Text("mine".into()));
        harness.run_steps(2);
        assert_eq!(harness.state().text, "mine");
        assert!(typed(&asked).is_empty());
    }
}
