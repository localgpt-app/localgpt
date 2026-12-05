//! What's new: the app's own short list per release (`crates/app/whats-new.md`,
//! built in), opened from the bar and from the key map's foot. It is shown,
//! never remembered: no badge, nothing on disk.
//!
//! The file says how it is written. A test holds it to that, and to the
//! workspace's version: the version has a section of its own, with at most
//! `Next` above it, so a release whose section nobody wrote fails its CI
//! before it is tagged.

use eframe::egui::{self, RichText};

use super::theme;

/// The file, as the app carries it.
pub const TEXT: &str = include_str!("../../whats-new.md");

/// The heading of work not released yet.
pub const NEXT: &str = "Next";

/// One release's section: its heading (`Next` or a version) and its items.
#[derive(Debug, PartialEq)]
pub struct Section<'a> {
    pub heading: &'a str,
    pub items: Vec<&'a str>,
}

/// The sections, newest first, as written: everything before the first
/// `## ` is the file's own note. An item is a `- ` line, and the lines
/// indented under it continue it.
pub fn sections(text: &str) -> Vec<Section<'_>> {
    let mut out: Vec<Section<'_>> = Vec::new();
    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            out.push(Section {
                heading: heading.trim(),
                items: Vec::new(),
            });
        } else if let Some(section) = out.last_mut()
            && let Some(item) = line.strip_prefix("- ")
        {
            section.items.push(item.trim());
        }
    }
    out
}

/// The heading as the window says it.
fn title(heading: &str) -> String {
    if heading == NEXT {
        "Not released yet".to_string()
    } else {
        format!("LocalGPT {heading}")
    }
}

/// The list, open or not, and the widget that holds the keys while it is.
#[derive(Default)]
pub struct WhatsNew {
    pub open: bool,
    grab: bool,
}

impl WhatsNew {
    fn id() -> egui::Id {
        egui::Id::unique("what's new")
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.grab = self.open;
    }

    pub fn ui(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        let modal = egui::Modal::new(Self::id().with("modal")).show(ctx, |ui| {
            // Its keys while it is open, as the key map's: nothing behind
            // it plays or flies.
            let holder = ui.interact(
                egui::Rect::from_min_size(ui.min_rect().min, egui::Vec2::ZERO),
                Self::id(),
                egui::Sense::focusable_noninteractive(),
            );
            if std::mem::take(&mut self.grab) {
                holder.request_focus();
            }
            ui.set_width(520.0);
            // The title on the left, its × on the right.
            let (_, close) = egui::Sides::new().show(
                ui,
                |ui| ui.strong("What's new"),
                |ui| ui.small_button("×").on_hover_text("Close (Esc)").clicked(),
            );
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .max_height(ui.ctx().content_rect().height() * 0.7)
                .show(ui, |ui| {
                    for section in sections(TEXT) {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(title(section.heading))
                                .color(theme::ACCENT)
                                .strong(),
                        );
                        for item in section.items {
                            ui.horizontal_top(|ui| {
                                ui.label(RichText::new("•").color(theme::MUTED));
                                ui.add(egui::Label::new(item).wrap());
                            });
                        }
                    }
                });
            close
        });
        if modal.inner || modal.should_close() {
            self.open = false;
            ctx.memory_mut(|m| m.surrender_focus(Self::id()));
        }
    }
}

/// A version's numbers, for its order.
#[cfg(test)]
fn version(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.split('.').map(|p| p.parse::<u64>().ok());
    let v = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(v)
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    #[test]
    fn the_file_is_sections_of_three_to_seven_plain_items_newest_first() {
        let sections = sections(TEXT);
        assert!(!sections.is_empty(), "whats-new.md has no section");
        let mut last = None;
        for (i, section) in sections.iter().enumerate() {
            let n = section.items.len();
            assert!(
                (3..=7).contains(&n),
                "whats-new.md's {} has {n} items: three to seven",
                section.heading
            );
            for item in &section.items {
                assert!(
                    !item.contains('`') && !item.contains('*'),
                    "whats-new.md's {} shows its words as they are: {item}",
                    section.heading
                );
            }
            if section.heading == NEXT {
                assert_eq!(i, 0, "only the first section may be {NEXT}");
                continue;
            }
            let v = version(section.heading).unwrap_or_else(|| {
                panic!(
                    "whats-new.md's heading {:?} is neither {NEXT} nor X.Y.Z",
                    section.heading
                )
            });
            assert!(
                last.is_none_or(|l| v < l),
                "whats-new.md's {} is out of order: newest first",
                section.heading
            );
            last = Some(v);
        }
    }

    /// The release step: `cargo release version X.Y.Z` makes the workspace
    /// X.Y.Z, and this fails until whats-new.md has an `## X.Y.Z` (the
    /// `Next` section renamed), before anything is tagged.
    #[test]
    fn the_workspace_version_has_its_section() {
        let ours = env!("CARGO_PKG_VERSION");
        let headings: Vec<&str> = sections(TEXT).iter().map(|s| s.heading).collect();
        let newest = headings.iter().find(|h| **h != NEXT).copied();
        assert_eq!(
            newest,
            Some(ours),
            "crates/app/whats-new.md has no section for {ours}, the workspace's version: \
             rename its `## {NEXT}` to `## {ours}` (docs/releasing.md); its newest is {newest:?}"
        );
        // Not older than the workspace, whatever came above it.
        let ours = version(ours).unwrap();
        for heading in headings.iter().filter(|h| **h != NEXT) {
            assert!(
                version(heading).unwrap() <= ours,
                "{heading} is ahead of {ours:?}"
            );
        }
    }

    #[test]
    fn the_list_opens_with_every_section_and_closes() {
        let mut harness = Harness::builder()
            .with_size(egui::vec2(900.0, 1600.0))
            .allow_missing_glyphs()
            .build_ui_state(
                |ui, news: &mut WhatsNew| news.ui(ui.ctx()),
                WhatsNew::default(),
            );
        harness.run_steps(2);
        assert!(harness.query_by_label("What's new").is_none());
        harness.state_mut().toggle();
        harness.run_steps(2);
        let sections = sections(TEXT);
        let _ = harness.get_by_label("What's new");
        for section in &sections {
            let _ = harness.get_by_label(&title(section.heading));
        }
        for item in sections.iter().flat_map(|s| &s.items) {
            let _ = harness.get_by_label(item);
        }
        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
        assert!(!harness.state().open);
        // And its ×, clicked.
        harness.state_mut().toggle();
        harness.run_steps(2);
        harness.get_by_label("×").click();
        harness.run_steps(2);
        assert!(!harness.state().open, "× closes the list");
    }

    #[test]
    fn versions_read_as_three_numbers() {
        assert_eq!(version("0.7.0"), Some((0, 7, 0)));
        assert_eq!(version("0.10.2"), Some((0, 10, 2)));
        assert!(version("0.7").is_none() && version("0.7.0.1").is_none());
        assert!(version(NEXT).is_none());
    }
}
