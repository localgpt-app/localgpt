//! Every `overlap` note the lint gives on the worlds this repository holds:
//! the conformance scenes, Gen's templates, the gallery's worlds and the
//! authority corpus's worlds. A change that adds or loses one is a decision
//! to make here, by name, not a count that drifted.

use std::path::{Path, PathBuf};

use localgpt_world_agent::lint;
use localgpt_world_types as wt;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The files in `dir` (or, with `inside`, that file in each folder of it).
fn files(dir: &str, inside: Option<&str>, extension: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(root().join(dir))
        .unwrap_or_else(|e| panic!("{dir}: {e}"))
        .map(|entry| entry.unwrap().path())
        .filter_map(|path| match inside {
            Some(name) => Some(path.join(name)).filter(|p| p.is_file()),
            None => Some(path).filter(|p| p.extension().is_some_and(|e| e == extension)),
        })
        .collect();
    found.sort();
    assert!(!found.is_empty(), "no worlds in {dir}");
    found
}

fn read(path: &Path) -> wt::WorldManifest {
    let text = std::fs::read_to_string(path).unwrap();
    if path.extension().is_some_and(|e| e == "ron") {
        ron::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    } else {
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }
}

#[test]
fn the_overlap_notes_on_this_repositorys_worlds_are_these() {
    let worlds = [
        files("crates/world-types/conformance", None, "json"),
        files("crates/gen/templates", Some("world.ron"), "ron"),
        files("website-world/worlds", Some("manifest.json"), "json"),
        files("crates/world-agent/tests/corpus/worlds", None, "json"),
    ]
    .concat();
    let mut notes = Vec::new();
    for path in &worlds {
        let world = read(path);
        let name = path
            .strip_prefix(root())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        for d in lint::lint(&world).diagnostics {
            if d.code == lint::OVERLAP {
                notes.push(format!("{name}: {} / {}", d.message, d.hint));
            }
        }
    }
    assert_eq!(
        notes,
        [
            // Logs laid across under a fire: deliberate, and said. The two
            // logs share 12% of either, which the grid proves only as 9%, so
            // that pair is not.
            "crates/world-types/conformance/hierarchy_tours.json: \
             log_1 is partly inside campfire / z 0.7 clears campfire: 0.70 m along +z",
            "crates/world-types/conformance/hierarchy_tours.json: \
             log_2 is partly inside campfire / x -3.3 clears campfire: 0.70 m along +x",
            // A stepping stone run 12 cm into the cottage.
            "website-world/worlds/gen-basalt-lighthouse.world/manifest.json: \
             path_stone_2 is partly inside cottage / x -2.372 clears cottage: 0.32 m along +x",
        ],
        "{} worlds",
        worlds.len()
    );
}
