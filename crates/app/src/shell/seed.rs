//! The Seed button in the bar, and the panel under it: the seed world on the
//! canvas (its number, its share code, its program's own numbers to turn),
//! another number, a code to open, the seed worlds this world's history
//! keeps, and an idea in words for the agent in the terminal
//! (`crates/app/src/seed.rs`).
//!
//! The idea is only typed: the panel hands the shell a line to paste into
//! the terminal in front, or puts it on the clipboard. Whoever runs there
//! reads it when the person presses Enter.

use eframe::egui::{self, RichText};
use localgpt_gen::gen3d::seed::{MadeRow, Standing};

use super::bar::since;
use super::state::State;
use super::theme;
use crate::webui::FromPage;
use crate::webui::link::ShellEnd;

/// How many of the worlds made are listed.
const MADE_SHOWN: usize = 12;

#[derive(Default)]
pub struct Seed {
    idea: String,
    code: String,
    /// A number held in the hand, until it is let go of.
    held: Option<(String, f64)>,
    /// What the idea became, for the terminal in front.
    typed: Option<String>,
}

/// What an agent is asked, in one line: a shell with no agent in it must not
/// take the first line and run it.
fn request(idea: &str) -> String {
    let idea = idea.split_whitespace().collect::<Vec<_>>().join(" ");
    format!(
        "Make a seed world, a place to walk in, from this idea: {idea}. First run \
         localgpt world seed guide, which says how to write one, check it and put it in \
         this world. Give the idea as the change's message."
    )
}

impl Seed {
    /// A line for the terminal in front, once.
    pub fn take_typed(&mut self) -> Option<String> {
        self.typed.take()
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, state: &State, end: &ShellEnd) {
        let here = state.seed.as_ref().and_then(|s| s.world.here.as_ref());
        let label = here.map_or("Seed".to_string(), |h| format!("Seed · {}", h.number));
        let button = ui
            .add(
                egui::Button::new(RichText::new(label).color(theme::MUTED))
                    .frame_when_inactive(false),
            )
            .on_hover_text("A place to walk in, from a number, a share code or an idea");
        egui::Popup::from_toggle_button_response(&button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::BOTTOM_END)
            .width(360.0)
            .show(|ui| self.panel(ui, state, end));
    }

    fn panel(&mut self, ui: &mut egui::Ui, state: &State, end: &ShellEnd) {
        ui.set_width(360.0);
        let view = state.seed.as_deref().cloned().unwrap_or_default();
        match &view.world.here {
            Some(here) => self.here(ui, here, end),
            None => {
                ui.strong("Seed worlds");
                ui.label(
                    RichText::new(
                        "A whole place to walk in, from one number. The same number makes \
                         the same place on every computer.",
                    )
                    .color(theme::MUTED),
                );
            }
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let hint = if view.canvas {
                "Another place from the same settings; what a hand changed stays"
            } else {
                "A place from a number of chance's, in a window of its own"
            };
            if ui.button("New number").on_hover_text(hint).clicked() {
                end.ask(FromPage::SeedNumber);
            }
            if view.world.here.is_some() {
                let (label, hint) = if view.walking {
                    ("Fly", "Lift off the ground (Tab)")
                } else {
                    ("Walk", "Set down on the ground (Tab)")
                };
                if ui.button(label).on_hover_text(hint).clicked() {
                    end.ask(FromPage::SeedWalk { on: !view.walking });
                }
            }
            if view.world.building {
                ui.spinner();
            }
        });
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.code)
                    .hint_text("A share code or a number")
                    .desired_width(280.0),
            );
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let given = !self.code.trim().is_empty();
            let open = ui.add_enabled(given, egui::Button::new("Go"));
            if given && (open.clicked() || entered) {
                end.ask(FromPage::SeedOpen {
                    code: std::mem::take(&mut self.code).trim().to_string(),
                });
            }
        });
        if let Some(note) = &view.note {
            ui.label(RichText::new(note).color(theme::FAINT));
        }
        if view.canvas {
            ui.separator();
            self.idea(ui);
        }
        if !view.world.made.is_empty() {
            ui.separator();
            made(ui, &view.world.made, end);
        }
    }

    /// The world on the canvas.
    fn here(&mut self, ui: &mut egui::Ui, here: &Standing, end: &ShellEnd) {
        ui.horizontal(|ui| {
            ui.strong(&here.name);
            ui.label(RichText::new(format!("number {}", here.number)).color(theme::MUTED));
        });
        ui.horizontal(|ui| {
            let copy = ui.button("Copy code").on_hover_text(
                "Rebuilds this place anywhere: here, on the command line, on another computer",
            );
            if copy.clicked() {
                ui.ctx().copy_text(here.code.clone());
            }
            ui.add(
                egui::Label::new(RichText::new(&here.code).monospace().color(theme::FAINT))
                    .truncate(),
            );
        });
        if !here.settings.is_empty() {
            ui.add_space(4.0);
            egui::Grid::new("a seed world's numbers")
                .num_columns(4)
                .show(ui, |ui| {
                    for (i, (name, value)) in here.settings.iter().enumerate() {
                        ui.label(RichText::new(name).color(theme::MUTED));
                        self.number(ui, name, *value, end);
                        if i % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
        }
        if !here.kept.is_empty() {
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "Changed by hand, so still here though the program no longer makes them: {}",
                    here.kept.join(", ")
                ))
                .color(theme::MUTED),
            );
        }
        for note in &here.notes {
            ui.colored_label(theme::DANGER, note);
        }
    }

    /// One of the program's own numbers: a drag or a typed value, committed
    /// when let go of, as one entry.
    fn number(&mut self, ui: &mut egui::Ui, name: &str, value: f64, end: &ShellEnd) {
        let held = self.held.as_ref().filter(|(n, _)| n == name).map(|h| h.1);
        let mut now = held.unwrap_or(value);
        let whole = value.fract() == 0.0;
        let drag = egui::DragValue::new(&mut now)
            .speed(if whole { 0.1 } else { 0.01 })
            .max_decimals(if whole { 0 } else { 2 });
        let field = ui.add(drag);
        if field.changed() {
            self.held = Some((name.to_string(), now));
        }
        let entered = ui.input(|i| i.key_pressed(egui::Key::Enter));
        let let_go = field.drag_stopped() || field.lost_focus() || entered;
        if let_go && let Some((name, value_now)) = self.held.take_if(|(n, _)| n == name) {
            // As fine as it shows, so the number in the history is the one
            // that was read.
            let to = if whole {
                value_now.round()
            } else {
                (value_now * 100.0).round() / 100.0
            };
            if to != value {
                end.ask(FromPage::SeedSet { name, value: to });
            }
        }
    }

    fn idea(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("From an idea").strong());
        ui.add(
            egui::TextEdit::multiline(&mut self.idea)
                .hint_text("A night market on stilts over a glowing swamp")
                .desired_rows(2)
                .desired_width(f32::INFINITY),
        );
        ui.horizontal(|ui| {
            let given = !self.idea.trim().is_empty();
            if ui
                .add_enabled(given, egui::Button::new("Put it in the terminal"))
                .on_hover_text("Typed into the terminal in front, not sent: press Enter there")
                .clicked()
            {
                self.typed = Some(request(&self.idea));
                egui::Popup::close_all(ui.ctx());
            }
            if ui.add_enabled(given, egui::Button::new("Copy")).clicked() {
                ui.ctx().copy_text(request(&self.idea));
            }
        });
        ui.label(
            RichText::new("The agent you run in the terminal writes the place.")
                .color(theme::FAINT),
        );
    }
}

/// The seed worlds the history keeps, newest first; one clicked is shown.
fn made(ui: &mut egui::Ui, rows: &[MadeRow], end: &ShellEnd) {
    ui.label(RichText::new("Made here").strong());
    for row in rows.iter().rev().take(MADE_SHOWN) {
        let what = match &row.message {
            Some(message) => format!("{} · {} · {message}", row.name, row.number),
            None => format!("{} · {}", row.name, row.number),
        };
        ui.horizontal(|ui| {
            let button = egui::Button::selectable(row.here, what).truncate();
            let width = ui.available_width() - 80.0;
            let shown = ui
                .add_sized([width, 20.0], button)
                .on_hover_text(format!("Show it, as {} made it", row.author));
            if shown.clicked() && !row.here {
                end.ask(FromPage::Seek {
                    id: Some(row.entry.clone()),
                });
            }
            ui.label(RichText::new(since(row.at_ms)).small().color(theme::FAINT));
        });
    }
    if rows.len() > MADE_SHOWN {
        let more = format!(
            "and {} before them, in the history",
            rows.len() - MADE_SHOWN
        );
        ui.label(RichText::new(more).small().color(theme::FAINT));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use localgpt_gen::gen3d::seed::SeedView;

    use super::*;
    use crate::seed::SeedPanelView;

    struct Panel {
        seed: Seed,
        state: State,
        end: ShellEnd,
    }

    fn standing() -> SeedPanelView {
        let row = |entry: &str, number, here| MadeRow {
            entry: entry.into(),
            name: "Mill village".into(),
            number,
            author: "yi".into(),
            message: None,
            at_ms: 0,
            here,
        };
        SeedPanelView {
            canvas: true,
            walking: true,
            world: SeedView {
                here: Some(Standing {
                    name: "Mill village".into(),
                    number: 7,
                    code: "7-abcdefgh".into(),
                    settings: vec![("houses".into(), 8.0)],
                    kept: vec!["mill-village/house-9".into()],
                    notes: Vec::new(),
                }),
                building: false,
                made: vec![row("e1", 5, false), row("e2", 7, true)],
            },
            note: None,
        }
    }

    #[test]
    fn the_panel_asks_for_numbers_codes_and_the_worlds_made() {
        let (asks, asked) = channel();
        let (_tell, events) = channel();
        let panel = Panel {
            seed: Seed::default(),
            state: State {
                seed: Some(Box::new(standing())),
                ..State::default()
            },
            end: ShellEnd { events, asks },
        };
        let mut harness = Harness::builder()
            .with_size(egui::vec2(700.0, 700.0))
            .build_ui_state(
                |ui, panel: &mut Panel| panel.seed.ui(ui, &panel.state, &panel.end),
                panel,
            );
        harness.run_steps(2);
        harness.get_by_label("Seed · 7").click();
        harness.run_steps(2);

        harness.get_by_label("New number").click();
        harness.run_steps(2);
        harness.get_by_label("Fly").click();
        harness.run_steps(2);
        harness.get_by_label("Mill village · 5").click();
        harness.run_steps(2);
        harness.state_mut().seed.code = " 7-abcdefgh ".into();
        harness.run_steps(2);
        harness.get_by_label("Go").click();
        harness.run_steps(2);
        assert_eq!(
            asked.try_iter().collect::<Vec<_>>(),
            [
                FromPage::SeedNumber,
                FromPage::SeedWalk { on: false },
                FromPage::Seek {
                    id: Some("e1".into())
                },
                FromPage::SeedOpen {
                    code: "7-abcdefgh".into()
                },
            ]
        );
        // What a hand changed and the program dropped is named.
        assert!(
            harness
                .query_by_label_contains("mill-village/house-9")
                .is_some()
        );

        // An idea goes to the terminal as one line, and is asked of no one.
        harness.state_mut().seed.idea = "a market\non stilts".into();
        harness.run_steps(2);
        harness.get_by_label("Put it in the terminal").click();
        harness.run_steps(2);
        let typed = harness.state_mut().seed.take_typed().unwrap();
        assert!(typed.contains("a market on stilts") && !typed.contains('\n'));
        assert_eq!(asked.try_iter().count(), 0);
    }
}
