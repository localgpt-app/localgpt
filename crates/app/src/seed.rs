//! Seed worlds in the window: a place to walk in, made from a number, a
//! share code or an idea (`crates/seed`). What the bar's Seed panel drives.
//!
//! On a live canvas each ask is one entry of the world's history, committed
//! as any edit of the person's is ([`PersonIntent::Seed`]): a new number, a
//! code opened, one of the program's own numbers turned. In any other
//! window, a seed world is a new package, opened in a window of its own,
//! since a live canvas is a launch-time shape.
//!
//! An idea in words is for the person's own agent, in the terminal: the
//! panel puts it there as a paste would, or on the clipboard, and never
//! presses Enter. The agent writes the settings and the program, checks them
//! and commits them with `localgpt world seed` (or the `world_seed` tool).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use localgpt_gen::gen3d::canvas_edit::PersonIntent;
use localgpt_gen::gen3d::seed::{Seed, SeedView, Walking};
use localgpt_world_agent::generate::{self, new_number, seed_package};
use serde::Serialize;

use crate::open::Launch;

/// What the bar's Seed panel asks.
#[derive(Message, Debug, Clone, PartialEq)]
pub enum SeedAsk {
    /// Another number for the world that stands; with none, a world from a
    /// number.
    Number,
    /// The world a code or a number makes.
    Open(String),
    /// One of the program's own numbers, turned.
    Set { name: String, value: f64 },
    /// Walk, or fly.
    Walk(bool),
}

/// What the panel shows.
#[derive(Serialize, Debug, Clone, Default, PartialEq)]
pub struct SeedPanelView {
    /// A live canvas: what is asked happens in this window.
    pub canvas: bool,
    pub walking: bool,
    pub world: SeedView,
    /// What was last done or refused, in a window that is no canvas; a
    /// canvas says it in its status.
    pub note: Option<String>,
}

#[derive(Resource, Default)]
pub struct SeedPanel {
    view: SeedPanelView,
    rev: u64,
}

impl SeedPanel {
    /// Bumped whenever the view changes, so it is sent only then.
    pub fn rev(&self) -> u64 {
        self.rev
    }

    pub fn view(&self) -> &SeedPanelView {
        &self.view
    }
}

pub struct SeedPlugin {
    pub canvas: bool,
}

impl Plugin for SeedPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(SeedPanel {
            view: SeedPanelView {
                canvas: self.canvas,
                ..Default::default()
            },
            rev: 1,
        })
        .add_message::<SeedAsk>()
        .add_systems(Update, (asks, track).chain());
    }
}

fn asks(
    mut asks: MessageReader<SeedAsk>,
    mut panel: ResMut<SeedPanel>,
    mut intents: Option<ResMut<Messages<PersonIntent>>>,
    seed: Option<Res<Seed>>,
    mut walking: Option<ResMut<Walking>>,
    launch: Res<Launch>,
) {
    for ask in asks.read() {
        let stands = seed.as_ref().is_some_and(|s| s.view().here.is_some());
        let (ask, what) = match ask {
            SeedAsk::Walk(on) => {
                if let Some(walking) = &mut walking {
                    walking.set(*on);
                }
                continue;
            }
            ask => match worked_out(ask, stands) {
                Some(work) => work,
                None => continue,
            },
        };
        if let (true, Some(intents)) = (panel.view.canvas, &mut intents) {
            intents.write(PersonIntent::Seed { ask, what });
            continue;
        }
        let made = package(&launch.workspace, &ask, &what)
            .and_then(|(name, dir)| crate::share::open_window(&window(&dir), None).map(|()| name));
        let note = match made {
            Ok(name) => format!("{name} opens in a window of its own"),
            Err(why) => why,
        };
        panel.view.note = Some(note);
        panel.rev += 1;
    }
}

/// An ask as the authority takes it, and what its entry says.
fn worked_out(ask: &SeedAsk, stands: bool) -> Option<(generate::SeedAsk, String)> {
    let mut out = generate::SeedAsk::default();
    let what = match ask {
        SeedAsk::Number => {
            let number = new_number();
            if stands {
                out.number = Some(number);
            } else {
                out.what = Some(number.to_string());
            }
            format!("number {number}")
        }
        SeedAsk::Open(code) => {
            let code = code.trim();
            if code.is_empty() {
                return None;
            }
            out.what = Some(code.to_string());
            // Another place: what a hand did to the last one stays with it,
            // an entry back.
            out.fresh = stands;
            match code.parse::<u32>() {
                Ok(number) => format!("number {number}"),
                Err(_) => "a share code opened".to_string(),
            }
        }
        SeedAsk::Set { name, value } => {
            out.set = vec![(name.clone(), value.to_string())];
            format!("{name} = {value}")
        }
        SeedAsk::Walk(_) => return None,
    };
    Some((out, what))
}

/// A new package for an ask, in the app's workspace, under the name of the
/// world it makes.
pub fn package(
    workspace: &Path,
    ask: &generate::SeedAsk,
    message: &str,
) -> Result<(String, PathBuf), String> {
    let work = generate::seed_ask(None, ask)?;
    let slug = localgpt_world_agent::session::slug(&work.name);
    let dir = (1..)
        .map(|n| match n {
            1 => format!("{slug}-{}.world", work.number),
            n => format!("{slug}-{}-{n}.world", work.number),
        })
        .map(|name| workspace.join("seeds").join(name))
        .find(|dir| !dir.exists())
        .unwrap_or_default();
    // The number a chance gave is part of the ask from here.
    let ask = generate::SeedAsk {
        number: Some(work.number),
        ..ask.clone()
    };
    let author = localgpt_gen::gen3d::live::person();
    seed_package(&dir, &ask, &author, message)?;
    Ok((format!("{}, number {}", work.name, work.number), dir))
}

fn window(dir: &Path) -> [OsString; 2] {
    ["--world".into(), dir.as_os_str().to_owned()]
}

/// What `--seed` names, as an ask: a seed file, a code or a number, or a
/// number of chance's.
pub fn named(what: Option<&str>) -> Result<(generate::SeedAsk, String), String> {
    let Some(what) = what else {
        return worked_out(&SeedAsk::Number, false).ok_or_else(String::new);
    };
    let path = Path::new(what);
    if path.is_file() {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{what}: {e}"))?;
        let ask = generate::SeedAsk {
            what: Some(text),
            ..Default::default()
        };
        return Ok((ask, format!("made from {}", crate::file_name(path))));
    }
    worked_out(&SeedAsk::Open(what.to_string()), false)
        .ok_or_else(|| "--seed takes a number, a share code or a seed file".to_string())
}

/// The panel's view, as the canvas has it.
fn track(mut panel: ResMut<SeedPanel>, seed: Option<Res<Seed>>, walking: Option<Res<Walking>>) {
    let world = seed.as_ref().map(|s| s.view());
    let on = walking.is_some_and(|w| w.on());
    let shown = &panel.view;
    if shown.walking == on && world.is_none_or(|w| *w == shown.world) {
        return;
    }
    if let Some(world) = world {
        let world = world.clone();
        panel.view.world = world;
    }
    panel.view.walking = on;
    panel.rev += 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_number_keeps_the_place_and_a_code_is_another() {
        let (ask, what) = worked_out(&SeedAsk::Number, true).unwrap();
        assert!(ask.what.is_none() && !ask.fresh);
        assert_eq!(what, format!("number {}", ask.number.unwrap()));

        let (ask, _) = worked_out(&SeedAsk::Number, false).unwrap();
        assert!(ask.what.is_some_and(|w| w.parse::<u32>().is_ok()));

        let (ask, what) = worked_out(&SeedAsk::Open(" 14 ".into()), true).unwrap();
        assert_eq!((ask.what.as_deref(), ask.fresh), (Some("14"), true));
        assert_eq!(what, "number 14");
        assert!(worked_out(&SeedAsk::Open("  ".into()), true).is_none());

        let set = SeedAsk::Set {
            name: "houses".into(),
            value: 7.0,
        };
        let (ask, what) = worked_out(&set, true).unwrap();
        assert_eq!(ask.set, [("houses".to_string(), "7".to_string())]);
        assert_eq!(what, "houses = 7");
    }

    #[test]
    fn a_seed_world_is_a_package_under_its_own_name() {
        let workspace = std::env::temp_dir().join(format!("lga-seed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&workspace);
        let (ask, message) = named(Some("14")).unwrap();
        let (name, dir) = package(&workspace, &ask, &message).unwrap();
        assert_eq!(name, "Lantern village, pine valley, number 14");
        assert!(dir.ends_with("seeds/lantern-village-pine-valley-14.world"));
        assert!(localgpt_world_agent::live::is_package(&dir));
        // Another of the same goes beside it.
        let (_, twin) = package(&workspace, &ask, &message).unwrap();
        assert!(twin.ends_with("seeds/lantern-village-pine-valley-14-2.world"));

        // A mistake is said, and leaves nothing.
        let (ask, message) = named(Some("not a code")).unwrap();
        assert!(package(&workspace, &ask, &message).is_err());
        let there = std::fs::read_dir(workspace.join("seeds")).unwrap().count();
        assert_eq!(there, 2);
        let _ = std::fs::remove_dir_all(&workspace);
    }
}
