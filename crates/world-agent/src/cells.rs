//! Map cells: the authority's half of the format's geo frame extension
//! (`ext-h3`, spec/extensions/h3.md, version 0.1).
//!
//! A world that lives on a globe pins each entity to a cell of the H3 grid,
//! with an integer transform in that cell's frame, beside the core transform
//! a flat reader draws. The integers are the truth and the core transform is
//! derived from them, so an edit that changed one and not the other would
//! leave the entity in two places. [`settle`] runs on every op before it is
//! applied and keeps the two together:
//!
//! - an op that touches no placement and no placed entity's transform is
//!   left exactly as sent;
//! - an op that sets a placement gets the core transform the placement
//!   derives to, whatever transform came with it;
//! - an op that moves, turns or scales a placed entity gets the placement
//!   that says so, and commits with both. Only the integers the edit reaches
//!   change: turning a thing leaves its cell and translation alone;
//! - what the extension has no answer for is refused with the reason, never
//!   committed as two truths.
//!
//! The format's crate embeds no H3 library and takes a cell's centre as
//! data; here it comes from `h3o`. The derivation is the crate's own.
//!
//! An undo goes round this: an inverse holds the exact values both halves
//! had, and settling it again could only lose that.

use std::str::FromStr;

use h3o::CellIndex;
use localgpt_world_sync::WorldDoc;
use localgpt_world_types as wt;
use openworldformat::ext_h3::{
    self, BODY_EARTH, EARTH_RADIUS_M, EXT_H3_KEY, ExtH3Frame, ExtH3Placement, LatLng,
};
use serde_json::{Value, json};
use wt::{EditOp, EntityId, EnvironmentDef, WorldEntity, WorldManifest, WorldTransform};

/// The extension's key, on entities and on the environment.
pub const EXTENSION: &str = EXT_H3_KEY;

/// How far a core transform may stand from what its placement derives to
/// and still be the same place: metres. A producer writes the core
/// transform rounded, and an `f32` a few kilometres out holds half a
/// millimetre.
const SAME_PLACE_M: f32 = 0.01;
/// The same for a turn, degrees: one rotation unit.
const SAME_TURN_DEG: f32 = 0.01;
/// The same for a scale, as a share of it: one scale unit is 0.07%.
const SAME_SCALE: f32 = 0.001;
/// How far outside its cell a thing may stand and still be in it, in
/// translation units. Rounding to a unit moves a point by up to 0.71 of one,
/// so a thing set down on a cell's edge can end up just past it: it is that
/// cell's all the same, not one its producer pinned from elsewhere.
const EDGE_UNITS: f64 = 2.0;
/// Half a turn in rotation units, the most the schema lets one hold.
const HALF_TURN: i64 = 18_000;

/// An entity's placement, read and checked, with its cell's centre.
#[derive(Debug, Clone)]
struct Pin {
    placement: ExtH3Placement,
    cell: CellIndex,
    centre: LatLng,
}

fn centre_of(cell: CellIndex) -> LatLng {
    let centre = h3o::LatLng::from(cell);
    LatLng {
        lat: centre.lat(),
        lng: centre.lng(),
    }
}

/// The cell an index names, held to what the schema says of it: 15
/// lowercase hexadecimal digits, a cell of the grid, and the resolution
/// stated beside it.
fn cell_of(index: &str, resolution: u8) -> Result<CellIndex, String> {
    let digits = index.len() == 15
        && index
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !digits {
        return Err(format!(
            "/cell: \"{index}\" is not an H3 cell: 15 lowercase hexadecimal digits"
        ));
    }
    let cell = CellIndex::from_str(index)
        .map_err(|_| format!("/cell: \"{index}\" is not a cell of the H3 grid"))?;
    let encoded = u8::from(cell.resolution());
    if encoded != resolution {
        return Err(format!(
            "/resolution: {resolution}, and cell {index} is one of resolution {encoded}"
        ));
    }
    Ok(cell)
}

/// Read an entity's block. The error starts with the pointer to the field.
fn read_pin(block: &Value) -> Result<Pin, String> {
    let placement: ExtH3Placement =
        serde_json::from_value(block.clone()).map_err(|e| format!(": {e}"))?;
    let cell = cell_of(&placement.cell, placement.resolution)?;
    if let Some(axis) = placement
        .rotation
        .iter()
        .position(|r| !(-HALF_TURN..=HALF_TURN).contains(r))
    {
        return Err(format!(
            "/rotation/{axis}: {} is outside -{HALF_TURN}..{HALF_TURN}, hundredths of a degree",
            placement.rotation[axis]
        ));
    }
    Ok(Pin {
        centre: centre_of(cell),
        cell,
        placement,
    })
}

/// The frame an environment declares, if it declares one.
fn frame_of(environment: Option<&EnvironmentDef>) -> Result<Option<ExtH3Frame>, String> {
    let Some(block) = environment.and_then(|env| env.extra.get(EXTENSION)) else {
        return Ok(None);
    };
    let frame: ExtH3Frame = serde_json::from_value(block.clone())
        .map_err(|e| format!("the environment's {EXTENSION}: {e}"))?;
    cell_of(&frame.cell, frame.resolution)
        .map_err(|e| format!("the environment's {EXTENSION}{e}"))?;
    Ok(Some(frame))
}

/// Where the world's local zero is on the globe: the centre of the
/// environment's cell, or `None` when it declares no frame and every
/// entity's own cell is its origin.
fn origin_of(environment: Option<&EnvironmentDef>) -> Result<Option<LatLng>, String> {
    let Some(frame) = frame_of(environment)? else {
        return Ok(None);
    };
    if frame.body != BODY_EARTH {
        return Err(format!(
            "the world's frame is on \"{}\", and the extension has units for \"{BODY_EARTH}\" alone",
            frame.body
        ));
    }
    Ok(Some(centre_of(cell_of(&frame.cell, frame.resolution)?)))
}

/// The core transform a placement derives to, `visible` aside.
fn derive(pin: &Pin, origin: Option<LatLng>) -> Result<WorldTransform, String> {
    ext_h3::derive_transform(origin, pin.centre, &pin.placement).ok_or_else(|| {
        format!(
            "its placement is on \"{}\", and the extension has units for \"{BODY_EARTH}\" alone",
            pin.placement.body
        )
    })
}

/// Whether two transforms put a thing in the same place, turn and size,
/// exactly. `visible` is no part of a placement.
fn unmoved(a: &WorldTransform, b: &WorldTransform) -> bool {
    a.position == b.position && a.rotation_degrees == b.rotation_degrees && a.scale == b.scale
}

/// [`unmoved`], as near as a producer's rounding leaves it.
fn agree(a: &WorldTransform, b: &WorldTransform) -> bool {
    (0..3).all(|i| {
        let turn = (a.rotation_degrees[i] - b.rotation_degrees[i]).rem_euclid(360.0);
        (a.position[i] - b.position[i]).abs() <= SAME_PLACE_M
            && turn.min(360.0 - turn) <= SAME_TURN_DEG
            && (a.scale[i] - b.scale[i]).abs() <= SAME_SCALE * b.scale[i].abs().max(1.0)
    })
}

/// The point on the sphere under local metres `at` in the frame at `origin`.
fn under(origin: LatLng, at: [f64; 3]) -> Option<h3o::LatLng> {
    let (sin_lat, cos_lat) = origin.lat.to_radians().sin_cos();
    let (sin_lng, cos_lng) = origin.lng.to_radians().sin_cos();
    let east = [-sin_lng, cos_lng, 0.0];
    let up = [cos_lat * cos_lng, cos_lat * sin_lng, sin_lat];
    let south = [sin_lat * cos_lng, sin_lat * sin_lng, -cos_lat];
    let [x, y, z]: [f64; 3] = std::array::from_fn(|i| {
        (EARTH_RADIUS_M + at[1]) * up[i] + at[0] * east[i] + at[2] * south[i]
    });
    h3o::LatLng::new(z.atan2(x.hypot(y)).to_degrees(), y.atan2(x).to_degrees()).ok()
}

/// Degrees as rotation units within the half turn the schema allows.
fn turn_units(degrees: f32) -> i64 {
    let units = ext_h3::quantize_rotation(f64::from(degrees));
    if (-HALF_TURN..=HALF_TURN).contains(&units) {
        units
    } else {
        (units + HALF_TURN).rem_euclid(2 * HALF_TURN) - HALF_TURN
    }
}

/// `block` after its entity went from core transform `from` to `to`: only
/// the fields the edit reaches change, and a field it does not reach keeps
/// its integers, its spelling (a default left out stays out) and whatever
/// else the block holds.
///
/// An axis the edit left alone is read from the placement and not from the
/// core transform, which is a rounded view of it. A thing that stood in its
/// own cell goes to the cell it now stands over; one its producer pinned to
/// a cell it does not stand in keeps that cell, and so does every entity of
/// a world with no frame, where the cell is the only origin there is.
fn follow(
    block: &Value,
    pin: &Pin,
    origin: Option<LatLng>,
    from: &WorldTransform,
    to: &WorldTransform,
) -> Result<Value, String> {
    let numbers = to
        .position
        .iter()
        .chain(&to.rotation_degrees)
        .chain(&to.scale);
    if !numbers.clone().all(|v| v.is_finite()) {
        return Err("a number in its transform is not finite".into());
    }
    let unit =
        ext_h3::translation_unit_m(pin.placement.resolution).ok_or("its resolution has no unit")?;
    let mut next = pin.placement.clone();

    if from.position != to.position {
        let zero = origin.unwrap_or(pin.centre);
        let stood = ext_h3::local_position(
            zero,
            pin.centre,
            pin.placement.translation.map(|t| t as f64 * unit),
        );
        let stands: [f64; 3] = std::array::from_fn(|i| {
            if from.position[i] == to.position[i] {
                stood[i]
            } else {
                f64::from(to.position[i])
            }
        });
        let mut centre = pin.centre;
        if origin.is_some() {
            let resolution = pin.cell.resolution();
            let over = |at| under(zero, at).map(|point| point.to_cell(resolution));
            let [x, up, z] = pin.placement.translation.map(|t| t as f64 * unit);
            let inward = 1.0 - (EDGE_UNITS * unit / x.hypot(z)).min(1.0);
            let inside = ext_h3::local_position(zero, pin.centre, [x * inward, up, z * inward]);
            if over(inside) == Some(pin.cell)
                && let Some(cell) = over(stands).filter(|cell| *cell != pin.cell)
            {
                centre = centre_of(cell);
                next.cell = format!("{:x}", u64::from(cell));
            }
        }
        // The derivation read the other way: the same point, in the frame of
        // its cell, is the origin's offset from that cell plus its metres.
        let metres = ext_h3::local_position(centre, zero, stands);
        next.translation = metres.map(|m| (m / unit).round() as i64);
    }
    for axis in 0..3 {
        if from.rotation_degrees[axis] != to.rotation_degrees[axis] {
            next.rotation[axis] = turn_units(to.rotation_degrees[axis]);
        }
        if from.scale[axis] != to.scale[axis] {
            next.scale[axis] =
                ext_h3::quantize_scale(f64::from(to.scale[axis])).ok_or_else(|| {
                    format!(
                        "a placement holds a scale as its logarithm, so it can't be {}",
                        to.scale[axis]
                    )
                })?;
        }
    }

    let mut out = block.clone();
    let was = &pin.placement;
    if next.cell != was.cell {
        out["cell"] = json!(next.cell);
    }
    for (field, now, then) in [
        ("translation", next.translation, was.translation),
        ("rotation", next.rotation, was.rotation),
        ("scale", next.scale, was.scale),
    ] {
        if now != then {
            out[field] = json!(now);
        }
    }
    Ok(out)
}

fn placed(entity: &WorldEntity) -> bool {
    entity.extra.contains_key(EXTENSION)
}

/// The nearest ancestor whose own transform is not the identity, for an
/// entity under `parent`: there, a core transform is in that parent's frame
/// and the extension derives one in the world's.
fn moved_ancestor(world: &WorldDoc, mut parent: Option<EntityId>) -> Option<&WorldEntity> {
    // Bounded by the world's size: a cycle is validation's to report.
    for _ in 0..=world.len() {
        let entity = world.get(parent?.0)?;
        if !unmoved(&entity.transform, &WorldTransform::default()) {
            return Some(entity);
        }
        parent = entity.parent;
    }
    None
}

/// Refuse a placement under a parent that moves it.
fn stands_in_the_world(
    world: &WorldDoc,
    name: &str,
    parent: Option<EntityId>,
) -> Result<(), String> {
    match moved_ancestor(world, parent) {
        None => Ok(()),
        Some(ancestor) => Err(format!(
            "{name} is pinned to a map cell and hangs under {}, which is moved, turned or scaled: \
             {EXTENSION} places an entity in the world, not in a parent, so the two can't both \
             hold. Take it out from under the parent, or send \"{EXTENSION}\": null to unpin it",
            ancestor.name.as_str()
        )),
    }
}

/// `follow`, then the core transform the new placement derives to.
fn carry(
    name: &str,
    block: &Value,
    pin: &Pin,
    environment: Option<&EnvironmentDef>,
    from: &WorldTransform,
    to: &WorldTransform,
) -> Result<(Value, WorldTransform, String), String> {
    let stuck = |why: String| {
        format!(
            "{name} is pinned to a map cell, and its placement can't follow this change: {why}. \
             Send \"{EXTENSION}\": null in the same patch to unpin it"
        )
    };
    let origin = origin_of(environment).map_err(stuck)?;
    derive(pin, origin).map_err(stuck)?;
    let block = follow(block, pin, origin, from, to).map_err(stuck)?;
    let moved = read_pin(&block).map_err(|why| stuck(format!("{EXTENSION}{why}")))?;
    let mut transform = derive(&moved, origin).map_err(stuck)?;
    transform.visible = to.visible;
    let mut note = format!("{name} is pinned to a map cell, and its {EXTENSION} placement follows");
    if from.position != to.position {
        let unit = ext_h3::translation_unit_m(moved.placement.resolution).unwrap_or_default();
        note.push_str(&format!(", to the nearest {:.1} mm", unit * 1000.0));
    }
    if moved.cell != pin.cell {
        note.push_str(&format!(", into cell {}", moved.placement.cell));
    }
    Ok((block, transform, note))
}

/// Keep every placement `op` reaches and its core transform one truth,
/// before the op is applied to `world`. Returns what the receipt says of it;
/// an error refuses the op.
pub fn settle(op: &mut EditOp, world: &WorldDoc) -> Result<Vec<String>, String> {
    let mut notes = Vec::new();
    match op {
        EditOp::SpawnEntity { entity } => settle_spawn(entity, world, &mut notes)?,
        EditOp::ModifyEntity { id, patch } => {
            if let Some(now) = world.get(id.0) {
                settle_patch(now, patch, world, &mut notes)?;
            }
        }
        EditOp::SetEnvironment { env } => settle_frame(Some(env), world)?,
        EditOp::ModifyWorld { patch } => {
            if let Some(environment) = &patch.environment {
                settle_frame(environment.as_ref(), world)?;
            }
        }
        // Each inner op is read against the world the ones before it made.
        EditOp::Batch { ops } => {
            let mut trial = world.clone();
            for op in ops {
                notes.extend(settle(op, &trial)?);
                trial.apply(op).map_err(|e| format!("doesn't apply: {e}"))?;
            }
        }
        _ => {}
    }
    Ok(notes)
}

fn settle_spawn(
    entity: &mut WorldEntity,
    world: &WorldDoc,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let Some(block) = entity.extra.get(EXTENSION).cloned() else {
        return Ok(());
    };
    let pin = read_pin(&block).map_err(|e| format!("/SpawnEntity/entity/{EXTENSION}{e}"))?;
    if pin.placement.body != BODY_EARTH {
        return Ok(());
    }
    let name = entity.name.as_str().to_string();
    stands_in_the_world(world, &name, entity.parent)?;
    let sent = entity.transform.clone();
    // A copy of a placed entity, set down somewhere else: the placement is
    // the original's and the transform is where the copy goes.
    let original = world.entities().find(|e| {
        e.extra.get(EXTENSION) == Some(&block)
            && !unmoved(&e.transform, &sent)
            && !unmoved(&sent, &WorldTransform::default())
    });
    if let Some(original) = original {
        let environment = world.environment.as_ref();
        let (block, transform, note) =
            carry(&name, &block, &pin, environment, &original.transform, &sent)?;
        entity.extra.insert(EXTENSION.into(), block);
        entity.transform = transform;
        notes.push(note);
        return Ok(());
    }
    let mut derived = derive(&pin, origin_of(world.environment.as_ref())?)?;
    derived.visible = sent.visible;
    if !agree(&sent, &derived) && !unmoved(&sent, &WorldTransform::default()) {
        notes.push(placement_wins(&name));
    }
    entity.transform = derived;
    Ok(())
}

fn placement_wins(name: &str) -> String {
    format!(
        "{name} came with a transform and an {EXTENSION} placement that disagree: the placement \
         is what counts, and the transform now follows from it"
    )
}

fn settle_patch(
    now: &WorldEntity,
    patch: &mut wt::EntityPatch,
    world: &WorldDoc,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let name = now.name.as_str();
    let to = patch.transform.clone().unwrap_or(now.transform.clone());
    let moves = !unmoved(&now.transform, &to);
    let parent = patch.parent.unwrap_or(now.parent);
    let hangs_elsewhere = parent != now.parent;

    if (moves || hangs_elsewhere)
        && let Some(child) = world
            .subtree_entities_parent_first(now.id.0)
            .into_iter()
            .find(|e| e.id != now.id && placed(e))
    {
        return Err(format!(
            "{name} can't be moved or hung elsewhere: {} under it is pinned to a map cell, and \
             {EXTENSION} places an entity in the world, not in a parent. Move {} itself, or \
             unpin it with \"{EXTENSION}\": null",
            child.name.as_str(),
            child.name.as_str()
        ));
    }

    let had = now.extra.get(EXTENSION);
    let (block, set) = match patch.extra.get(EXTENSION) {
        // Unpinned: the core transform is all there is.
        Some(None) => return Ok(()),
        Some(Some(sent)) => (sent.clone(), had != Some(sent)),
        None => match had {
            None => return Ok(()),
            Some(had) => (had.clone(), false),
        },
    };
    if !(set || moves || hangs_elsewhere) {
        return Ok(());
    }
    let pin = match read_pin(&block) {
        Ok(pin) => pin,
        Err(e) if set => return Err(format!("/ModifyEntity/patch/{EXTENSION}{e}")),
        // One the world already held that does not read is no placement: the
        // entity is where its core transform says, and the lint says so.
        Err(_) => return Ok(()),
    };
    if set && pin.placement.body != BODY_EARTH {
        return Ok(());
    }
    stands_in_the_world(world, name, parent)?;
    if set {
        let mut derived = derive(&pin, origin_of(world.environment.as_ref())?)?;
        derived.visible = to.visible;
        if moves && !agree(&to, &derived) {
            notes.push(placement_wins(name));
        }
        patch.transform = Some(derived);
    } else if moves {
        let environment = world.environment.as_ref();
        let (block, transform, note) = carry(name, &block, &pin, environment, &now.transform, &to)?;
        patch.extra.insert(EXTENSION.into(), Some(block));
        patch.transform = Some(transform);
        notes.push(note);
    }
    Ok(())
}

/// The frame is every placed entity's origin, so once one stands in the
/// world it stays where it is; and a frame that does not read is refused
/// where it is written.
fn settle_frame(next: Option<&EnvironmentDef>, world: &WorldDoc) -> Result<(), String> {
    let block = |env: Option<&EnvironmentDef>| env.and_then(|e| e.extra.get(EXTENSION)).cloned();
    if block(next) == block(world.environment.as_ref()) {
        return Ok(());
    }
    let frame = frame_of(next)?;
    match frame_of(world.environment.as_ref()) {
        // Spelled another way (`body` written out), the same frame.
        Ok(now) if now == frame => return Ok(()),
        Ok(_) => {}
        // One that does not read is no frame to keep: this mends it.
        Err(_) => return Ok(()),
    }
    match world.entities().find(|e| placed(e)) {
        None => Ok(()),
        Some(entity) => Err(format!(
            "the environment's {EXTENSION} frame is the origin of every pinned entity, and {} is \
             pinned already: set the frame before anything is pinned",
            entity.name.as_str()
        )),
    }
}

/// What is wrong with a world's placements as they stand: a block that does
/// not read, and a core transform that is not where its placement is. Each
/// is the entity's name and what is wrong, for the lint.
///
/// A placement on a body the extension has no units for, and one under a
/// parent that moves it, have nothing to be compared with and are not named.
pub fn disagreements(manifest: &WorldManifest) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if !manifest.entities.iter().any(placed) {
        return out;
    }
    let environment = manifest.environment.as_ref();
    if let Err(e) = frame_of(environment) {
        out.push(("environment".into(), e));
        return out;
    }
    let Ok(origin) = origin_of(environment) else {
        return out;
    };
    let doc = WorldDoc::from_manifest(manifest).ok();
    for entity in manifest.entities.iter() {
        let Some(block) = entity.extra.get(EXTENSION) else {
            continue;
        };
        let name = entity.name.as_str();
        let pin = match read_pin(block) {
            Ok(pin) => pin,
            Err(e) => {
                out.push((
                    name.to_string(),
                    format!("{name}'s placement does not read: {EXTENSION}{e}"),
                ));
                continue;
            }
        };
        if doc
            .as_ref()
            .is_some_and(|doc| moved_ancestor(doc, entity.parent).is_some())
        {
            continue;
        }
        if let Ok(derived) = derive(&pin, origin)
            && !agree(&entity.transform, &derived)
        {
            out.push((
                name.to_string(),
                format!(
                    "{name} is drawn at {:?} and its {EXTENSION} placement puts it at {:?}",
                    entity.transform.position, derived.position
                ),
            ));
        }
    }
    out
}
