//! Apply committed world ops to the live scene — the reverse direction of
//! the projection. Used for undo, guest edits (`submit`), replay, and later
//! relay/cloud-driven changes.
//!
//! The projection turns scene state into ops; this turns ops into scene
//! state. A host must apply authority-originated ops or its next projection
//! would "heal" the document back to the pre-undo scene.
//!
//! Coverage: spawn, delete, and every `EntityPatch` field (transform, name,
//! parent, shape, material, light, behaviors, audio, mesh asset,
//! modulations), plus `SetEnvironment`, the ambience and the audio
//! emitters. An entity's own sound starts when it is spawned and stops when
//! it is deleted. `SetCamera` alone is a no-op here: the host keeps its own
//! camera, and the live canvas moves its camera itself for a committed
//! camera op — the document tracks it for other clients.

use bevy::prelude::*;
use localgpt_world_types as wt;

use super::behaviors::{BehaviorInstance, BehaviorState, EntityBehaviors};
use super::commands::BehaviorDef as GenBehaviorDef;
use super::plugin::{
    PendingGltfLoads, PendingWorldSetup, handle_clear_scene, insert_light_component,
    shape_mesh_for, spawn_world_entities, textured_material,
};
use super::registry::{GenEntity, NameRegistry, NextEntityId, ParametricShape};

/// Everything the applier needs from the ECS, in one SystemParam.
#[derive(bevy::ecs::system::SystemParam)]
pub struct OpsApplier<'w, 's> {
    commands: Commands<'w, 's>,
    meshes: ResMut<'w, Assets<Mesh>>,
    materials: ResMut<'w, Assets<StandardMaterial>>,
    registry: ResMut<'w, NameRegistry>,
    next_entity_id: ResMut<'w, NextEntityId>,
    behavior_state: ResMut<'w, BehaviorState>,
    asset_server: Res<'w, AssetServer>,
    pending_gltf: ResMut<'w, PendingGltfLoads>,
    transforms: Query<'w, 's, &'static mut Transform>,
    behaviors_query: Query<'w, 's, &'static mut EntityBehaviors>,
    parametric_shapes: Query<'w, 's, &'static mut ParametricShape>,
    visibility_query: Query<'w, 's, &'static mut Visibility>,
    clear_color: Option<ResMut<'w, ClearColor>>,
    ambient_light: Option<ResMut<'w, GlobalAmbientLight>>,
    gen_entities: Query<'w, 's, &'static GenEntity>,
    children: Query<'w, 's, &'static Children>,
    not_drawn: Query<'w, 's, (), super::generated::NotDrawn>,
    gltf_sources: Query<'w, 's, &'static super::registry::GltfSource>,
    audio_engine: ResMut<'w, super::audio::AudioEngine>,
    audio_emitters: Query<'w, 's, &'static super::audio::AudioEmitter>,
    ambience_holders: Query<'w, 's, &'static super::audio::AmbienceHolder>,
    pending_world: ResMut<'w, PendingWorldSetup>,
}

/// Whether an entity's sound is heard all around rather than from where it
/// stands.
fn is_layer(audio: &wt::AudioDef) -> bool {
    audio.kind == wt::AudioKind::Ambient && audio.radius.is_none()
}

impl OpsApplier<'_, '_> {
    /// The scene entity holding world entity `id`, if it is in the scene.
    pub fn entity_of(&self, id: u64) -> Option<Entity> {
        self.registry.get_entity_by_id(&wt::EntityId(id))
    }

    /// Replace the whole scene with a document's entities (used after
    /// replaying an op log). Clears first — merging into the startup scene
    /// would collide world ids and names with the replayed entities.
    pub fn rebuild_scene(&mut self, entities: &[wt::WorldEntity]) {
        handle_clear_scene(
            true,
            false,
            &mut self.commands,
            &mut self.registry,
            &self.gen_entities,
            &mut self.audio_engine,
            &mut self.behavior_state,
            &mut self.pending_world,
        );
        self.spawn_all(entities);
    }
    /// Spawn every entity in a document (used after replaying an op log).
    pub fn spawn_all(&mut self, entities: &[wt::WorldEntity]) {
        self.spawn(entities, None);
    }

    /// The world on disk whose `assets/` the scene's sound files are in.
    pub fn set_world_dir(&mut self, world_dir: &std::path::Path) {
        self.audio_engine
            .set_assets_dir(Some(world_dir.join(localgpt_world_agent::live::ASSETS)));
    }

    /// Spawn entities of a world on disk, resolving mesh assets and textures
    /// against `world_dir` as loading the world does — for callers that
    /// update a loaded world in place instead of reloading it.
    pub fn spawn_in_world(&mut self, entities: &[wt::WorldEntity], world_dir: &std::path::Path) {
        self.spawn(entities, Some(world_dir));
    }

    fn spawn(&mut self, entities: &[wt::WorldEntity], world_dir: Option<&std::path::Path>) {
        // Those already in the scene are skipped, sound and all.
        let fresh: Vec<&wt::WorldEntity> = entities
            .iter()
            .filter(|e| !self.registry.contains_name(e.name.as_str()))
            .collect();
        let sounding: Vec<wt::WorldEntity> = fresh
            .into_iter()
            .filter(|e| e.audio.is_some())
            .cloned()
            .collect();
        spawn_world_entities(
            entities,
            &mut self.commands,
            &mut self.meshes,
            &mut self.materials,
            &mut self.registry,
            &mut self.next_entity_id,
            &mut self.behavior_state,
            &self.asset_server,
            &mut self.pending_gltf,
            world_dir,
            None,
        );
        for entity in &sounding {
            self.sound(entity);
        }
    }

    /// Hear an entity's sound all around, for as long as it is there: what
    /// an ambient sound with no radius is.
    fn hold(&mut self, entity: Entity, name: &str, audio: &wt::AudioDef) {
        self.audio_engine
            .hold_layer(name, &audio.source, audio.volume);
        self.commands
            .entity(entity)
            .insert(super::audio::AmbienceHolder {
                layer: name.to_string(),
            });
    }

    /// Stop the sounds of an entity and of everything under it: they go
    /// with it.
    fn silence(&mut self, entity: Entity) {
        let mut under = vec![entity];
        while let Some(entity) = under.pop() {
            if let Ok(emitter) = self.audio_emitters.get(entity) {
                let name = emitter.emitter_name.clone();
                super::audio::handle_remove_audio_emitter(&name, &mut self.audio_engine);
            }
            if let Ok(holder) = self.ambience_holders.get(entity) {
                self.audio_engine.drop_layer(&holder.layer);
            }
            if let Ok(children) = self.children.get(entity) {
                under.extend(children.iter());
            }
        }
    }

    /// Start an entity's own sound, as loading a world does: an emitter
    /// named after it and attached to it, or, for an ambient sound with no
    /// radius, a layer heard all around.
    fn sound(&mut self, entity: &wt::WorldEntity) {
        let Some(audio) = &entity.audio else {
            return;
        };
        if is_layer(audio) {
            if let Some(held_by) = self.registry.get_entity_by_id(&entity.id) {
                self.hold(held_by, entity.name.as_str(), audio);
            }
            return;
        }
        let Some(sound) = super::compat::audio_source_to_emitter(&audio.source) else {
            return;
        };
        let name = entity.name.as_str().to_string();
        let cmd = super::commands::AudioEmitterCmd {
            name: name.clone(),
            entity: Some(name),
            position: Some(entity.transform.position),
            sound,
            radius: audio.radius.unwrap_or(20.0),
            volume: audio.volume,
        };
        super::audio::handle_spawn_audio_emitter(
            cmd,
            &mut self.audio_engine,
            &mut self.commands,
            &mut self.registry,
            &mut self.next_entity_id,
            None,
        );
    }

    /// Apply committed ops to the scene.
    pub fn apply_ops(&mut self, ops: &[wt::EditOp]) {
        for op in ops {
            self.apply_op(op);
        }
    }

    fn apply_op(&mut self, op: &wt::EditOp) {
        match op {
            wt::EditOp::SpawnEntity { entity } => {
                // Already in the scene (e.g. the projection re-announcing a
                // resumed entity): spawn_world_entities skips duplicates.
                self.spawn_all(std::slice::from_ref(entity));
            }
            wt::EditOp::DeleteEntity { id } => {
                let Some(bevy_entity) = self.registry.get_entity_by_id(id) else {
                    return;
                };
                self.silence(bevy_entity);
                self.registry.remove_by_entity(bevy_entity);
                self.commands.entity(bevy_entity).despawn();
            }
            wt::EditOp::ModifyEntity { id, patch } => self.modify(*id, patch),
            wt::EditOp::SetEnvironment { env } => {
                if let (Some(bg), Some(clear)) =
                    (env.background_color, self.clear_color.as_deref_mut())
                {
                    clear.0 = Color::srgba(bg[0], bg[1], bg[2], bg[3]);
                }
                if let Some(ambient) = self.ambient_light.as_deref_mut() {
                    if let Some(intensity) = env.ambient_intensity {
                        ambient.brightness = intensity;
                    }
                    if let Some(color) = env.ambient_color {
                        ambient.color = Color::srgba(color[0], color[1], color[2], color[3]);
                    }
                }
            }
            // Scene-wide settings the live scene re-reads on reload;
            // environment is applied where it already had a hook above.
            wt::EditOp::ModifyWorld { patch } => {
                if let Some(Some(env)) = &patch.environment {
                    if let (Some(bg), Some(clear)) =
                        (env.background_color, self.clear_color.as_deref_mut())
                    {
                        clear.0 = Color::srgba(bg[0], bg[1], bg[2], bg[3]);
                    }
                    if let Some(ambient) = self.ambient_light.as_deref_mut() {
                        if let Some(intensity) = env.ambient_intensity {
                            ambient.brightness = intensity;
                        }
                        if let Some(color) = env.ambient_color {
                            ambient.color = Color::srgba(color[0], color[1], color[2], color[3]);
                        }
                    }
                }
            }
            // The host keeps its own camera: the op is the document's
            // default view, and the live canvas moves its camera for a
            // committed one itself (`live::note_camera`).
            wt::EditOp::SetCamera { .. } => {}
            // Audio reaches the engine the way the in-app undo stack sends
            // it: the ambience whole, an emitter by name.
            wt::EditOp::SetAmbience { .. }
            | wt::EditOp::SpawnAudioEmitter { .. }
            | wt::EditOp::RemoveAudioEmitter { .. } => {
                super::plugin::apply_edit_op(
                    op,
                    &mut self.commands,
                    &mut self.meshes,
                    &mut self.materials,
                    &mut self.registry,
                    &mut self.next_entity_id,
                    &mut self.behavior_state,
                    &self.asset_server,
                    &mut self.pending_gltf,
                    &mut self.audio_engine,
                    None,
                );
            }
            wt::EditOp::Batch { ops } => self.apply_ops(ops),
        }
    }

    fn modify(&mut self, id: wt::EntityId, patch: &wt::EntityPatch) {
        let Some(bevy_entity) = self.registry.get_entity_by_id(&id) else {
            return;
        };
        // The name it had, for what the engine keys by it (an emitter).
        let old_name = self.registry.get_name(bevy_entity).map(str::to_string);

        if let Some(name) = &patch.name {
            self.registry.remove_by_entity(bevy_entity);
            self.registry
                .insert_with_id(name.0.clone(), bevy_entity, id);
            self.commands
                .entity(bevy_entity)
                .insert(Name::new(name.0.clone()));
        }

        if let Some(t) = &patch.transform {
            let rotation = Quat::from_euler(
                EulerRot::XYZ,
                t.rotation_degrees[0].to_radians(),
                t.rotation_degrees[1].to_radians(),
                t.rotation_degrees[2].to_radians(),
            );
            if let Ok(mut transform) = self.transforms.get_mut(bevy_entity) {
                transform.translation = Vec3::from_array(t.position);
                transform.rotation = rotation;
                transform.scale = Vec3::from_array(t.scale);
            }
            if let Ok(mut vis) = self.visibility_query.get_mut(bevy_entity) {
                *vis = if t.visible {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                };
            }
            // Keep behavior bases in step so additive behaviors (bob, pulse)
            // don't stomp the edit on the next frame.
            if let Ok(mut ebs) = self.behaviors_query.get_mut(bevy_entity) {
                for b in &mut ebs.behaviors {
                    b.base_position = Vec3::from_array(t.position);
                    b.base_rotation = rotation;
                    b.base_scale = Vec3::from_array(t.scale);
                }
            }
        }

        if let Some(parent) = &patch.parent {
            match parent {
                Some(pid) => {
                    if let Some(parent_entity) = self.registry.get_entity_by_id(pid) {
                        self.commands
                            .entity(bevy_entity)
                            .insert(ChildOf(parent_entity));
                    }
                }
                None => {
                    self.commands.entity(bevy_entity).remove::<ChildOf>();
                }
            }
        }

        if let Some(Some(shape)) = &patch.shape {
            let mesh_handle = self
                .meshes
                .add(shape_mesh_for(shape, &wt::MaterialDef::default()));
            self.commands
                .entity(bevy_entity)
                .insert(Mesh3d(mesh_handle));
            if let Ok(mut ps) = self.parametric_shapes.get_mut(bevy_entity) {
                ps.shape = shape.clone();
            } else {
                self.commands.entity(bevy_entity).insert(ParametricShape {
                    shape: shape.clone(),
                });
            }
        }

        if let Some(Some(def)) = &patch.material {
            let (material, textures) = textured_material(def, None, &self.asset_server);
            let handle = self.materials.add(material);
            let mut entity_cmd = self.commands.entity(bevy_entity);
            entity_cmd.insert(MeshMaterial3d(handle));
            if !textures.maps.is_empty() {
                entity_cmd.insert(textures);
            }
        }

        if let Some(light) = &patch.light {
            match light {
                Some(def) => {
                    let mut entity_cmd = self.commands.entity(bevy_entity);
                    insert_light_component(&mut entity_cmd, def);
                }
                None => {
                    self.commands
                        .entity(bevy_entity)
                        .remove::<DirectionalLight>()
                        .remove::<PointLight>()
                        .remove::<SpotLight>();
                }
            }
        }

        if let Some(defs) = &patch.behaviors {
            // The authored transform: what the behaviors it had start from,
            // since its transform now is mid-animation (a transform in this
            // patch already set both), else where it stands.
            let mut base = self
                .transforms
                .get(bevy_entity)
                .copied()
                .unwrap_or_default();
            if let Ok(had) = self.behaviors_query.get(bevy_entity)
                && let Some(first) = had.behaviors.first()
            {
                base = Transform {
                    translation: first.base_position,
                    rotation: first.base_rotation,
                    scale: first.base_scale,
                };
            }
            let mut instances = Vec::with_capacity(defs.len());
            for def in defs {
                instances.push(BehaviorInstance {
                    id: self.behavior_state.next_id(),
                    def: GenBehaviorDef::from(def),
                    base_position: base.translation,
                    base_rotation: base.rotation,
                    base_scale: base.scale,
                });
            }
            if let Ok(mut ebs) = self.behaviors_query.get_mut(bevy_entity) {
                ebs.behaviors = instances;
            } else if !instances.is_empty() {
                self.commands.entity(bevy_entity).insert(EntityBehaviors {
                    behaviors: instances,
                });
            }
        }

        // An entity's own sound: an emitter named after it, attached to it.
        // The engine's names are the document's entity names, so a rename
        // above renamed this one too.
        if let Some(audio) = &patch.audio {
            let name = self
                .registry
                .get_name(bevy_entity)
                .unwrap_or_default()
                .to_string();
            if !name.is_empty() {
                // The emitter it had is under the name it had: a rename in
                // the same patch renamed the entity, not the engine's key.
                for had in [old_name.as_deref(), Some(name.as_str())]
                    .into_iter()
                    .flatten()
                {
                    if self.audio_engine.emitter_names.contains(had) {
                        super::audio::handle_remove_audio_emitter(had, &mut self.audio_engine);
                    }
                    self.audio_engine.drop_layer(had);
                }
                // It may have been the other kind.
                self.commands
                    .entity(bevy_entity)
                    .remove::<(super::audio::AudioEmitter, super::audio::AmbienceHolder)>();
                match audio {
                    Some(def) if is_layer(def) => self.hold(bevy_entity, &name, def),
                    Some(def) => {
                        let cmd = super::commands::AudioEmitterCmd {
                            name: name.clone(),
                            entity: Some(name),
                            position: None,
                            sound: super::plugin::convert_audio_def_to_emitter_sound(def),
                            radius: def.radius.unwrap_or(10.0),
                            volume: def.volume,
                        };
                        super::audio::handle_spawn_audio_emitter(
                            cmd,
                            &mut self.audio_engine,
                            &mut self.commands,
                            &mut self.registry,
                            &mut self.next_entity_id,
                            None,
                        );
                    }
                    None => {}
                }
            }
        }

        // A mesh file: what the entity drew goes, and the glTF scene fills
        // it in place once the asset server has it — the same path a world
        // load takes, so the entity keeps its transform, id and components.
        if let Some(mesh) = &patch.mesh_asset {
            let name = self
                .registry
                .get_name(bevy_entity)
                .unwrap_or("entity")
                .to_string();
            super::plugin::swap_mesh_asset(
                bevy_entity,
                &name,
                mesh.as_ref(),
                self.gltf_sources.get(bevy_entity).ok(),
                &mut self.commands,
                &self.children,
                &self.not_drawn,
                &mut self.pending_gltf,
                &self.asset_server,
            );
        }

        // Modulations: the component is rebuilt from the new list the way a
        // load builds it, or removed when nothing valid is left. The restore
        // half of the modulation frame has already run by `Update`, so the
        // entity stands at its authored values when the component changes.
        if let Some(defs) = &patch.modulations {
            let mut probe = wt::WorldEntity::new(id.0, "");
            probe.modulations = defs.clone();
            match localgpt_world_bevy::modulation::modulated(&probe) {
                Some(component) => {
                    self.commands.entity(bevy_entity).insert(component);
                }
                None => {
                    self.commands
                        .entity(bevy_entity)
                        .remove::<localgpt_world_bevy::modulation::Modulated>();
                }
            }
        }
    }
}
