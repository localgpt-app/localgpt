//! The window's keys as data: where each works, the keys, what they do,
//! and when they apply. Three things read the one table: the key map, a
//! list of every key opened from the bar's **Keys** or with `?`; the hint
//! strip under the panels, a line of the few keys that apply right now; and
//! the user docs' keys table (`website/content/docs/app.md`), which a test
//! holds to it row for row.
//!
//! The table describes the keys; it binds none. Each row is what a handler
//! does, and names it: the timeline's in `timeline.rs`, the document's in
//! `document.rs`, the terminals' in `terminal.rs`, and the world's in Gen,
//! which the world panel hands every key while it has them (`world.rs`):
//! flying in `gen3d/plugin.rs`, selecting in `inspector`, editing a live
//! canvas in `gen3d/canvas_edit.rs`, looking through shots in
//! `gen3d/shots.rs`, a proposal in `gen3d/live.rs`. A key changed there is
//! changed here, and the docs' test then says what the docs must say.
//!
//! The strip knows what the shell knows: which panel has the keys, the
//! selection, a live canvas, a proposal waiting, a clock, shots. It does not
//! know whether the canvas snaps (Y) or turns its handles to the entity's own
//! axes (L): it names the keys without saying which way they are.

use eframe::egui::{self, RichText};

use super::state::State;
use super::theme;
use crate::timeline::TrackView;

/// Where a key works: the panel that has the keys, as the window gives
/// them, to where the last click went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Where {
    /// Nothing that types has the keys, except for a row that says it works
    /// where something does.
    Anywhere,
    /// The world, in any mode.
    World,
    /// The world, on a live canvas: the person's edits.
    Canvas,
    Timeline,
    /// The document's text.
    Document,
    /// The document's find bar.
    Find,
    /// A text field, the document's text among them.
    Field,
    Terminal,
}

impl Where {
    /// In the order the key map and the docs list them.
    pub const ALL: [Where; 8] = [
        Where::Anywhere,
        Where::World,
        Where::Canvas,
        Where::Timeline,
        Where::Document,
        Where::Find,
        Where::Field,
        Where::Terminal,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Where::Anywhere => "Anywhere",
            Where::World => "World",
            Where::Canvas => "Live canvas",
            Where::Timeline => "Timeline",
            Where::Document => "Document",
            Where::Find => "Find bar",
            Where::Field => "Text fields",
            Where::Terminal => "Terminal",
        }
    }
}

/// When a row applies, beyond its panel having the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Always,
    /// Something is selected.
    Selection,
    /// Two things or more are selected.
    Several,
    /// An agent's proposal waits for the person.
    Proposal,
    /// The world has shots to look through.
    Shots,
    /// The world keeps time: the timeline's keys need a clock.
    Clock,
    /// This computer can run the speech model.
    Voice,
}

impl When {
    /// How much it says about now: the strip shows the most particular
    /// first.
    fn rank(self) -> u8 {
        match self {
            When::Proposal => 4,
            When::Several => 3,
            When::Selection => 2,
            When::Shots => 1,
            When::Always | When::Clock | When::Voice => 0,
        }
    }
}

/// One row of the table.
#[derive(Debug)]
pub struct Row {
    pub at: Where,
    /// Each key or gesture, as the docs print it in bold.
    pub keys: &'static [&'static str],
    pub does: &'static str,
    pub when: When,
    /// A few words for the strip; a row without them is only in the map.
    pub hint: Option<&'static str>,
}

impl Row {
    /// Whether this computer has it at all: the map leaves out what it
    /// cannot run.
    fn here(&self) -> bool {
        self.when != When::Voice || crate::voice::RUNS_HERE
    }
}

const fn row(
    at: Where,
    keys: &'static [&'static str],
    does: &'static str,
    when: When,
    hint: Option<&'static str>,
) -> Row {
    Row {
        at,
        keys,
        does,
        when,
        hint,
    }
}

use When::*;
use Where::*;

/// Every key the window has. Each row is checked against its handler.
pub const KEYS: &[Row] = &[
    // shell/mod.rs and this file.
    row(
        Anywhere,
        &["?"],
        "Open or close this list of keys (Esc closes it too); not while a field, the document or a terminal has the keys",
        Always,
        None,
    ),
    // shell/voice.rs: Speak::frame.
    row(
        Anywhere,
        &[super::voice::KEY],
        "Speak: your words are typed where you were typing, and never sent. Again ends it; so does letting go of it held down",
        Voice,
        Some("speak"),
    ),
    // gen3d/plugin.rs: fly_cam_movement, fly_cam_look, fly_cam_scroll_speed.
    row(
        World,
        &["W A S D"],
        "Fly forward, left, back and right (not while looking through a shot)",
        Always,
        Some("fly"),
    ),
    row(
        World,
        &["Space", "Q"],
        "Rise, descend",
        Always,
        Some("up, down"),
    ),
    row(World, &["Right-drag"], "Look around", Always, Some("look")),
    row(
        World,
        &["⌥ + right-drag"],
        "Orbit the camera around the selection",
        Always,
        None,
    ),
    row(World, &["Wheel"], "Fly faster or slower", Always, None),
    // inspector: on_mesh_clicked, deselect_on_escape; on a live canvas,
    // canvas_edit.rs's picking edits and key_edits do the same.
    row(
        World,
        &["Click", "Shift-click", "⌘-click"],
        "Select a thing; with Shift or ⌘, add it to the selection or take it out",
        Always,
        None,
    ),
    row(
        World,
        &["Esc"],
        "Clear the selection",
        Selection,
        Some("deselect"),
    ),
    // gen3d/live.rs: review_keys.
    row(
        Canvas,
        &["Enter", "Esc"],
        "Accept or reject an agent's proposal, with review on (LOCALGPT_REVIEW=1)",
        Proposal,
        Some("accept, reject"),
    ),
    // gen3d/shots.rs: look_through_keys.
    row(
        Canvas,
        &["1–9"],
        "Look through a shot by its number; Esc hands the free camera back",
        Shots,
        Some("look through a shot"),
    ),
    // canvas_edit.rs: picking_edits, handle_edits.
    row(
        Canvas,
        &["Drag"],
        "Move what is dragged along the ground; with ⌥ held, up and down",
        Always,
        None,
    ),
    row(
        Canvas,
        &["Drag on nothing", "Shift-drag"],
        "Select what the box encloses; with Shift, add it to the selection",
        Always,
        None,
    ),
    row(
        Canvas,
        &["Drag a handle"],
        "Move along an axis (an arrow), turn about one (a ring), scale (the cube)",
        Selection,
        None,
    ),
    row(
        Canvas,
        &["⌥-drag an arrow"],
        "Scale along the thing's own matching axis",
        Selection,
        None,
    ),
    row(
        Canvas,
        &["⌘ while dragging"],
        "Snap the other way from Y",
        Selection,
        None,
    ),
    // canvas_edit.rs: key_edits, key_edit.
    row(
        Canvas,
        &["← → ↑ ↓"],
        "Nudge the selection one grid step, along the axis nearest the view",
        Selection,
        Some("nudge"),
    ),
    row(
        Canvas,
        &["PgUp", "PgDn"],
        "Nudge the selection up, down",
        Selection,
        None,
    ),
    row(
        Canvas,
        &[",", "."],
        "Turn the selection one angle step left, right",
        Selection,
        Some("turn"),
    ),
    row(
        Canvas,
        &["-", "="],
        "Scale the selection down, up by one step (÷1.1, ×1.1)",
        Selection,
        Some("scale"),
    ),
    row(
        Canvas,
        &["Delete", "Backspace"],
        "Delete the selection, with what is under it",
        Selection,
        Some("delete"),
    ),
    row(
        Canvas,
        &["⌘D"],
        "Duplicate the selection beside it",
        Selection,
        None,
    ),
    row(
        Canvas,
        &["⌘G"],
        "Group the selection under a new empty at its centre",
        Several,
        Some("group"),
    ),
    row(
        Canvas,
        &["Y"],
        "Snapping to the grid and the angle step, on or off",
        Always,
        Some("snap"),
    ),
    row(
        Canvas,
        &["L"],
        "The handles along the world's axes, or the thing's own",
        Always,
        Some("local axes"),
    ),
    row(
        Canvas,
        &["⌘Z"],
        "Undo your own newest change on the branch on screen",
        Always,
        Some("undo"),
    ),
    row(
        Canvas,
        &["⌥⌘Z"],
        "Undo anyone's newest change",
        Always,
        None,
    ),
    row(Canvas, &["Shift+⌘Z"], "Redo your newest undo", Always, None),
    // shell/timeline.rs: Timeline::keys, and its drags.
    row(
        Timeline,
        &["Space"],
        "Play, pause",
        Clock,
        Some("play, pause"),
    ),
    row(
        Timeline,
        &["←", "→"],
        "A beat back or on (a second with no beat grid)",
        Clock,
        Some("a beat"),
    ),
    row(
        Timeline,
        &["Shift+←", "Shift+→"],
        "To the cut before, the cut after",
        Clock,
        Some("a cut"),
    ),
    row(
        Timeline,
        &["Home", "End"],
        "To the start, to the end",
        Clock,
        Some("start, end"),
    ),
    row(
        Timeline,
        &["Enter", "Esc"],
        "Accept or reject an agent's proposal, with review on (LOCALGPT_REVIEW=1)",
        Proposal,
        Some("accept, reject"),
    ),
    row(
        Timeline,
        &["Esc"],
        "Let go of the selected shot; during a drag, let go without writing",
        Clock,
        None,
    ),
    row(Timeline, &["⌥ while dragging"], "No snapping", Clock, None),
    row(
        Timeline,
        &["⌘ + wheel"],
        "Zoom about the pointer",
        Clock,
        None,
    ),
    // shell/document.rs: Document::find_bar.
    row(Document, &["⌘F"], "Find in the text", Always, Some("find")),
    row(
        Find,
        &["Enter", "Shift+Enter"],
        "The next match, the one before",
        Always,
        Some("next, before"),
    ),
    row(
        Find,
        &["Esc"],
        "Close the find bar, back to the text",
        Always,
        Some("close"),
    ),
    // egui's TextEdit.
    row(
        Field,
        &["⌘C", "⌘X", "⌘V"],
        "Copy, cut, paste",
        Always,
        Some("copy, cut, paste"),
    ),
    row(Field, &["⌘A"], "Select all", Always, None),
    row(
        Field,
        &["⌘Z", "Shift+⌘Z"],
        "Undo, redo",
        Always,
        Some("undo, redo"),
    ),
    // shell/terminal.rs: Screen::input, key_bytes.
    row(
        Terminal,
        &["Shift+Enter"],
        "A new line, the way an agent's prompt expects one",
        Always,
        Some("new line"),
    ),
    row(
        Terminal,
        &["⌘C", "⌘V"],
        "Copy the selected text, paste; every other key goes to the program",
        Always,
        Some("copy, paste"),
    ),
];

/// The most hints the strip shows at once.
pub const MOST_HINTS: usize = 7;

/// What the shell knows now, as the strip needs it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Now {
    /// Which panel has the keys.
    pub keys: Where,
    pub canvas: bool,
    pub selected: usize,
    pub proposal: bool,
    pub clock: bool,
    pub shots: bool,
}

impl Now {
    pub fn new(keys: Where, state: &State) -> Self {
        let timeline = state.timeline.as_deref();
        let scene = state.scene.as_deref();
        Self {
            keys,
            canvas: state.mode_history || scene.is_some_and(|s| s.editable),
            selected: state.selection.len(),
            proposal: timeline.is_some_and(|t| t.proposal.is_some())
                || scene.is_some_and(|s| s.proposal.is_some()),
            clock: timeline.is_some_and(|t| t.clock.is_some()),
            shots: timeline.is_some_and(|t| {
                t.tracks.iter().any(
                    |track| matches!(track, TrackView::Shots { shots, .. } if !shots.is_empty()),
                )
            }),
        }
    }

    /// The panels whose rows apply: the world's on a live canvas are the
    /// canvas's too, the document's text is a text field, and what works
    /// anywhere is worth a hint where something types.
    fn reaches(&self, at: Where) -> bool {
        at == self.keys
            || (at == Anywhere && matches!(self.keys, Document | Find | Field | Terminal))
            || (self.keys == World && self.canvas && at == Canvas)
            || (self.keys == Document && at == Field)
    }

    fn holds(&self, when: When) -> bool {
        match when {
            Always => true,
            Selection => self.selected > 0,
            Several => self.selected > 1,
            Proposal => self.proposal,
            Shots => self.shots,
            Clock => self.clock,
            Voice => crate::voice::RUNS_HERE,
        }
    }

    /// `?` opens the key map from here.
    pub fn map_key_works(&self) -> bool {
        matches!(self.keys, Anywhere | World | Timeline)
    }
}

/// The strip's hints for now: the rows that apply and have a hint, the
/// most particular first (a proposal, then the selection, then shots), the
/// canvas's before the world's, else in the table's order; at most
/// [`MOST_HINTS`].
pub fn hints(now: &Now) -> Vec<&'static Row> {
    let mut rows: Vec<(usize, &'static Row)> = KEYS
        .iter()
        .enumerate()
        .filter(|(_, r)| r.hint.is_some() && now.reaches(r.at) && now.holds(r.when))
        .collect();
    rows.sort_by_key(|(i, r)| (std::cmp::Reverse(r.when.rank()), r.at != Canvas, *i));
    rows.into_iter().take(MOST_HINTS).map(|(_, r)| r).collect()
}

/// The key map: open or not, and the widget that holds the keys while it
/// is, so nothing behind it takes them.
#[derive(Default)]
pub struct KeyMap {
    pub open: bool,
    /// Take the keys when it next draws.
    grab: bool,
}

impl KeyMap {
    fn id() -> egui::Id {
        egui::Id::unique("the key map")
    }

    /// Open it, or close it.
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.grab = self.open;
    }

    /// `?` was pressed where it opens or closes the map: nothing that types
    /// has the keys (`world` says the world panel has them, which is not a
    /// typing widget), or the map has them itself.
    pub fn asked(&self, ctx: &egui::Context, world: bool) -> bool {
        let free = ctx.memory(|m| match m.focused() {
            None => true,
            Some(id) => world || id == Self::id(),
        });
        free && ctx.input(|i| {
            i.key_pressed(egui::Key::Questionmark)
                || (i.modifiers.shift && i.key_pressed(egui::Key::Slash))
        })
    }

    /// Draws the map while it is open; `true` when its foot asked for
    /// what's new, which it closes for.
    pub fn ui(&mut self, ctx: &egui::Context) -> bool {
        if !self.open {
            return false;
        }
        let modal = egui::Modal::new(Self::id().with("modal")).show(ctx, |ui| {
            // The keys are the map's while it is open: the world lets go of
            // what it held, and the timeline's keys wait.
            let holder = ui.interact(
                egui::Rect::from_min_size(ui.min_rect().min, egui::Vec2::ZERO),
                Self::id(),
                egui::Sense::focusable_noninteractive(),
            );
            if std::mem::take(&mut self.grab) {
                holder.request_focus();
            }
            ui.set_width(560.0);
            // The title on the left, its × on the right.
            let (_, close) = egui::Sides::new().show(
                ui,
                |ui| {
                    ui.strong("Keys");
                    ui.label(
                        RichText::new("They go where the last click went.").color(theme::MUTED),
                    );
                },
                |ui| ui.small_button("×").on_hover_text("Close (Esc)").clicked(),
            );
            ui.add_space(4.0);
            // The link to what's new is the list's last line, inside the
            // scroll area: put after an area too tall for the window, a
            // widget there took the pointer's clicks from the whole modal.
            let mut news = false;
            egui::ScrollArea::vertical()
                .max_height(ui.ctx().content_rect().height() * 0.7)
                .show(ui, |ui| {
                    for at in Where::ALL {
                        ui.add_space(6.0);
                        ui.label(RichText::new(at.name()).color(theme::ACCENT).strong());
                        egui::Grid::new(("keys", at.name()))
                            .num_columns(2)
                            .spacing([12.0, 4.0])
                            .show(ui, |ui| {
                                for row in KEYS.iter().filter(|r| r.at == at && r.here()) {
                                    ui.horizontal(|ui| {
                                        for key in row.keys {
                                            cap(ui, key);
                                        }
                                    });
                                    ui.label(row.does);
                                    ui.end_row();
                                }
                            });
                    }
                    ui.add_space(6.0);
                    ui.separator();
                    news = ui
                        .link("What's new in this version")
                        .on_hover_text("What each release changed for a person using the app")
                        .clicked();
                });
            (close || news, news)
        });
        let (close, news) = modal.inner;
        if close || modal.should_close() {
            self.open = false;
            ctx.memory_mut(|m| m.surrender_focus(Self::id()));
        }
        news
    }
}

/// A key as a cap.
fn cap(ui: &mut egui::Ui, key: &str) {
    egui::Frame::new()
        .fill(theme::RAISED)
        .stroke(egui::Stroke::new(1.0, theme::LINE))
        .corner_radius(3.0)
        .inner_margin(egui::Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(key).monospace());
        });
}

/// The strip: one quiet line of what applies now, and how to see the rest.
pub fn strip(ui: &mut egui::Ui, now: &Now) {
    ui.horizontal(|ui| {
        let shown = hints(now);
        if now.keys == Anywhere {
            ui.label(
                RichText::new("Click the world, the timeline or a terminal to give it the keys.")
                    .color(theme::FAINT),
            );
        }
        for row in shown {
            ui.label(
                RichText::new(row.keys.join(" "))
                    .monospace()
                    .color(theme::MUTED),
            );
            ui.label(RichText::new(row.hint.unwrap_or_default()).color(theme::FAINT));
            ui.add_space(8.0);
        }
        if now.map_key_works() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new("all keys").color(theme::FAINT));
                ui.label(RichText::new("?").monospace().color(theme::MUTED));
            });
        }
    });
}

/// The docs' keys table, as the table here makes it.
#[cfg(test)]
fn markdown() -> String {
    let mut out = String::from("| Where | Key | What it does |\n|-------|-----|--------------|\n");
    for at in Where::ALL {
        for row in KEYS.iter().filter(|r| r.at == at) {
            let keys: Vec<String> = row.keys.iter().map(|k| format!("**{k}**")).collect();
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                at.name(),
                keys.join(", "),
                row.does
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    fn now(keys: Where) -> Now {
        Now {
            keys,
            canvas: false,
            selected: 0,
            proposal: false,
            clock: false,
            shots: false,
        }
    }

    fn shown(now: &Now) -> Vec<&'static str> {
        hints(now).iter().map(|r| r.hint.unwrap()).collect()
    }

    #[test]
    fn the_table_is_grouped_in_order_and_every_row_says_something() {
        let mut last = 0;
        for row in KEYS {
            let at = Where::ALL.iter().position(|w| *w == row.at).unwrap();
            assert!(at >= last, "{row:?} is out of its group");
            last = at;
            assert!(!row.keys.is_empty() && !row.does.is_empty(), "{row:?}");
            assert!(
                !row.does.contains('|'),
                "{row:?}: a | breaks the docs' table"
            );
        }
    }

    #[test]
    fn the_docs_keys_table_is_this_table() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../website/content/docs/app.md"
        );
        let docs = std::fs::read_to_string(path).unwrap();
        let section = docs
            .split("## Keys {#keys}")
            .nth(1)
            .expect("app.md has a Keys section");
        let table: String = section
            .lines()
            .skip_while(|l| !l.starts_with('|'))
            .take_while(|l| l.starts_with('|'))
            .map(|l| format!("{l}\n"))
            .collect();
        assert!(
            table == markdown(),
            "website/content/docs/app.md's keys table is not the shell's \
             (crates/app/src/shell/keys.rs). It should read:\n\n{}",
            markdown()
        );
    }

    #[test]
    fn the_strip_shows_the_world_flying_and_the_canvas_editing() {
        // The world, no canvas: flying.
        assert_eq!(shown(&now(World)), ["fly", "up, down", "look"]);
        // A selection adds Esc.
        let selected = Now {
            selected: 1,
            ..now(World)
        };
        assert_eq!(shown(&selected), ["deselect", "fly", "up, down", "look"]);
        // On a live canvas with one thing selected, its edits come first,
        // then Y and L, which it names without saying which way they are.
        let canvas = Now {
            canvas: true,
            ..selected
        };
        assert_eq!(
            shown(&canvas),
            [
                "nudge",
                "turn",
                "scale",
                "delete",
                "deselect",
                "snap",
                "local axes"
            ]
        );
        // Two selected: group too.
        let two = Now {
            selected: 2,
            ..canvas
        };
        assert_eq!(shown(&two)[0], "group");
        // Nothing selected, shots to look through.
        let shots = Now {
            canvas: true,
            shots: true,
            ..now(World)
        };
        assert_eq!(
            shown(&shots),
            [
                "look through a shot",
                "snap",
                "local axes",
                "undo",
                "fly",
                "up, down",
                "look"
            ]
        );
        // A proposal waiting goes first.
        let proposal = Now {
            proposal: true,
            ..canvas
        };
        assert_eq!(shown(&proposal)[0], "accept, reject");
    }

    #[test]
    fn the_strip_shows_the_timeline_terminal_and_document_keys() {
        // The timeline's keys need a clock.
        assert!(shown(&now(Timeline)).is_empty());
        let clock = Now {
            clock: true,
            ..now(Timeline)
        };
        assert_eq!(
            shown(&clock),
            ["play, pause", "a beat", "a cut", "start, end"]
        );
        assert_eq!(
            shown(&Now {
                proposal: true,
                ..clock
            })[0],
            "accept, reject"
        );
        // Where something types, speaking comes first, on a computer that
        // can run its model.
        let typing = |keys| {
            let mut hints = shown(&now(keys));
            if crate::voice::RUNS_HERE {
                assert_eq!(hints.remove(0), "speak");
            }
            hints
        };
        assert_eq!(typing(Terminal), ["new line", "copy, paste"]);
        assert_eq!(typing(Document), ["find", "copy, cut, paste", "undo, redo"]);
        assert!(typing(Anywhere).is_empty());
        assert_eq!(typing(Find), ["next, before", "close"]);
        assert_eq!(typing(Field), ["copy, cut, paste", "undo, redo"]);
        // `?` opens the map only where nothing types.
        assert!(now(World).map_key_works() && now(Anywhere).map_key_works());
        assert!(!now(Terminal).map_key_works() && !now(Field).map_key_works());
    }

    struct Window {
        map: KeyMap,
        /// A text field, given the keys to see `?` typed into it.
        text: String,
        focus_text: bool,
        /// The map's foot asked for what's new.
        news: bool,
    }

    fn window() -> Harness<'static, Window> {
        Harness::builder()
            .with_size(egui::vec2(900.0, 2400.0))
            .allow_missing_glyphs()
            .build_ui_state(
                |ui, w: &mut Window| {
                    if w.map.asked(ui.ctx(), false) {
                        w.map.toggle();
                    }
                    let name = ui.label("A field");
                    let field = ui.text_edit_singleline(&mut w.text).labelled_by(name.id);
                    if std::mem::take(&mut w.focus_text) {
                        field.request_focus();
                    }
                    if w.map.ui(ui.ctx()) {
                        w.news = true;
                    }
                },
                Window {
                    map: KeyMap::default(),
                    text: String::new(),
                    focus_text: false,
                    news: false,
                },
            )
    }

    #[test]
    fn question_mark_opens_the_key_map_which_lists_the_table() {
        let mut harness = window();
        harness.run_steps(2);
        assert!(harness.query_by_label("Keys").is_none());
        harness.key_press(egui::Key::Questionmark);
        harness.run_steps(2);
        assert!(harness.state().map.open);
        let _ = harness.get_by_label("Keys");
        for at in Where::ALL {
            assert!(
                harness.query_all_by_label(at.name()).next().is_some(),
                "{}",
                at.name()
            );
        }
        for row in KEYS.iter().filter(|r| r.here()) {
            assert!(
                harness.query_all_by_label(row.does).next().is_some(),
                "the map leaves out {:?}",
                row.does
            );
        }
        // The map holds the keys: `?` again closes it, and so does Esc.
        harness.key_press(egui::Key::Questionmark);
        harness.run_steps(2);
        assert!(!harness.state().map.open);
        harness.key_press(egui::Key::Questionmark);
        harness.run_steps(2);
        assert!(harness.state().map.open);
        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        assert!(!harness.state().map.open);
        assert!(harness.query_by_label("Keys").is_none());
        // And its ×, clicked.
        harness.key_press(egui::Key::Questionmark);
        harness.run_steps(2);
        assert!(harness.state().map.open);
        harness.get_by_label("×").click();
        harness.run_steps(2);
        assert!(!harness.state().map.open, "× closes the map");
        // Its foot opens what's new, and closes the map for it.
        harness.key_press(egui::Key::Questionmark);
        harness.run_steps(2);
        harness
            .get_by_label("What's new in this version")
            .scroll_to_me();
        harness.run_steps(3);
        harness.get_by_label("What's new in this version").click();
        harness.run_steps(2);
        assert!(!harness.state().map.open, "the map closes for what's new");
        assert!(harness.state().news, "the map's foot asked for what's new");
    }

    #[test]
    fn question_mark_types_into_a_field_rather_than_open_the_map() {
        let mut harness = window();
        harness.state_mut().focus_text = true;
        harness.run_steps(2);
        harness.event(egui::Event::Text("?".into()));
        harness.key_press(egui::Key::Questionmark);
        harness.run_steps(2);
        assert!(!harness.state().map.open);
        assert_eq!(harness.state().text, "?");
    }
}
