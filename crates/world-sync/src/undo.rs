//! Computing the inverse of a committed batch, for per-author undo.
//!
//! The document computes inverses against its state *before* the batch
//! applied, so call this before [`WorldDoc::apply_all`]. Within the batch,
//! each op's inverse is computed against the state that op was about to
//! change (the batch walked forward over a trial copy), as the format
//! crate's own inverse (`EditOp::compute_inverse`) does: an op's inverse
//! must not see what an earlier op in the same batch had not yet done, or
//! undid. A setting the world did not have (a camera, an environment, an
//! entity's sound) comes back absent, not as a default. Inverses are
//! themselves batches: undoing is just applying more ops, which means undo
//! travels over the wire and into the op log like any other change.

use localgpt_world_types as wt;
use openworldformat::world_patch::WorldPatch;
use wt::{EditOp, EntityPatch};

use crate::doc::WorldDoc;

/// The ops that undo `ops`, in application order (inner batches keep their
/// atomicity; the top-level sequence is reversed).
///
/// Each op's inverse reads the state just before that op, not the state
/// before the whole batch. Undoing `[spawn rig, move camera under rig]`
/// gives `[move camera back, delete rig]`; the redo of that undo must
/// re-spawn the rig alone, since by the time the delete applies the camera
/// has already left it. Read against the state before the undo, the
/// delete would re-spawn the rig's whole subtree, camera included, and the
/// redo would fail on a camera that already exists.
pub fn compute_inverse(doc: &WorldDoc, ops: &[EditOp]) -> Vec<EditOp> {
    let mut inverses = Vec::with_capacity(ops.len());
    match ops {
        [] => {}
        [op] => inverses.push(inverse_of(doc, op)),
        _ => {
            let mut trial = doc.clone();
            for op in ops {
                inverses.push(inverse_of(&trial, op));
                // An op that fails here fails the batch it is in, and the
                // inverse is never used; the rest is read where it stood.
                let _ = trial.apply(op);
            }
        }
    }
    inverses.into_iter().rev().flatten().collect()
}

fn inverse_of(doc: &WorldDoc, op: &EditOp) -> Vec<EditOp> {
    match op {
        EditOp::SpawnEntity { entity } => vec![EditOp::delete(entity.id)],
        EditOp::DeleteEntity { id } => {
            // The delete took the whole subtree; restoring means spawning it
            // back parents-first (the doc still holds it pre-apply).
            doc.subtree_entities_parent_first(id.0)
                .into_iter()
                .map(|e| EditOp::spawn(e.clone()))
                .collect()
        }
        EditOp::ModifyEntity { id, patch } => doc
            .get(id.0)
            .map(|old| vec![EditOp::modify(*id, invert_patch(old, patch))])
            .unwrap_or_default(),
        EditOp::ModifyWorld { patch } => vec![EditOp::ModifyWorld {
            patch: Box::new(inverse_world_patch(patch, doc)),
        }],
        // A setting the world did not have comes back absent: a setter
        // cannot clear, so its inverse is then a world patch that does.
        EditOp::SetEnvironment { .. } => vec![match &doc.environment {
            Some(env) => EditOp::SetEnvironment { env: env.clone() },
            None => modify_world(WorldPatch {
                environment: Some(None),
                ..Default::default()
            }),
        }],
        EditOp::SetCamera { .. } => vec![match &doc.camera {
            Some(camera) => EditOp::SetCamera {
                camera: camera.clone(),
            },
            None => modify_world(WorldPatch {
                camera: Some(None),
                ..Default::default()
            }),
        }],
        EditOp::SetAmbience { .. } => vec![EditOp::SetAmbience {
            ambience: doc.ambience.clone(),
        }],
        // An emitter replaces the entity's sound: the undo gives the old one
        // back, or takes the new one away where there was none.
        EditOp::SpawnAudioEmitter { name, audio } => doc
            .get_by_name(name)
            .map(|e| match &e.audio {
                Some(old) => vec![EditOp::SpawnAudioEmitter {
                    name: name.clone(),
                    audio: old.clone(),
                }],
                None => vec![EditOp::RemoveAudioEmitter {
                    name: name.clone(),
                    audio: audio.clone(),
                }],
            })
            .unwrap_or_default(),
        EditOp::RemoveAudioEmitter { name, .. } => doc
            .get_by_name(name)
            .and_then(|e| e.audio.clone())
            .map(|audio| {
                vec![EditOp::SpawnAudioEmitter {
                    name: name.clone(),
                    audio,
                }]
            })
            .unwrap_or_default(),
        EditOp::Batch { ops } => vec![EditOp::Batch {
            ops: compute_inverse(doc, ops),
        }],
    }
}

fn modify_world(patch: WorldPatch) -> EditOp {
    EditOp::ModifyWorld {
        patch: Box::new(patch),
    }
}

/// The patch that undoes `patch`, field by field, from the pre-apply state.
fn invert_patch(old: &wt::WorldEntity, patch: &EntityPatch) -> EntityPatch {
    let mut inverse = EntityPatch::default();
    if patch.name.is_some() {
        inverse.name = Some(old.name.clone());
    }
    if patch.transform.is_some() {
        inverse.transform = Some(old.transform.clone());
    }
    if patch.parent.is_some() {
        inverse.parent = Some(old.parent);
    }
    if patch.shape.is_some() {
        inverse.shape = Some(old.shape.clone());
    }
    if patch.material.is_some() {
        inverse.material = Some(old.material.clone());
    }
    if patch.light.is_some() {
        inverse.light = Some(old.light.clone());
    }
    if patch.behaviors.is_some() {
        inverse.behaviors = Some(old.behaviors.clone());
    }
    if patch.audio.is_some() {
        inverse.audio = Some(old.audio.clone());
    }
    if patch.mesh_asset.is_some() {
        inverse.mesh_asset = Some(old.mesh_asset.clone());
    }
    if patch.modulations.is_some() {
        inverse.modulations = Some(old.modulations.clone());
    }
    if patch.instance_of.is_some() {
        inverse.instance_of = Some(old.instance_of.clone());
    }
    if patch.triggers.is_some() {
        inverse.triggers = Some(old.triggers.clone());
    }
    // Every `ext-*` block the patch set or cleared goes back to what the
    // entity carried, whole; a block it did not have is cleared.
    for key in patch.extra.keys() {
        inverse
            .extra
            .insert(key.clone(), old.extra.get(key).cloned());
    }
    inverse
}

/// The scene-wide counterpart of `invert_patch`: each field the patch
/// touched comes back as the document's current value for it (absent
/// stays absent — a setting that didn't exist returns to not existing).
/// Mirrors the crate's `inverse_world_patch`; it lands here when the
/// workspace's own undo keeps its own match.
fn inverse_world_patch(
    patch: &openworldformat::world_patch::WorldPatch,
    doc: &WorldDoc,
) -> openworldformat::world_patch::WorldPatch {
    use openworldformat::world_patch::WorldPatch;
    WorldPatch {
        meta: patch.meta.as_ref().map(|_| doc.meta()),
        environment: patch.environment.as_ref().map(|_| doc.environment.clone()),
        camera: patch.camera.as_ref().map(|_| doc.camera.clone()),
        avatar: patch.avatar.as_ref().map(|_| doc.avatar.clone()),
        tours: patch.tours.as_ref().map(|_| doc.tours.clone()),
        soundtrack: patch.soundtrack.as_ref().map(|_| doc.soundtrack.clone()),
        ambience: patch.ambience.as_ref().map(|_| doc.ambience.clone()),
        creations: patch.creations.as_ref().map(|_| doc.creations.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wt::EntityId;

    fn entity(id: u64, name: &str, parent: Option<u64>) -> wt::WorldEntity {
        let mut e = wt::WorldEntity::new(id, name);
        e.parent = parent.map(EntityId);
        e
    }

    fn doc_with(entities: Vec<wt::WorldEntity>) -> WorldDoc {
        WorldDoc::from_entities("w", &entities, None).unwrap()
    }

    #[test]
    fn spawn_inverts_to_delete() {
        let doc = WorldDoc::new("w");
        let ops = vec![EditOp::spawn(entity(1, "a", None))];
        let inverse = compute_inverse(&doc, &ops);
        assert!(matches!(inverse[0], EditOp::DeleteEntity { .. }));
    }

    #[test]
    fn delete_inverts_to_respawning_the_subtree_parents_first() {
        let doc = doc_with(vec![
            entity(1, "house", None),
            entity(2, "roof", Some(1)),
            entity(3, "chimney", Some(2)),
            entity(4, "tree", None),
        ]);
        let ops = vec![EditOp::delete(EntityId(1))];
        let inverse = compute_inverse(&doc, &ops);
        let names: Vec<&str> = inverse
            .iter()
            .map(|op| match op {
                EditOp::SpawnEntity { entity } => entity.name.as_str(),
                other => panic!("expected spawns, got {other:?}"),
            })
            .collect();
        assert_eq!(names, ["house", "roof", "chimney"]);

        // Apply the delete, then its inverse: the world comes back.
        let mut next = doc.clone();
        next.apply_all(&ops).unwrap();
        next.apply_all(&inverse).unwrap();
        assert_eq!(next.len(), 4);
        assert_eq!(next.get(3).unwrap().parent, Some(EntityId(2)));
    }

    #[test]
    fn modify_inverts_field_by_field() {
        let old = entity(1, "cube", None);
        let doc = doc_with(vec![old.clone()]);
        let patch = EntityPatch {
            name: Some(wt::EntityName::new("big-cube")),
            transform: Some(wt::WorldTransform {
                position: [9.0, 0.0, 0.0],
                ..Default::default()
            }),
            ..Default::default()
        };
        let ops = vec![EditOp::modify(EntityId(1), patch)];
        let inverse = compute_inverse(&doc, &ops);
        let mut next = doc.clone();
        next.apply_all(&ops).unwrap();
        next.apply_all(&inverse).unwrap();
        let restored = next.get(1).unwrap();
        assert_eq!(restored.name.as_str(), "cube");
        assert_eq!(restored.transform.position, [0.0, 0.0, 0.0]);
    }

    /// The document as JSON, to compare two whole states. Ids are never
    /// reused, so the floor for the next one is not part of the state an
    /// undo gives back.
    fn state(doc: &WorldDoc) -> serde_json::Value {
        let mut json = serde_json::to_value(doc.to_manifest()).unwrap();
        json.as_object_mut().unwrap().remove("next_entity_id");
        json
    }

    /// Commit `ops`, undo them, and redo the undo, each inverse computed
    /// the way an authority does; every step must apply, the undo must
    /// give back the state before, and the redo the state after.
    fn round_trip(doc: &WorldDoc, ops: &[EditOp]) {
        let before = state(doc);
        let undo = compute_inverse(doc, ops);
        let mut after = doc.clone();
        after.apply_all(ops).unwrap();
        let done = state(&after);

        let redo = compute_inverse(&after, &undo);
        let mut undone = after.clone();
        undone.apply_all(&undo).unwrap();
        assert_eq!(state(&undone), before, "the undo did not restore the state");

        let mut redone = undone.clone();
        redone.apply_all(&redo).unwrap();
        assert_eq!(state(&redone), done, "the redo did not restore the state");
    }

    fn patch(json: serde_json::Value) -> EntityPatch {
        serde_json::from_value(json).unwrap()
    }

    fn with_json(id: u64, json: serde_json::Value) -> wt::WorldEntity {
        let mut e: wt::WorldEntity = serde_json::from_value(json).unwrap();
        e.id = EntityId(id);
        e
    }

    #[test]
    fn modify_inverts_extension_blocks_instances_and_triggers() {
        let camera = with_json(
            1,
            serde_json::json!({"name": "HAND",
                "ext-cinematography": {"camera": {"focal_length_mm": 50.0},
                    "aim": [0.0, 1.0, 0.0]},
                "ext-other": {"kept": true}}),
        );
        let lamp = with_json(
            2,
            serde_json::json!({"name": "lamp", "instance_of": {"creation": 1},
                "triggers": [{"on": {"event": "click"},
                    "action": {"action": "host", "name": "light"}}]}),
        );
        let doc = doc_with(vec![camera, lamp]);
        let cases = [
            // A block the entity did not have.
            (1, serde_json::json!({"ext-physics": {"body": "static"}})),
            // A block it had, changed: a track added.
            (
                1,
                serde_json::json!({"ext-cinematography": {
                    "camera": {"focal_length_mm": 35.0}, "aim": [0.0, 1.0, 0.0],
                    "track": {"clip": {"start_s": 0.0, "end_s": 4.0}, "channels": {
                        "rotation": [{"time_s": 0.0, "value": [0.0, 0.0, 0.0]},
                                     {"time_s": 4.0, "value": [-10.0, 0.0, 0.0]}]}}}}),
            ),
            // A key inside a block taken out: the aim.
            (
                1,
                serde_json::json!({"ext-cinematography": {"camera": {"focal_length_mm": 50.0}}}),
            ),
            // A block cleared.
            (1, serde_json::json!({"ext-other": null})),
            (2, serde_json::json!({"instance_of": {"creation": 2}})),
            (2, serde_json::json!({"instance_of": null})),
            (
                2,
                serde_json::json!({"triggers": [{"on": {"event": "click"},
                    "action": {"action": "host", "name": "dim"}}]}),
            ),
            (2, serde_json::json!({"triggers": []})),
        ];
        for (id, json) in cases {
            let ops = vec![EditOp::modify(EntityId(id), patch(json.clone()))];
            let mut after = doc.clone();
            after.apply_all(&ops).unwrap();
            assert_ne!(state(&after), state(&doc), "{json} changed nothing");
            round_trip(&doc, &ops);
        }
    }

    #[test]
    fn undo_and_redo_a_new_parent_with_an_existing_entity_moved_under_it() {
        let doc = doc_with(vec![entity(1, "HAND", None), entity(2, "tree", None)]);
        let ops = vec![
            EditOp::spawn(entity(3, "HAND-rig", None)),
            EditOp::modify(
                EntityId(1),
                EntityPatch {
                    parent: Some(Some(EntityId(3))),
                    transform: Some(wt::WorldTransform::default()),
                    ..Default::default()
                },
            ),
        ];
        round_trip(&doc, &ops);
    }

    #[test]
    fn undo_and_redo_a_new_parent_with_a_new_child() {
        let doc = doc_with(vec![entity(1, "tree", None)]);
        let ops = vec![
            EditOp::spawn(entity(2, "rig", None)),
            EditOp::spawn(entity(3, "camera", Some(2))),
        ];
        round_trip(&doc, &ops);
    }

    #[test]
    fn undo_and_redo_a_move_under_an_existing_parent() {
        let doc = doc_with(vec![entity(1, "rig", None), entity(2, "camera", None)]);
        let ops = vec![EditOp::modify(
            EntityId(2),
            EntityPatch {
                parent: Some(Some(EntityId(1))),
                ..Default::default()
            },
        )];
        round_trip(&doc, &ops);
    }

    #[test]
    fn undo_and_redo_a_delete_of_a_parent_whose_child_left_first() {
        let doc = doc_with(vec![entity(1, "rig", None), entity(2, "camera", Some(1))]);
        let ops = vec![
            EditOp::modify(
                EntityId(2),
                EntityPatch {
                    parent: Some(None),
                    ..Default::default()
                },
            ),
            EditOp::delete(EntityId(1)),
        ];
        round_trip(&doc, &ops);
    }

    fn camera() -> wt::CameraDef {
        wt::CameraDef {
            position: [1.0, 2.0, 3.0],
            ..Default::default()
        }
    }

    fn clear_camera() -> EditOp {
        EditOp::ModifyWorld {
            patch: Box::new(openworldformat::world_patch::WorldPatch {
                camera: Some(None),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn a_camera_the_world_did_not_have_comes_back_absent() {
        round_trip(
            &WorldDoc::new("w"),
            &[EditOp::SetCamera { camera: camera() }],
        );
    }

    #[test]
    fn an_environment_the_world_did_not_have_comes_back_absent() {
        round_trip(
            &WorldDoc::new("w"),
            &[EditOp::SetEnvironment {
                env: wt::EnvironmentDef::default(),
            }],
        );
    }

    #[test]
    fn a_camera_set_then_cleared_in_one_batch_undoes_to_none() {
        round_trip(
            &WorldDoc::new("w"),
            &[EditOp::SetCamera { camera: camera() }, clear_camera()],
        );
    }

    #[test]
    fn a_camera_or_environment_the_world_had_comes_back_as_it_was() {
        let mut doc = WorldDoc::new("w");
        doc.apply(&EditOp::SetCamera { camera: camera() }).unwrap();
        doc.apply(&EditOp::SetEnvironment {
            env: wt::EnvironmentDef {
                fog_density: Some(0.2),
                ..Default::default()
            },
        })
        .unwrap();
        round_trip(
            &doc,
            &[
                EditOp::SetCamera {
                    camera: wt::CameraDef::default(),
                },
                EditOp::SetEnvironment {
                    env: wt::EnvironmentDef::default(),
                },
            ],
        );
        round_trip(
            &doc,
            &[clear_camera(), EditOp::SetCamera { camera: camera() }],
        );
    }

    fn sound(source: wt::AudioSource) -> wt::AudioDef {
        serde_json::from_value(serde_json::json!({"source": source})).unwrap()
    }

    fn rain() -> wt::AudioDef {
        sound(wt::AudioSource::Rain { intensity: 0.7 })
    }

    #[test]
    fn an_emitter_on_an_entity_without_sound_undoes_to_silence() {
        let doc = doc_with(vec![entity(1, "drain", None)]);
        round_trip(
            &doc,
            &[EditOp::SpawnAudioEmitter {
                name: "drain".into(),
                audio: rain(),
            }],
        );
    }

    #[test]
    fn an_emitter_over_an_entitys_sound_undoes_to_the_old_sound() {
        let mut lamp = entity(1, "lamp", None);
        lamp.audio = Some(sound(wt::AudioSource::Wind {
            speed: 0.3,
            gustiness: 0.4,
        }));
        let doc = doc_with(vec![lamp]);
        round_trip(
            &doc,
            &[EditOp::SpawnAudioEmitter {
                name: "lamp".into(),
                audio: rain(),
            }],
        );
    }

    #[test]
    fn a_rename_then_a_removed_emitter_undoes_and_redoes() {
        let mut lamp = entity(1, "lamp", None);
        lamp.audio = Some(rain());
        let doc = doc_with(vec![lamp]);
        round_trip(
            &doc,
            &[
                EditOp::modify(
                    EntityId(1),
                    EntityPatch {
                        name: Some(wt::EntityName::new("lamp2")),
                        ..Default::default()
                    },
                ),
                EditOp::RemoveAudioEmitter {
                    name: "lamp2".into(),
                    audio: rain(),
                },
            ],
        );
    }

    #[test]
    fn a_group_delete_undoes_redoes_and_undoes_again() {
        let doc = doc_with(vec![
            entity(1, "house", None),
            entity(2, "roof", Some(1)),
            entity(3, "chimney", Some(2)),
        ]);
        let ops = vec![EditOp::delete(EntityId(1))];
        let undo = compute_inverse(&doc, &ops);
        let mut after = doc.clone();
        after.apply_all(&ops).unwrap();
        let redo = compute_inverse(&after, &undo);
        let mut undone = after.clone();
        undone.apply_all(&undo).unwrap();
        // The redo is itself a batch an undo takes back.
        let undo_again = compute_inverse(&undone, &redo);
        let mut redone = undone.clone();
        redone.apply_all(&redo).unwrap();
        assert_eq!(state(&redone), state(&after));
        redone.apply_all(&undo_again).unwrap();
        assert_eq!(state(&redone), state(&doc));
    }

    #[test]
    fn batch_inverse_is_atomic_and_applies() {
        let doc = doc_with(vec![entity(1, "a", None)]);
        let ops = vec![EditOp::Batch {
            ops: vec![
                EditOp::delete(EntityId(1)),
                EditOp::spawn(entity(2, "b", None)),
            ],
        }];
        let inverse = compute_inverse(&doc, &ops);
        let mut next = doc.clone();
        next.apply_all(&ops).unwrap();
        assert!(next.get_by_name("b").is_some());
        next.apply_all(&inverse).unwrap();
        assert!(next.get_by_name("a").is_some());
        assert!(next.get_by_name("b").is_none());
    }

    #[test]
    fn environment_inverts_to_previous() {
        let mut doc = WorldDoc::new("w");
        let env1 = wt::EnvironmentDef {
            background_color: Some([0.1, 0.1, 0.1, 1.0]),
            ..Default::default()
        };
        doc.apply(&EditOp::SetEnvironment { env: env1.clone() })
            .unwrap();
        let env2 = wt::EnvironmentDef {
            background_color: Some([0.9, 0.9, 0.9, 1.0]),
            ..Default::default()
        };
        let ops = vec![EditOp::SetEnvironment { env: env2 }];
        let inverse = compute_inverse(&doc, &ops);
        let mut next = doc.clone();
        next.apply_all(&ops).unwrap();
        next.apply_all(&inverse).unwrap();
        assert_eq!(
            next.environment.unwrap().background_color,
            env1.background_color
        );
    }
}
