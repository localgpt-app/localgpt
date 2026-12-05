//! What a placing tool generates, written as a mesh file.
//!
//! A terrain, a path, a foliage patch, a raw mesh and the blockout's
//! terrain, paths and trees are geometry the format has no shape for, so
//! each is written once as a content-addressed mesh file in the workspace's
//! store and its entity names that file. The entity drawn now and every
//! respawn of it (undo, redo, a load, a session's op) then draw the same
//! thing: the first from the mesh in memory, the rest from the file.

use super::mesh_file::{self, Dropped, FileMaterial, Layout};
use bevy::prelude::*;
use localgpt_world_types as wt;
use std::path::Path;

/// What the first spawn of a placed entity draws, handed to the mesh
/// branch so it needs no load: the mesh and material the file holds.
#[derive(Clone, Debug)]
pub(crate) struct Drawn {
    pub mesh: Handle<Mesh>,
    pub material: Handle<StandardMaterial>,
    pub layout: Layout,
}

/// A mesh written to the store: the reference a record holds, what its
/// first spawn draws, and what of the material the file could not say.
#[derive(Clone, Debug)]
pub(crate) struct Written {
    pub mesh_asset: wt::MeshAssetRef,
    pub drawn: Drawn,
    pub dropped: Vec<Dropped>,
}

/// Encode `mesh` laid out as `layout` with `material`, store it in `store`
/// under its digest, and add what it draws to the assets. The material
/// drawn is the one Bevy's glTF loader makes of the file's, so the entity
/// looks the same before and after a respawn.
pub(crate) fn write(
    mesh: Mesh,
    layout: Layout,
    material: &StandardMaterial,
    store: &Path,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
) -> Result<Written, String> {
    let (file_material, dropped) = FileMaterial::from_standard(material);
    let bytes = mesh_file::encode_glb(&mesh, &layout, &file_material)?;
    let file = mesh_file::store(&bytes, store)
        .map_err(|e| format!("could not write its mesh file in {}: {e}", store.display()))?;
    Ok(Written {
        mesh_asset: wt::MeshAssetRef {
            path: file.name,
            node: None,
            sha256: Some(file.sha256),
            node_overrides: Vec::new(),
        },
        drawn: Drawn {
            mesh: meshes.add(mesh),
            material: materials.add(file_material.to_standard()),
            layout,
        },
        dropped,
    })
}

/// What below an entity is not one of the nodes that draw it: an entity
/// of the world in its own right, or a label hung on the entity.
pub(crate) type NotDrawn = Or<(
    With<super::registry::GenEntity>,
    With<crate::ui::EntityLabel>,
)>;

/// The nodes below `root` that draw it with a material: a mesh file's,
/// an imported scene's. A child that is not one of them (`registered`,
/// what [`NotDrawn`] matches) is not walked into.
pub(crate) fn drawn_nodes(
    root: Entity,
    children: &Query<&Children>,
    registered: impl Fn(Entity) -> bool,
    has_material: impl Fn(Entity) -> bool,
) -> Vec<Entity> {
    let mut found = Vec::new();
    let mut stack: Vec<Entity> = children
        .get(root)
        .map(|c| c.iter().collect())
        .unwrap_or_default();
    while let Some(e) = stack.pop() {
        if registered(e) {
            continue;
        }
        if has_material(e) {
            found.push(e);
        }
        if let Ok(c) = children.get(e) {
            stack.extend(c.iter());
        }
    }
    found
}

/// A copy of `material` glowing `emissive`, for a drawn node: its own
/// material may be shared with others (the trees a region is populated
/// with, one file loaded twice), which a glow written into it would light
/// too.
pub(crate) fn glow_copy(
    material: &Handle<StandardMaterial>,
    emissive: LinearRgba,
    materials: &mut Assets<StandardMaterial>,
) -> Option<Handle<StandardMaterial>> {
    let mut copy = materials.get(material)?.clone();
    copy.emissive = emissive;
    Some(materials.add(copy))
}

/// The answer's words for what a file could not keep, if anything.
pub(crate) fn dropped_notes(dropped: &[Dropped]) -> Vec<String> {
    dropped.iter().map(ToString::to_string).collect()
}

/// Spawn under `root` what `drawn` draws, as the file's scene has it: a
/// child named `mesh` at the root's origin that draws the mesh, or whose
/// children each draw it at their translation. Returns the `mesh` node.
pub(crate) fn spawn_drawn(commands: &mut Commands, root: Entity, drawn: &Drawn) -> Entity {
    let node = commands
        .spawn((
            Name::new(mesh_file::NODE),
            Transform::IDENTITY,
            Visibility::default(),
            ChildOf(root),
        ))
        .id();
    match &drawn.layout {
        Layout::Single => {
            commands.entity(node).insert((
                Mesh3d(drawn.mesh.clone()),
                MeshMaterial3d(drawn.material.clone()),
            ));
        }
        Layout::Instances(at) => {
            for t in at {
                commands.spawn((
                    Mesh3d(drawn.mesh.clone()),
                    MeshMaterial3d(drawn.material.clone()),
                    Transform::from_translation(*t),
                    Visibility::default(),
                    ChildOf(node),
                ));
            }
        }
    }
    node
}
