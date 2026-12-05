//! Selection highlight — an emissive glow on every selected entity.
//!
//! The glow is written into the entity's material, so the material's own
//! emissive is kept aside to come back on deselect. The material can be
//! replaced under the glow — a commit that recolors the entity hands it a
//! new material — so the kept value names the material it came from: a
//! stale one is never written back over a newer material, and the newer
//! material gets its own glow, keeping its own emissive aside.
//!
//! An entity drawn by the nodes of a file below it (a mesh file, an
//! imported scene) has no material of its own: each of those nodes glows
//! instead, through a copy of its material swapped in, since the node's
//! own material can be shared with other entities that are not selected.

use bevy::prelude::*;

use super::InspectorSelection;
use crate::gen3d::generated::{NotDrawn, drawn_nodes, glow_copy};

/// A drawn node's glow: the material it had, and the copy glowing in its
/// place while `owner` is selected.
#[derive(Component)]
pub struct GlowSwap {
    /// The selected entity the node draws.
    pub owner: Entity,
    pub original: Handle<StandardMaterial>,
    /// The original's own emissive.
    pub emissive: LinearRgba,
    pub glow: AssetId<StandardMaterial>,
}

/// The material's own emissive, kept while the highlight is on it.
#[derive(Component)]
pub struct OriginalEmissive {
    pub color: LinearRgba,
    /// The material the color was read from; the glow is only taken off
    /// that one.
    pub material: AssetId<StandardMaterial>,
}

/// Selection highlight color (blue glow).
const HIGHLIGHT_EMISSIVE: LinearRgba = LinearRgba {
    red: 0.2,
    green: 0.4,
    blue: 1.0,
    alpha: 1.0,
};

/// System that manages emissive highlight on the selected entities.
#[allow(clippy::too_many_arguments)]
pub fn highlight_selected(
    mut commands: Commands,
    selection: Res<InspectorSelection>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    material_handles: Query<&MeshMaterial3d<StandardMaterial>>,
    mut original_emissives: Query<(Entity, &mut OriginalEmissive)>,
    swaps: Query<(Entity, &GlowSwap)>,
    children: Query<&Children>,
    registered: Query<(), NotDrawn>,
) {
    // Take the glow off whatever left the selection.
    for (entity, original) in original_emissives.iter() {
        if !selection.contains(entity) {
            restore_emissive(
                &mut commands,
                entity,
                original,
                &mut materials,
                &material_handles,
            );
        }
    }
    for (node, swap) in swaps.iter() {
        if !selection.contains(swap.owner) {
            unglow_node(&mut commands, node, swap, &mut materials, &material_handles);
        }
    }

    // Put it on whatever is selected and doesn't glow yet — including an
    // entity whose material was replaced while it was selected.
    for selected in selection.all() {
        let Ok(mat_handle) = material_handles.get(selected) else {
            let nodes = drawn_nodes(
                selected,
                &children,
                |e| registered.contains(e),
                |e| material_handles.contains(e),
            );
            for node in nodes {
                let Ok(handle) = material_handles.get(node) else {
                    continue;
                };
                let emissive = match swaps.get(node) {
                    Ok((_, swap)) if swap.glow == handle.0.id() => continue,
                    // A new material under the glow (a recolour copies
                    // the glowing one): give it back its own emissive,
                    // and glow a copy of it.
                    Ok((_, swap)) => {
                        if let Some(mut m) = materials.get_mut(&handle.0) {
                            m.emissive = swap.emissive;
                        }
                        swap.emissive
                    }
                    Err(_) => match materials.get(&handle.0) {
                        Some(m) => m.emissive,
                        None => continue,
                    },
                };
                if let Some(glow) = glow_copy(&handle.0, HIGHLIGHT_EMISSIVE, &mut materials) {
                    commands.entity(node).insert((
                        GlowSwap {
                            owner: selected,
                            original: handle.0.clone(),
                            emissive,
                            glow: glow.id(),
                        },
                        MeshMaterial3d(glow),
                    ));
                }
            }
            continue;
        };
        let Some(mut material) = materials.get_mut(&mat_handle.0) else {
            continue;
        };
        match original_emissives.get_mut(selected) {
            Ok((_, mut original)) => {
                if original.material != mat_handle.0.id() {
                    // A new material under the glow: keep its emissive
                    // aside and glow it, as if just selected.
                    original.color = material.emissive;
                    original.material = mat_handle.0.id();
                    material.emissive = HIGHLIGHT_EMISSIVE;
                }
            }
            Err(_) => {
                commands.entity(selected).insert(OriginalEmissive {
                    color: material.emissive,
                    material: mat_handle.0.id(),
                });
                material.emissive = HIGHLIGHT_EMISSIVE;
            }
        }
    }
}

fn restore_emissive(
    commands: &mut Commands,
    entity: Entity,
    original: &OriginalEmissive,
    materials: &mut Assets<StandardMaterial>,
    material_handles: &Query<&MeshMaterial3d<StandardMaterial>>,
) {
    if let Ok(mat_handle) = material_handles.get(entity)
        && mat_handle.0.id() == original.material
        && let Some(mut material) = materials.get_mut(&mat_handle.0)
    {
        material.emissive = original.color;
    }
    commands.entity(entity).remove::<OriginalEmissive>();
}

/// Take a drawn node's glow off: its own material back while the glowing
/// copy is still on it, else (a recolour replaced the copy) its own
/// emissive on what replaced it.
fn unglow_node(
    commands: &mut Commands,
    node: Entity,
    swap: &GlowSwap,
    materials: &mut Assets<StandardMaterial>,
    material_handles: &Query<&MeshMaterial3d<StandardMaterial>>,
) {
    match material_handles.get(node) {
        Ok(h) if h.0.id() == swap.glow => {
            commands
                .entity(node)
                .try_insert(MeshMaterial3d(swap.original.clone()));
        }
        Ok(h) => {
            if let Some(mut m) = materials.get_mut(&h.0) {
                m.emissive = swap.emissive;
            }
        }
        Err(_) => {}
    }
    commands.entity(node).try_remove::<GlowSwap>();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gen3d::registry::{GenEntity, GenEntityType};
    use localgpt_world_types as wt;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<StandardMaterial>()
            .init_resource::<InspectorSelection>()
            .add_systems(Update, highlight_selected);
        app
    }

    fn emissive(app: &App, node: Entity) -> LinearRgba {
        let h = &app
            .world()
            .get::<MeshMaterial3d<StandardMaterial>>(node)
            .unwrap()
            .0;
        app.world()
            .resource::<Assets<StandardMaterial>>()
            .get(h)
            .unwrap()
            .emissive
    }

    /// An entity drawn by the nodes of a file below it glows on those
    /// nodes, and a material they share with another entity does not glow
    /// there; deselected, each node has its own material back.
    #[test]
    fn a_selected_mesh_file_glows_on_its_nodes_alone() {
        let mut app = app();
        let shared = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial::default());
        let registered = |id: u64| GenEntity {
            entity_type: GenEntityType::Mesh,
            world_id: wt::EntityId(id),
        };
        let root = app
            .world_mut()
            .spawn((registered(1), Transform::default()))
            .id();
        let node = app
            .world_mut()
            .spawn((MeshMaterial3d(shared.clone()), ChildOf(root)))
            .id();
        let other_root = app
            .world_mut()
            .spawn((registered(2), Transform::default()))
            .id();
        let other = app
            .world_mut()
            .spawn((MeshMaterial3d(shared.clone()), ChildOf(other_root)))
            .id();
        app.world_mut()
            .resource_mut::<InspectorSelection>()
            .set(Some(root));
        app.update();
        app.update();
        assert_eq!(
            emissive(&app, node),
            HIGHLIGHT_EMISSIVE,
            "the node does not glow"
        );
        assert_eq!(
            emissive(&app, other),
            LinearRgba::BLACK,
            "the shared material glows"
        );
        app.world_mut().resource_mut::<InspectorSelection>().clear();
        app.update();
        let h = &app
            .world()
            .get::<MeshMaterial3d<StandardMaterial>>(node)
            .unwrap()
            .0;
        assert_eq!(h.id(), shared.id(), "the node's own material is not back");
        assert_eq!(emissive(&app, node), LinearRgba::BLACK);
    }

    /// A label hung on a selected entity drawn by a file is not one of its
    /// drawn nodes: its background does not glow.
    #[test]
    fn a_label_on_a_selected_mesh_file_does_not_glow() {
        let mut app = app();
        let material = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Assets<StandardMaterial>>()
                .add(StandardMaterial::default())
        };
        let root = app
            .world_mut()
            .spawn((
                GenEntity {
                    entity_type: GenEntityType::Mesh,
                    world_id: wt::EntityId(1),
                },
                Transform::default(),
            ))
            .id();
        let scene = material(&mut app);
        let node = app
            .world_mut()
            .spawn((MeshMaterial3d(scene), ChildOf(root)))
            .id();
        let label = app
            .world_mut()
            .spawn((
                crate::ui::EntityLabel {
                    text: "ground".into(),
                    offset_y: 1.0,
                    visible_distance: 10.0,
                    current_alpha: 1.0,
                    parent_entity: root,
                },
                ChildOf(root),
            ))
            .id();
        let back = material(&mut app);
        let background = app
            .world_mut()
            .spawn((MeshMaterial3d(back), ChildOf(label)))
            .id();
        app.world_mut()
            .resource_mut::<InspectorSelection>()
            .set(Some(root));
        app.update();
        app.update();
        assert_eq!(emissive(&app, node), HIGHLIGHT_EMISSIVE);
        assert_eq!(
            emissive(&app, background),
            LinearRgba::BLACK,
            "the label's background glows"
        );
        assert!(app.world().get::<GlowSwap>(background).is_none());
    }
}
