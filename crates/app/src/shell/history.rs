//! The history: a live canvas's entries as `git log --graph` draws them
//! (`crates/app/ui/src/HistoryPanel.tsx` and `PlaybackBar.tsx` in the
//! page): newest at the top, a lane per branch, the base at the bottom. A
//! click shows the world as it was at that entry; the bar under it steps
//! through the entries in the order they were written, plays them, or
//! scrubs. Every move is a seek: nothing is written.
//!
//! A right-click on an entry bookmarks it, or renames or removes a bookmark
//! on it: a name in `package.json` that stays on that version while `main`
//! moves. That writes the package (never the log), and only the window asks
//! it; a paired device's page shows no bookmarks.

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, pos2, vec2};
use localgpt_gen::gen3d::live::HistoryRow;

use super::state::State;
use super::theme;
use crate::webui::link::ShellEnd;
use crate::webui::{BookmarkEdit, FromPage, Step};

const ROW: f32 = 30.0;
const LANE: f32 = 14.0;
const PAD: f32 = 12.0;
const NODE: f32 = 4.0;
/// The playback bar under the graph.
const BAR: f32 = 40.0;
/// A scrub seeks as it goes, at most this often.
const SCRUB: Duration = Duration::from_millis(100);
/// A bookmark's badge shows this many characters of its name; the hover
/// has it whole.
const BADGE: usize = 16;

#[derive(Default)]
pub struct History {
    scrubbed: Option<Instant>,
    /// The name being typed for a bookmark, from the row's menu.
    naming: Option<Naming>,
    /// The panel's bookmark ask that is out, if one is: the number of the
    /// canvas's newest answer when it was sent, and who sent it. The next
    /// answer is its own, since the canvas answers the window's asks in
    /// order and the panel sends no other until it comes; cancelling the
    /// field does not end the wait.
    waiting: Option<(u64, Asker)>,
}

/// Which of the panel's controls sent the bookmark ask that is out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asker {
    /// The name field: its answer is shown under it, or closes it.
    Field,
    /// A row's Remove: its answer is the bar's, as before.
    Menu,
}

/// A bookmark being named: a new one on `at`, or `from` renamed.
struct Naming {
    at: String,
    from: Option<String>,
    text: String,
    focused: bool,
    /// Why the name was refused, shown under the field; the text stays.
    refused: Option<String>,
}

impl Naming {
    fn new(at: String, from: Option<String>) -> Self {
        Self {
            at,
            text: from.clone().unwrap_or_default(),
            from,
            focused: false,
            refused: None,
        }
    }
}

/// The authority's own refusal of a name, worked out in the window before
/// it asks: its rule for a name (`live::bookmark_name`), and a name another
/// bookmark on the rows already has, read in NFC (`from`, being renamed,
/// aside). `Ok` holds the name as it would be stored.
fn name_refused(text: &str, from: Option<&str>, rows: &[HistoryRow]) -> Result<String, String> {
    use localgpt_world_agent::live;
    let name = live::bookmark_name(text)?;
    let taken = rows.iter().find(|row| {
        row.bookmarks
            .iter()
            .any(|b| Some(b.as_str()) != from && live::bookmark_takes(b, &name))
    });
    match taken {
        Some(row) => Err(format!(
            "\"{name}\" already names {} (r{}): remove it first, or choose another name",
            short(&row.id),
            row.revision
        )),
        None => Ok(name),
    }
}

/// What a row's menu can do.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RowAction {
    Bookmark,
    Rename(String),
    Remove(String),
}

/// A row's menu: bookmark this version, and rename or remove each bookmark
/// already on it.
fn menu_items(row: &HistoryRow) -> Vec<(String, RowAction)> {
    let mut items = vec![("Bookmark this version…".to_string(), RowAction::Bookmark)];
    for name in &row.bookmarks {
        let shown = truncate(name, BADGE);
        items.push((
            format!("Rename bookmark \"{shown}\"…"),
            RowAction::Rename(name.clone()),
        ));
        items.push((
            format!("Remove bookmark \"{shown}\""),
            RowAction::Remove(name.clone()),
        ));
    }
    items
}

impl History {
    pub fn ui(&mut self, ui: &mut egui::Ui, state: &State, end: &ShellEnd) {
        let Some(history) = &state.history else {
            return;
        };
        let rows = &history.rows;
        // The status is the bar's, as the page has it.
        ui.weak(count(rows.len()));
        // The answer to the ask that is out, once the canvas has given it:
        // the first answer numbered past the one seen when it was sent,
        // however many snapshots were joined before this frame.
        let answer = &history.bookmark_answer;
        let answered = match self.waiting {
            Some((then, asker)) if answer.n > then => {
                self.waiting = None;
                Some((asker, answer.refused.clone()))
            }
            _ => None,
        };
        if let Some((Asker::Field, refused)) = answered
            && let Some(naming) = &mut self.naming
        {
            match refused {
                // Refused: the reason under the field, and the focus back
                // in it, as after a refusal worked out here.
                Some(why) => {
                    naming.refused = Some(why);
                    naming.focused = false;
                }
                // Taken: the field is done.
                None => self.naming = None,
            }
        }
        let held = self.waiting.is_some();
        if self.naming_field(ui, rows, held, end) {
            self.waiting = Some((answer.n, Asker::Field));
        }
        egui::ScrollArea::vertical()
            .id_salt("history")
            .max_height((ui.available_height() - BAR).max(ROW))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if rows.is_empty() {
                    ui.label(
                        RichText::new(
                            "Nothing written yet. Each edit an agent makes lands here, and a \
                             click shows the world as it was.",
                        )
                        .color(theme::MUTED),
                    );
                } else if let Some((id, action)) = graph(
                    ui,
                    rows,
                    history.current.as_deref(),
                    // As it is after the field: an ask the field sent this
                    // frame holds the rows' entries in the same frame.
                    self.waiting.is_some(),
                    end,
                ) {
                    match action {
                        RowAction::Bookmark => self.naming = Some(Naming::new(id, None)),
                        RowAction::Rename(name) => self.naming = Some(Naming::new(id, Some(name))),
                        RowAction::Remove(name) => {
                            end.ask(FromPage::HistoryBookmark {
                                edit: BookmarkEdit::Remove { name },
                            });
                            self.waiting = Some((answer.n, Asker::Menu));
                        }
                    }
                }
            });
        ui.separator();
        self.bar(ui, state, rows, history.current.as_deref(), end);
    }

    /// The one-line name field a row's menu opens: Enter or the button
    /// asks, Escape (read by the field) or Cancel lets it go. A name the
    /// authority would refuse is refused here, under the field, with the
    /// text kept. While the panel's ask is out (`held`) the field asks
    /// nothing more; its answer, taken in [`History::ui`], closes the field
    /// or puts the refusal under it. Returns whether it asked.
    fn naming_field(
        &mut self,
        ui: &mut egui::Ui,
        rows: &[HistoryRow],
        held: bool,
        end: &ShellEnd,
    ) -> bool {
        let Some(naming) = &mut self.naming else {
            return false;
        };
        let mut done = false;
        let mut pressed = false;
        let mut sent = false;
        ui.horizontal(|ui| {
            ui.label(match &naming.from {
                Some(from) => format!("Rename \"{}\" to", truncate(from, BADGE)),
                None => format!("Bookmark {} as", short(&naming.at)),
            });
            let field = ui.add(
                egui::TextEdit::singleline(&mut naming.text)
                    .hint_text("before the moat")
                    .desired_width(160.0),
            );
            if !naming.focused {
                field.request_focus();
                naming.focused = true;
            }
            // A changed text drops the reason shown for the old one; the
            // ask that is out stays, and its answer still comes here.
            if field.changed() {
                naming.refused = None;
            }
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let escaped = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape));
            let verb = if naming.from.is_some() {
                "Rename"
            } else {
                "Bookmark"
            };
            if ui.add_enabled(!held, egui::Button::new(verb)).clicked() || (entered && !held) {
                pressed = true;
            }
            if ui.button("Cancel").clicked() || escaped {
                done = true;
            }
        });
        if pressed && !done {
            match name_refused(&naming.text, naming.from.as_deref(), rows) {
                Err(why) => {
                    naming.refused = Some(why);
                    naming.focused = false;
                }
                // A rename to the name it has changes nothing.
                Ok(name) if naming.from.as_deref() == Some(name.as_str()) => done = true,
                Ok(name) => {
                    end.ask(FromPage::HistoryBookmark {
                        edit: match naming.from.clone() {
                            Some(from) => BookmarkEdit::Rename { from, to: name },
                            None => BookmarkEdit::Make {
                                name,
                                at: Some(naming.at.clone()),
                            },
                        },
                    });
                    sent = true;
                }
            }
        }
        if let Some(why) = &naming.refused {
            ui.label(RichText::new(why).color(theme::DANGER));
        }
        if done {
            self.naming = None;
        }
        sent
    }

    /// Base, back, play, on, head, and a scrubber over the entries in the
    /// order they were written.
    fn bar(
        &mut self,
        ui: &mut egui::Ui,
        state: &State,
        rows: &[HistoryRow],
        current: Option<&str>,
        end: &ShellEnd,
    ) {
        let n = rows.len();
        // Position 0 is the base; position i is rows[i - 1].
        let at = current
            .and_then(|id| rows.iter().position(|row| row.id == id))
            .map_or(0, |i| i + 1);
        ui.horizontal(|ui| {
            let step = |ui: &mut egui::Ui, glyph: &str, label: &str, to: Step| {
                if ui.button(glyph).on_hover_text(label).clicked() {
                    end.ask(FromPage::Step { to });
                }
            };
            step(ui, "⏮", "Base", Step::First);
            step(ui, "⏴", "Previous entry", Step::Prev);
            let (play, label) = if state.playing {
                ("⏸", "Pause the history")
            } else {
                ("▶", "Play the history")
            };
            if ui.button(play).on_hover_text(label).clicked() {
                end.ask(FromPage::Play {
                    playing: !state.playing,
                });
            }
            step(ui, "⏵", "Next entry", Step::Next);
            step(ui, "⏭", "Head", Step::Last);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(format!("{at} / {n}")).color(theme::MUTED));
                let mut position = at;
                ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(40.0);
                let slider = ui
                    .add_enabled(
                        n > 0,
                        egui::Slider::new(&mut position, 0..=n.max(1)).show_value(false),
                    )
                    .on_hover_text("Scrub the history");
                let due = self.scrubbed.is_none_or(|at| at.elapsed() >= SCRUB);
                if slider.changed() && position != at && due {
                    self.scrubbed = Some(Instant::now());
                    end.ask(FromPage::Seek {
                        id: position
                            .checked_sub(1)
                            .and_then(|i| rows.get(i))
                            .map(|row| row.id.clone()),
                    });
                }
            });
        });
    }
}

/// A lane per branch, as Gen's history panel draws them: an entry continues
/// the lane whose tip is its parent; one whose parent has moved on (a fork)
/// opens a new lane. Lane 0 starts at the base.
fn lanes(rows: &[HistoryRow]) -> (Vec<usize>, usize) {
    let mut tips: Vec<Option<&str>> = vec![None];
    let mut lane = Vec::with_capacity(rows.len());
    for row in rows {
        let at = match tips.iter().position(|tip| *tip == row.parent.as_deref()) {
            Some(at) => at,
            None => {
                tips.push(None);
                tips.len() - 1
            }
        };
        tips[at] = Some(row.id.as_str());
        lane.push(at);
    }
    (lane, tips.len())
}

/// The rows and the graph beside them: an edge from each entry down to the
/// one it builds on, a node for each, main's tip ringed, the base at the
/// bottom. Hands back what a row's menu picked, with the row's id.
/// `held`: a bookmark ask of the panel's is out, so the rows' bookmark
/// entries are inactive until it is answered.
fn graph(
    ui: &mut egui::Ui,
    rows: &[HistoryRow],
    current: Option<&str>,
    held: bool,
    end: &ShellEnd,
) -> Option<(String, RowAction)> {
    let mut picked = None;
    let n = rows.len();
    let (lane, count) = lanes(rows);
    let index: HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| (row.id.as_str(), i))
        .collect();
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, (n + 1) as f32 * ROW), Sense::hover());
    let x = |l: usize| rect.left() + PAD + l as f32 * LANE;
    // Row i (write order) sits at position n-1-i from the top; the base at n.
    let y = |position: usize| rect.top() + position as f32 * ROW + ROW / 2.0;
    let left = PAD * 2.0 + (count - 1) as f32 * LANE;
    let color = |l: usize| theme::LANES[l % theme::LANES.len()];
    let painter = ui.painter_at(rect);

    // The rows first, so a highlight never covers a node.
    let row_at = |position: usize| {
        Rect::from_min_size(
            pos2(rect.left(), rect.top() + position as f32 * ROW),
            vec2(width, ROW),
        )
    };
    for (i, row) in rows.iter().enumerate() {
        let area = row_at(n - 1 - i);
        let parent = row
            .parent
            .as_deref()
            .and_then(|p| index.get(p))
            .map(|&j| &rows[j]);
        let response = ui
            .interact(area, ui.scope_id().with(("entry", &row.id)), Sense::click())
            .on_hover_text(format!(
                "{}\n{}{}\n{} · {}",
                row.message.as_deref().unwrap_or(&row.summary),
                entities_hover(row, parent),
                bookmarks_hover(row),
                short(&row.id),
                row.id
            ));
        // Painted, not built from widgets: the label is what a screen
        // reader (and a test) finds the row by.
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label(row)));
        let here = current == Some(row.id.as_str());
        if here || response.hovered() {
            painter.rect_filled(area, 0.0, theme::RAISED);
        }
        if response.clicked() {
            end.ask(FromPage::Seek {
                id: Some(row.id.clone()),
            });
        }
        response.context_menu(|ui| {
            for (label, action) in menu_items(row) {
                if ui.add_enabled(!held, egui::Button::new(label)).clicked() {
                    picked = Some((row.id.clone(), action));
                    ui.close();
                }
            }
        });
        text_row(&painter, area, left, row, here);
    }
    let base = row_at(n);
    let response = ui.interact(base, ui.scope_id().with("base"), Sense::click());
    if current.is_none() || response.hovered() {
        painter.rect_filled(base, 0.0, theme::RAISED);
    }
    if response.clicked() {
        end.ask(FromPage::Seek { id: None });
    }
    painter.text(
        pos2(base.left() + left, base.center().y),
        Align2::LEFT_CENTER,
        "base",
        FontId::proportional(12.0),
        theme::MUTED,
    );

    // The edges, then the nodes over them.
    for (i, row) in rows.iter().enumerate() {
        let from = pos2(x(lane[i]), y(n - 1 - i));
        let to = match row.parent.as_deref().and_then(|p| index.get(p)) {
            Some(&j) => pos2(x(lane[j]), y(n - 1 - j)),
            None => pos2(x(0), y(n)),
        };
        let stroke = Stroke::new(1.75, color(lane[i]));
        if from.x == to.x {
            painter.line_segment([from, to], stroke);
        } else {
            // Down its own lane, then a curve into the parent's.
            let bend = pos2(from.x, to.y - ROW * 0.6);
            painter.line_segment([from, bend], stroke);
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                [
                    bend,
                    pos2(from.x, to.y - ROW * 0.2),
                    pos2(to.x, to.y - ROW * 0.35),
                    to,
                ],
                false,
                Color32::TRANSPARENT,
                stroke,
            ));
        }
    }
    for (i, row) in rows.iter().enumerate() {
        let at = pos2(x(lane[i]), y(n - 1 - i));
        let c = color(lane[i]);
        if row.head {
            painter.circle_stroke(at, NODE + 3.0, Stroke::new(1.5, theme::HEAD));
        }
        let fill = if current == Some(row.id.as_str()) {
            c
        } else {
            theme::PANEL
        };
        painter.circle(at, NODE, fill, Stroke::new(1.75, c));
    }
    let fill = if current.is_none() {
        color(0)
    } else {
        theme::PANEL
    };
    painter.circle(pos2(x(0), y(n)), NODE, fill, Stroke::new(1.75, color(0)));
    picked
}

/// An entry's line: its summary, "main" on main's tip, its author and how
/// long ago.
fn text_row(painter: &egui::Painter, area: Rect, left: f32, row: &HistoryRow, here: bool) {
    let mid = area.center().y;
    let right = area.right() - 12.0;
    painter.text(
        pos2(right, mid),
        Align2::RIGHT_CENTER,
        ago(row.timestamp_ms),
        FontId::proportional(11.0),
        theme::FAINT,
    );
    let author_right = right - 34.0;
    let author = painter.layout_no_wrap(
        truncate(&row.author, 9),
        FontId::proportional(12.0),
        theme::MUTED,
    );
    painter.galley(
        pos2(author_right - author.size().x, mid - author.size().y / 2.0),
        author,
        theme::MUTED,
    );
    let mut end = author_right - 64.0;
    let count =
        painter.layout_no_wrap(entities_text(row), FontId::proportional(11.0), theme::FAINT);
    let width = count.size().x;
    painter.galley(
        pos2(end - width, mid - count.size().y / 2.0),
        count,
        theme::FAINT,
    );
    end -= width + 8.0;
    if row.head {
        let badge =
            painter.layout_no_wrap("main".to_string(), FontId::proportional(10.0), theme::HEAD);
        let size = badge.size() + vec2(8.0, 2.0);
        let at = Rect::from_min_size(pos2(end - size.x, mid - size.y / 2.0), size);
        painter.rect_filled(at, 3.0, theme::alpha(theme::HEAD, 0.15));
        painter.galley(at.min + vec2(4.0, 1.0), badge, theme::HEAD);
        end = at.left() - 6.0;
    }
    if let Some(text) = badge_text(&row.bookmarks) {
        let badge = painter.layout_no_wrap(text, FontId::proportional(10.0), theme::ACCENT);
        let size = badge.size() + vec2(8.0, 2.0);
        let at = Rect::from_min_size(pos2(end - size.x, mid - size.y / 2.0), size);
        painter.rect_filled(at, 3.0, theme::alpha(theme::ACCENT, 0.15));
        painter.galley(at.min + vec2(4.0, 1.0), badge, theme::ACCENT);
        end = at.left() - 6.0;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(
        row.summary.clone(),
        FontId::proportional(12.0),
        if here {
            theme::INK
        } else {
            theme::alpha(theme::INK, 0.85)
        },
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width((end - area.left() - left).max(24.0));
    let summary = painter.layout_job(job);
    painter.galley(
        pos2(area.left() + left, mid - summary.size().y / 2.0),
        summary,
        theme::INK,
    );
}

/// How many entities the world holds at a row, as the row draws it: "12",
/// or "—" where its fold stops.
fn entities_text(row: &HistoryRow) -> String {
    row.entities.map_or_else(|| "—".into(), |n| n.to_string())
}

/// The row's count, said whole, with how it moved from the version it
/// builds on.
fn entities_hover(row: &HistoryRow, parent: Option<&HistoryRow>) -> String {
    let Some(n) = row.entities else {
        return "— its world no longer folds: an entry on its path does not apply".into();
    };
    let said = entities(n);
    match parent.and_then(|p| p.entities) {
        Some(before) if before < n => {
            format!("{said}, {} more than the version before", n - before)
        }
        Some(before) if before > n => {
            format!("{said}, {} fewer than the version before", before - n)
        }
        Some(_) => format!("{said}, as many as the version before"),
        None => said,
    }
}

/// What a screen reader says for a row: its summary, its count, "main" on
/// main's tip, and each bookmark on it.
fn label(row: &HistoryRow) -> String {
    let mut label = row.summary.clone();
    match row.entities {
        Some(n) => label += &format!(", {}", entities(n)),
        None => label += ", no longer folds",
    }
    if row.head {
        label += ", main";
    }
    for name in &row.bookmarks {
        label += &format!(", bookmarked \"{name}\"");
    }
    label
}

/// A row's bookmark badge: the first name, cut, and how many more.
fn badge_text(bookmarks: &[String]) -> Option<String> {
    let first = bookmarks.first()?;
    let mut text = truncate(first, BADGE);
    if bookmarks.len() > 1 {
        text += &format!(" +{}", bookmarks.len() - 1);
    }
    Some(text)
}

/// The hover's line of bookmarks, whole, after a newline; nothing when
/// there are none.
fn bookmarks_hover(row: &HistoryRow) -> String {
    match row.bookmarks.as_slice() {
        [] => String::new(),
        names => format!(
            "\nbookmarked: {}",
            names
                .iter()
                .map(|n| format!("\"{n}\""))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn entities(n: usize) -> String {
    match n {
        1 => "1 entity".to_string(),
        n => format!("{n} entities"),
    }
}

fn count(n: usize) -> String {
    match n {
        1 => "1 entry".to_string(),
        n => format!("{n} entries"),
    }
}

/// An entry's id as a person reads it: a content hash's first seven.
fn short(id: &str) -> &str {
    match id.strip_prefix("sha256:") {
        Some(hash) => hash.get(..7).unwrap_or(hash),
        None => id,
    }
}

fn truncate(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        text.to_string()
    } else {
        let cut: String = text.chars().take(chars - 1).collect();
        format!("{cut}…")
    }
}

/// "now", "5m", "3h", "2d", as the page's history says it.
fn ago(ms: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let s = now.saturating_sub(ms) / 1000;
    match s {
        0..60 => "now".to_string(),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, parent: Option<&str>) -> HistoryRow {
        HistoryRow {
            id: id.into(),
            parent: parent.map(Into::into),
            revision: 0,
            author: "agent".into(),
            summary: id.into(),
            message: None,
            timestamp_ms: 0,
            tip: false,
            head: false,
            ..Default::default()
        }
    }

    #[test]
    fn a_fork_opens_a_lane_and_its_line_keeps_it() {
        // a ← b ← c on main; d forks from a; e continues d; f from the base.
        let rows = [
            row("a", None),
            row("b", Some("a")),
            row("c", Some("b")),
            row("d", Some("a")),
            row("e", Some("d")),
            row("f", None),
        ];
        let (lane, count) = lanes(&rows);
        assert_eq!(lane, vec![0, 0, 0, 1, 1, 2]);
        assert_eq!(count, 3);
    }

    #[test]
    fn an_id_reads_short_and_a_name_is_cut_with_an_ellipsis() {
        assert_eq!(short("sha256:0123456789abcdef"), "0123456");
        assert_eq!(short("entry-7"), "entry-7");
        assert_eq!(truncate("an agent", 9), "an agent");
        assert_eq!(truncate("a long author name", 9), "a long a…");
    }

    fn counted(id: &str, parent: Option<&str>, entities: Option<usize>) -> HistoryRow {
        HistoryRow {
            entities,
            ..row(id, parent)
        }
    }

    #[test]
    fn a_rows_count_says_how_it_moved_from_the_version_it_builds_on() {
        let base_up = counted("a", None, Some(1));
        let grew = counted("b", Some("a"), Some(4));
        let shrank = counted("c", Some("b"), Some(3));
        let same = counted("d", Some("c"), Some(3));
        let stopped = counted("e", Some("d"), None);
        assert_eq!(entities_text(&grew), "4");
        assert_eq!(entities_text(&stopped), "—");
        assert_eq!(entities_hover(&base_up, None), "1 entity");
        assert_eq!(
            entities_hover(&grew, Some(&base_up)),
            "4 entities, 3 more than the version before"
        );
        assert_eq!(
            entities_hover(&shrank, Some(&grew)),
            "3 entities, 1 fewer than the version before"
        );
        assert_eq!(
            entities_hover(&same, Some(&shrank)),
            "3 entities, as many as the version before"
        );
        // A parent whose fold stopped says nothing to compare with.
        assert_eq!(entities_hover(&same, Some(&stopped)), "3 entities");
        assert!(entities_hover(&stopped, Some(&same)).starts_with("— "));
        assert_eq!(label(&grew), "b, 4 entities");
        assert_eq!(label(&stopped), "e, no longer folds");
        let head = HistoryRow {
            head: true,
            ..grew.clone()
        };
        assert_eq!(label(&head), "b, 4 entities, main");
    }

    #[test]
    fn a_row_is_found_by_its_label_and_a_click_on_it_seeks() {
        use std::sync::mpsc::channel;

        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;

        struct Panel {
            history: History,
            state: State,
            end: ShellEnd,
        }

        let (asks, asked) = channel();
        let (_tell, events) = channel();
        let rows = vec![
            counted("e1", None, Some(2)),
            HistoryRow {
                head: true,
                tip: true,
                ..counted("e2", Some("e1"), Some(12))
            },
        ];
        let panel = Panel {
            history: History::default(),
            state: State {
                history: Some(crate::shell::state::History {
                    rows,
                    current: Some("e2".into()),
                    status: None,
                    ..Default::default()
                }),
                ..State::default()
            },
            end: ShellEnd { events, asks },
        };
        let mut harness = Harness::builder()
            .with_size(egui::vec2(360.0, 320.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, panel: &mut Panel| {
                    panel.history.ui(ui, &panel.state, &panel.end);
                },
                panel,
            );
        harness.run_steps(2);
        let _ = harness.get_by_label("e2, 12 entities, main");
        harness.get_by_label("e1, 2 entities").click();
        harness.run_steps(2);
        let sent: Vec<FromPage> = asked.try_iter().collect();
        assert_eq!(
            sent,
            [FromPage::Seek {
                id: Some("e1".into())
            }]
        );
    }

    #[test]
    fn a_hover_on_a_branch_row_says_its_count_against_the_version_it_builds_on() {
        use std::sync::mpsc::channel;

        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;

        struct Panel {
            history: History,
            state: State,
            end: ShellEnd,
        }

        let (asks, _asked) = channel();
        let (_tell, events) = channel();
        // e1 ← e2 on main; b1 branches from e1, and is drawn just above e2,
        // which holds more than e1 does.
        let rows = vec![
            counted("e1", None, Some(2)),
            HistoryRow {
                head: true,
                ..counted("e2", Some("e1"), Some(5))
            },
            HistoryRow {
                tip: true,
                ..counted("b1", Some("e1"), Some(3))
            },
        ];
        let panel = Panel {
            history: History::default(),
            state: State {
                history: Some(crate::shell::state::History {
                    rows,
                    current: Some("e2".into()),
                    status: None,
                    ..Default::default()
                }),
                ..State::default()
            },
            end: ShellEnd { events, asks },
        };
        let mut harness = Harness::builder()
            .with_size(egui::vec2(360.0, 320.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, panel: &mut Panel| {
                    panel.history.ui(ui, &panel.state, &panel.end);
                },
                panel,
            );
        harness.run_steps(2);
        harness.get_by_label("b1, 3 entities").hover();
        // A frame is a quarter second: the tooltip's delay is past.
        harness.run_steps(4);
        // The tooltip's text is one label, all its lines together.
        let _ = harness.get_by_label_contains("3 entities, 1 more than the version before");
    }

    #[test]
    fn a_rows_menu_bookmarks_it_and_renames_or_removes_each_bookmark_on_it() {
        let plain = row("a", None);
        assert_eq!(
            menu_items(&plain),
            [("Bookmark this version…".to_string(), RowAction::Bookmark)]
        );
        let marked = HistoryRow {
            bookmarks: vec!["a name longer than sixteen".into(), "moat".into()],
            ..row("b", None)
        };
        let labels: Vec<String> = menu_items(&marked).into_iter().map(|(l, _)| l).collect();
        assert_eq!(
            labels,
            [
                "Bookmark this version…",
                "Rename bookmark \"a name longer t…\"…",
                "Remove bookmark \"a name longer t…\"",
                "Rename bookmark \"moat\"…",
                "Remove bookmark \"moat\"",
            ]
        );
        // The action carries the whole name, as written.
        assert_eq!(
            menu_items(&marked)[2].1,
            RowAction::Remove("a name longer than sixteen".into())
        );
        assert_eq!(
            badge_text(&marked.bookmarks).unwrap(),
            "a name longer t… +1"
        );
        assert_eq!(badge_text(&[]), None);
        assert_eq!(
            label(&marked),
            "b, no longer folds, bookmarked \"a name longer than sixteen\", bookmarked \"moat\""
        );
    }

    #[test]
    fn a_right_click_on_a_row_bookmarks_it_and_removes_a_bookmark() {
        use std::sync::mpsc::channel;

        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;

        struct Panel {
            history: History,
            state: State,
            end: ShellEnd,
        }

        let (asks, asked) = channel();
        let (_tell, events) = channel();
        let rows = vec![
            counted("e1", None, Some(2)),
            HistoryRow {
                head: true,
                tip: true,
                bookmarks: vec!["moat".into()],
                ..counted("e2", Some("e1"), Some(3))
            },
        ];
        let panel = Panel {
            history: History::default(),
            state: State {
                history: Some(crate::shell::state::History {
                    rows,
                    current: Some("e2".into()),
                    status: None,
                    ..Default::default()
                }),
                ..State::default()
            },
            end: ShellEnd { events, asks },
        };
        let mut harness = Harness::builder()
            .with_size(egui::vec2(420.0, 320.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, panel: &mut Panel| {
                    panel.history.ui(ui, &panel.state, &panel.end);
                },
                panel,
            );
        harness.run_steps(2);

        // A right-click opens the row's menu; its first item opens the
        // name field, and Bookmark asks for that entry by id.
        harness.get_by_label("e1, 2 entities").click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Bookmark this version…").click();
        harness.run_steps(2);
        harness
            .get_by_role(egui::accesskit::Role::TextInput)
            .type_text("before the moat");
        harness.run_steps(2);
        harness.get_by_label("Bookmark").click();
        harness.run_steps(2);
        // The canvas takes it; the panel may ask again.
        harness
            .state_mut()
            .state
            .history
            .as_mut()
            .unwrap()
            .bookmark_answer = localgpt_gen::gen3d::live::BookmarkAnswer {
            n: 1,
            refused: None,
        };
        harness.run_steps(2);

        // The bookmarked row says its bookmark, and its menu removes it.
        harness
            .get_by_label("e2, 3 entities, main, bookmarked \"moat\"")
            .click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Remove bookmark \"moat\"").click();
        harness.run_steps(2);

        let sent: Vec<FromPage> = asked.try_iter().collect();
        assert_eq!(
            sent,
            [
                FromPage::HistoryBookmark {
                    edit: BookmarkEdit::Make {
                        name: "before the moat".into(),
                        at: Some("e1".into()),
                    }
                },
                FromPage::HistoryBookmark {
                    edit: BookmarkEdit::Remove {
                        name: "moat".into()
                    }
                },
            ]
        );
    }

    #[test]
    fn a_refused_name_stays_in_its_field_and_a_rename_asks_from_the_old_name() {
        use std::sync::mpsc::channel;

        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use localgpt_gen::gen3d::live::BookmarkAnswer;

        struct Panel {
            history: History,
            state: State,
            end: ShellEnd,
        }

        let (asks, asked) = channel();
        let (_tell, events) = channel();
        let rows = vec![
            HistoryRow {
                bookmarks: vec!["keep".into()],
                ..counted("e1", None, Some(2))
            },
            HistoryRow {
                head: true,
                tip: true,
                bookmarks: vec!["moat".into()],
                ..counted("e2", Some("e1"), Some(3))
            },
        ];
        let panel = Panel {
            history: History::default(),
            state: State {
                history: Some(crate::shell::state::History {
                    rows,
                    current: Some("e2".into()),
                    status: None,
                    ..Default::default()
                }),
                ..State::default()
            },
            end: ShellEnd { events, asks },
        };
        let mut harness = Harness::builder()
            .with_size(egui::vec2(520.0, 360.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, panel: &mut Panel| {
                    panel.history.ui(ui, &panel.state, &panel.end);
                },
                panel,
            );
        harness.run_steps(2);
        let field = |harness: &Harness<'_, Panel>| harness.state().history.naming.is_some();
        let shown = |harness: &Harness<'_, Panel>| {
            harness
                .state()
                .history
                .naming
                .as_ref()
                .and_then(|n| n.refused.clone())
        };
        let text = |harness: &Harness<'_, Panel>| {
            harness
                .state()
                .history
                .naming
                .as_ref()
                .map(|n| n.text.clone())
        };
        // A snapshot from the canvas, joined as the shell joins them: its
        // newest answer to a window ask (refused or taken), and beside it a
        // status that may be any event's.
        let answer = |harness: &mut Harness<'_, Panel>, refused: Option<&str>, status: &str| {
            let history = harness.state_mut().state.history.as_mut().unwrap();
            history.bookmark_answer = BookmarkAnswer {
                n: history.bookmark_answer.n + 1,
                refused: refused.map(str::to_string),
            };
            history.status = Some(status.into());
        };
        let input = || egui::accesskit::Role::TextInput;

        // A rename to the name it has: nothing asked, nothing refused, the
        // field done.
        harness
            .get_by_label("e2, 3 entities, main, bookmarked \"moat\"")
            .click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Rename bookmark \"moat\"…").click();
        harness.run_steps(2);
        harness.get_by_label("Rename").click();
        harness.run_steps(2);
        assert_eq!(asked.try_iter().count(), 0, "nothing asked");
        assert!(!field(&harness), "the field is done, with no refusal");

        // The rename path: the field opens holding the old name, and asks
        // from it.
        harness
            .get_by_label("e2, 3 entities, main, bookmarked \"moat\"")
            .click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Rename bookmark \"moat\"…").click();
        harness.run_steps(2);
        harness.get_by_role(input()).type_text(" wall");
        harness.run_steps(2);
        harness.get_by_label("Rename").click();
        harness.run_steps(2);
        assert_eq!(
            asked.try_iter().collect::<Vec<_>>(),
            [FromPage::HistoryBookmark {
                edit: BookmarkEdit::Rename {
                    from: "moat".into(),
                    to: "moat wall".into()
                }
            }]
        );
        // While it is out: a letter typed reaches the field, and the
        // button, Enter and the rows' bookmark entries send nothing.
        harness.get_by_role(input()).click();
        harness.run_steps(2);
        harness.get_by_role(input()).type_text("s");
        harness.run_steps(2);
        assert_eq!(text(&harness).as_deref(), Some("moat walls"));
        harness.get_by_label("Rename").click();
        harness.run_steps(2);
        assert_eq!(asked.try_iter().count(), 0, "the button waits");
        // Enter in the field: the button took its focus, so it is given back.
        harness.get_by_role(input()).click();
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(2);
        assert_eq!(asked.try_iter().count(), 0, "Enter waits");
        harness
            .get_by_label("e1, 2 entities, bookmarked \"keep\"")
            .click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Remove bookmark \"keep\"").click();
        harness.run_steps(2);
        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        assert_eq!(asked.try_iter().count(), 0, "one ask out at a time");
        assert!(field(&harness), "open until its own answer");
        // The rows moving is no answer (an agent's bookmark); a status that
        // is no refusal neither.
        harness.state_mut().state.history.as_mut().unwrap().rows[0]
            .bookmarks
            .push("agent's".into());
        harness.state_mut().state.history.as_mut().unwrap().status =
            Some("revision 4 · agent spawned a buoy".into());
        harness.run_steps(2);
        assert!(field(&harness), "only its own answer closes it");
        // Its answer, taken, in a snapshot joined with a later event's
        // status: the field is done, the text it had changed since or not.
        harness.state_mut().state.history.as_mut().unwrap().rows[1].bookmarks =
            vec!["moat wall".into()];
        answer(
            &mut harness,
            None,
            "refused: release the drag before moving through history",
        );
        harness.run_steps(2);
        assert!(!field(&harness), "taken: the field is done");

        // A name the authority would refuse, refused in place.
        harness
            .get_by_label("e2, 3 entities, main, bookmarked \"moat wall\"")
            .click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Bookmark this version…").click();
        harness.run_steps(2);
        harness.get_by_role(input()).type_text("keep");
        harness.run_steps(2);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(2);
        assert_eq!(
            shown(&harness).as_deref(),
            Some("\"keep\" already names e1 (r0): remove it first, or choose another name")
        );
        harness.get_by_label_contains("\"keep\" already names e1 (r0)");
        assert_eq!(asked.try_iter().count(), 0, "nothing asked");
        assert_eq!(text(&harness).as_deref(), Some("keep"));
        // One letter typed drops the reason given for the old text.
        harness.get_by_role(input()).type_text("e");
        harness.run_steps(2);
        assert_eq!(shown(&harness), None, "the old reason goes");
        assert!(
            harness
                .query_by_label_contains("already names e1")
                .is_none()
        );

        // Asked, a refusal the canvas gives later (a replay holds it) shows
        // in the field.
        harness.get_by_role(input()).type_text("r");
        harness.run_steps(2);
        harness.get_by_label("Bookmark").click();
        harness.run_steps(2);
        assert_eq!(asked.try_iter().count(), 1);
        const HELD: &str = "a replay is running; bookmarks wait for it";
        answer(&mut harness, Some(HELD), &format!("refused: {HELD}"));
        harness.run_steps(2);
        harness.get_by_label(HELD);
        assert_eq!(text(&harness).as_deref(), Some("keeper"));
        // Changed and asked again, refused in the same words: the reason
        // still shows under the field. The canvas's refusal gave the field
        // its focus back, so the letter reaches it with no click.
        harness.get_by_role(input()).type_text("s");
        harness.run_steps(2);
        assert_eq!(shown(&harness), None, "the old line goes");
        harness.get_by_label("Bookmark").click();
        harness.run_steps(2);
        assert_eq!(asked.try_iter().count(), 1);
        assert_eq!(shown(&harness), None, "nothing shown before the answer");
        answer(&mut harness, Some(HELD), &format!("refused: {HELD}"));
        harness.run_steps(2);
        assert_eq!(
            shown(&harness).as_deref(),
            Some(HELD),
            "the second refusal, in the same words, is shown under the field"
        );
        // Its refusal joined with a later status that is no refusal, then
        // with another event's refusal: the name's own reason is shown,
        // never the status, and the text is kept.
        for later in [
            "revision 5 · agent moved the crate",
            "refused: no entry 'zz' in this log",
        ] {
            harness.get_by_role(input()).click();
            harness.run_steps(2);
            harness.get_by_role(input()).type_text("x");
            harness.run_steps(2);
            harness.get_by_label("Bookmark").click();
            harness.run_steps(2);
            assert_eq!(asked.try_iter().count(), 1);
            answer(
                &mut harness,
                Some("an agent's proposal is on the canvas; it decides first"),
                later,
            );
            harness.run_steps(2);
            assert_eq!(
                shown(&harness).as_deref(),
                Some("an agent's proposal is on the canvas; it decides first"),
                "{later}"
            );
            assert!(field(&harness), "{later}");
        }
        assert_eq!(text(&harness).as_deref(), Some("keepersxx"));

        // Escape is the field's: pressed with the focus elsewhere it does
        // not drop the name; in the field it does.
        harness
            .get_by_label("e1, 2 entities, bookmarked \"keep\", bookmarked \"agent's\"")
            .click();
        harness.run_steps(2);
        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        assert!(field(&harness), "an Escape for the window");
        harness.get_by_role(input()).click();
        harness.run_steps(2);
        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        assert!(!field(&harness), "an Escape in the field");

        // A row's Remove is an ask too: while it is out the rows' entries
        // are inactive, and its answer is not a field's.
        let _ = asked.try_iter().count();
        harness
            .get_by_label("e2, 3 entities, main, bookmarked \"moat wall\"")
            .click_secondary();
        harness.run_steps(2);
        harness
            .get_by_label("Remove bookmark \"moat wall\"")
            .click();
        harness.run_steps(2);
        assert_eq!(asked.try_iter().count(), 1);
        harness
            .get_by_label("e2, 3 entities, main, bookmarked \"moat wall\"")
            .click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Bookmark this version…").click();
        harness.run_steps(2);
        assert!(!field(&harness), "inactive while the Remove is out");
        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        answer(
            &mut harness,
            Some("no bookmark named \"moat wall\""),
            "refused: no bookmark named \"moat wall\"",
        );
        harness.run_steps(2);
        harness
            .get_by_label("e2, 3 entities, main, bookmarked \"moat wall\"")
            .click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Bookmark this version…").click();
        harness.run_steps(2);
        assert!(field(&harness), "answered: the entries are active again");
        assert_eq!(shown(&harness), None, "the Remove's refusal is the bar's");

        // A field with a name typed and not asked; a row's Remove asks
        // meanwhile. Its answer, refused and then taken, is not the
        // field's: the field stays, its text kept and nothing under it.
        harness.get_by_role(input()).type_text("pier");
        harness.run_steps(2);
        let _ = asked.try_iter().count();
        for (name, refused) in [
            ("keep", Some("no bookmark named \"keep\"")),
            ("agent's", None),
        ] {
            harness
                .get_by_label("e1, 2 entities, bookmarked \"keep\", bookmarked \"agent's\"")
                .click_secondary();
            harness.run_steps(2);
            harness
                .get_by_label(&format!("Remove bookmark \"{name}\""))
                .click();
            harness.run_steps(2);
            assert_eq!(asked.try_iter().count(), 1, "{name}");
            answer(&mut harness, refused, "revision 6 · a bookmark changed");
            harness.run_steps(2);
            assert!(field(&harness), "{name}: the field stays");
            assert_eq!(text(&harness).as_deref(), Some("pier"), "{name}");
            assert_eq!(shown(&harness), None, "{name}: nothing under it");
        }

        // The field asks, then is let go: the wait outlives Cancel, so the
        // rows' entries stay inactive until the answer comes, and a field
        // opened after it shows nothing from that answer.
        harness.get_by_label("Bookmark").click();
        harness.run_steps(2);
        assert_eq!(asked.try_iter().count(), 1);
        harness.get_by_label("Cancel").click();
        harness.run_steps(2);
        assert!(!field(&harness), "let go");
        harness
            .get_by_label("e2, 3 entities, main, bookmarked \"moat wall\"")
            .click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Bookmark this version…").click();
        harness.run_steps(2);
        assert!(!field(&harness), "inactive after Cancel, until the answer");
        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        answer(
            &mut harness,
            Some("an agent's proposal is on the canvas; it decides first"),
            "refused: an agent's proposal is on the canvas; it decides first",
        );
        harness.run_steps(2);
        harness
            .get_by_label("e2, 3 entities, main, bookmarked \"moat wall\"")
            .click_secondary();
        harness.run_steps(2);
        harness.get_by_label("Bookmark this version…").click();
        harness.run_steps(2);
        assert!(field(&harness), "answered: active again");
        assert_eq!(
            shown(&harness),
            None,
            "nothing from the let-go ask's answer"
        );
    }

    #[test]
    fn transport_buttons_step_and_play_through_history() {
        use std::sync::mpsc::channel;

        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;

        struct Panel {
            history: History,
            state: State,
            end: ShellEnd,
        }

        let (asks, asked) = channel();
        let (_tell, events) = channel();
        let rows = vec![row("e1", None), row("e2", Some("e1"))];
        let panel = Panel {
            history: History::default(),
            state: State {
                history: Some(crate::shell::state::History {
                    rows,
                    current: Some("e2".into()),
                    status: None,
                    ..Default::default()
                }),
                playing: false,
                ..State::default()
            },
            end: ShellEnd { events, asks },
        };
        let mut harness = Harness::builder()
            .with_size(egui::vec2(360.0, 320.0))
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, panel: &mut Panel| {
                    panel.history.ui(ui, &panel.state, &panel.end);
                },
                panel,
            );
        harness.run_steps(2);

        let _ = harness.get_by_label("2 entries");
        let _ = harness.get_by_label("2 / 2");
        harness.get_by_label("⏮").click();
        harness.run_steps(2);
        harness.get_by_label("⏴").click();
        harness.run_steps(2);
        harness.get_by_label("▶").click();
        harness.run_steps(2);
        harness.get_by_label("⏵").click();
        harness.run_steps(2);
        harness.get_by_label("⏭").click();
        harness.run_steps(2);

        let sent: Vec<FromPage> = asked.try_iter().collect();
        assert_eq!(
            sent,
            [
                FromPage::Step { to: Step::First },
                FromPage::Step { to: Step::Prev },
                FromPage::Play { playing: true },
                FromPage::Step { to: Step::Next },
                FromPage::Step { to: Step::Last },
            ]
        );
    }
}
