//! Non-player character spawning and behavior.
//!
//! Implements Spec 1.3: `gen_add_npc` — Non-Player Characters

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use super::ext_npc;

/// Marker component for NPC entities.
#[derive(Component, Clone)]
pub struct Npc {
    /// NPC display name.
    pub name: String,
    /// Optional dialogue ID reference.
    pub dialogue_id: Option<String>,
    /// Whether its height follows the terrain under it.
    pub follows_ground: bool,
    /// The height of its origin above the terrain while it follows it.
    pub ground_offset: f32,
    /// The `ext-npc` block it was loaded from, and what Gen made of it: a
    /// save writes back each part of it Gen still runs as it was loaded.
    pub loaded: Option<Box<(serde_json::Value, super::ext_npc::Character)>>,
}

impl Npc {
    /// A character Gen made, on the ground as `gen_add_npc` stands one.
    pub fn new(name: impl Into<String>, dialogue_id: Option<String>) -> Self {
        Self {
            name: name.into(),
            dialogue_id,
            follows_ground: true,
            ground_offset: NPC_GROUND_OFFSET,
            loaded: None,
        }
    }
}

/// Marker component for NPC nameplate.
#[derive(Component)]
pub struct NpcNameplate;

/// NPC behavior state machine.
#[derive(Component, Clone, Debug, PartialEq)]
pub enum NpcBehavior {
    /// Stand still, face the player within `radius` metres (0 or less:
    /// never turn).
    Idle { radius: f32 },
    /// Move through patrol points in sequence.
    Patrol {
        points: Vec<Vec3>,
        speed: f32,
        current_index: usize,
        wait_timer: f32,
    },
    /// Wander randomly within spawn radius.
    Wander {
        spawn_position: Vec3,
        radius: f32,
        target_position: Option<Vec3>,
        speed: f32,
        wait_timer: f32,
    },
}

impl Default for NpcBehavior {
    fn default() -> Self {
        NpcBehavior::Idle {
            radius: super::ext_npc::IDLE_RADIUS as f32,
        }
    }
}

impl NpcBehavior {
    /// The same walk from its start: the first patrol point next, no
    /// wander target yet, no wait.
    pub fn restarted(&self) -> Self {
        match self.clone() {
            NpcBehavior::Idle { radius } => NpcBehavior::Idle { radius },
            NpcBehavior::Patrol { points, speed, .. } => NpcBehavior::Patrol {
                points,
                speed,
                current_index: 0,
                wait_timer: 0.0,
            },
            NpcBehavior::Wander {
                spawn_position,
                radius,
                speed,
                ..
            } => NpcBehavior::Wander {
                spawn_position,
                radius,
                target_position: None,
                speed,
                wait_timer: 0.0,
            },
        }
    }
}

/// What Gen runs for a character, as the `ext-npc` block writes it.
/// `seed` is a wander's seed, which the page asks every writer to write and
/// Gen's wander does not draw from (it is the entity's id).
pub fn character(
    npc: &Npc,
    walk: &NpcBehavior,
    dialogue: Option<&super::DialogueTree>,
    seed: u64,
) -> ext_npc::Character {
    let point = |p: &Vec3| p.to_array().map(f64::from);
    // A walk the block held and Gen did not read stands without turning
    // until something gives it another.
    let unread = npc
        .loaded
        .as_ref()
        .is_some_and(|loaded| loaded.1.walk.is_none());
    let walk = match walk {
        NpcBehavior::Idle { radius } if unread && *radius == 0.0 => None,
        NpcBehavior::Idle { radius } => Some(ext_npc::Walk::Idle {
            radius: f64::from(*radius),
        }),
        // Gen's patrol loops and stands a second on each point.
        NpcBehavior::Patrol { points, speed, .. } => Some(ext_npc::Walk::Patrol {
            points: points.iter().map(point).collect(),
            speed: f64::from(*speed),
            wait: 1.0,
            mode: ext_npc::PatrolMode::Loop,
            phase: 0.0,
        }),
        // Gen's wander waits 2 to 5 seconds at each stop.
        NpcBehavior::Wander {
            spawn_position,
            radius,
            speed,
            ..
        } => Some(ext_npc::Walk::Wander {
            center: Some(point(spawn_position)),
            radius: f64::from(*radius),
            speed: f64::from(*speed),
            wait: [2.0, 5.0],
            seed,
            legs: ext_npc::WANDER_LEGS,
            phase: 0.0,
        }),
    };
    ext_npc::Character {
        walk,
        follows_ground: npc.follows_ground,
        ground_offset: f64::from(npc.ground_offset),
        dialogue: dialogue.cloned(),
    }
}

/// The `ext-npc` block to save for an NPC with the id `id`.
pub fn save_block(
    npc: &Npc,
    walk: &NpcBehavior,
    dialogue: Option<&super::DialogueTree>,
    id: u64,
) -> serde_json::Value {
    let now = character(npc, &walk.restarted(), dialogue, id);
    ext_npc::save_block(&now, npc.loaded.as_deref().map(|(block, was)| (block, was)))
}

/// The NPC a block read from an entity named `name` at `position` makes,
/// with its walk and its dialogue: the block and what Gen made of it ride
/// on the marker, for a save to write back.
pub fn from_block(
    block: &serde_json::Value,
    read: ext_npc::Read,
    name: &str,
    position: Vec3,
    id: u64,
) -> (Npc, NpcBehavior, Option<super::DialogueTree>) {
    let vec = |p: [f64; 3]| Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32);
    let walk = match &read.walk {
        // Not read: it stands at its authored transform and does not turn.
        None => NpcBehavior::Idle { radius: 0.0 },
        Some(ext_npc::Walk::Idle { radius }) => NpcBehavior::Idle {
            radius: *radius as f32,
        },
        Some(ext_npc::Walk::Patrol { points, speed, .. }) => NpcBehavior::Patrol {
            points: points.iter().copied().map(vec).collect(),
            speed: *speed as f32,
            current_index: 0,
            wait_timer: 0.0,
        },
        Some(ext_npc::Walk::Wander {
            center,
            radius,
            speed,
            ..
        }) => NpcBehavior::Wander {
            spawn_position: center.map_or(position, vec),
            radius: *radius as f32,
            target_position: None,
            speed: *speed as f32,
            wait_timer: 0.0,
        },
    };
    let mut npc = Npc {
        name: name.to_string(),
        dialogue_id: None,
        follows_ground: read.follows_ground,
        ground_offset: read.ground_offset as f32,
        loaded: None,
    };
    let dialogue = read.dialogue.clone();
    // What Gen made of the block, in Gen's own numbers, so a save compares
    // like with like.
    let mut made = character(&npc, &walk, dialogue.as_ref(), id);
    if read.walk.is_none() {
        made.walk = None;
    }
    npc.loaded = Some(Box::new((block.clone(), made)));
    (npc, walk, dialogue)
}

/// Parameters for spawning an NPC.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpawnNpcParams {
    /// Spawn position [x, y, z].
    pub position: [f32; 3],
    /// NPC display name.
    pub name: String,
    /// Model type: "default_humanoid" or asset URL.
    #[serde(default = "default_model")]
    pub model: String,
    /// Behavior type: "idle", "patrol", or "wander".
    #[serde(default)]
    pub behavior: String,
    /// Patrol waypoints (required if behavior is "patrol").
    #[serde(default)]
    pub patrol_points: Vec<[f32; 3]>,
    /// Patrol movement speed (default: 3.0).
    #[serde(default = "default_patrol_speed")]
    pub patrol_speed: f32,
    /// Optional dialogue ID.
    #[serde(default)]
    pub dialogue_id: Option<String>,
}

fn default_model() -> String {
    "default_humanoid".to_string()
}
fn default_patrol_speed() -> f32 {
    3.0
}

impl Default for SpawnNpcParams {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            name: "NPC".to_string(),
            model: default_model(),
            behavior: "idle".to_string(),
            patrol_points: vec![],
            patrol_speed: default_patrol_speed(),
            dialogue_id: None,
        }
    }
}

/// The colour of an NPC's body.
pub const NPC_COLOR: [f32; 4] = [0.6, 0.4, 0.3, 1.0];

/// The radius of an NPC's capsule body.
pub const NPC_RADIUS: f32 = 0.3;
/// Half the length of the straight part of an NPC's capsule body.
pub const NPC_HALF_LENGTH: f32 = 0.6;
/// The height of an NPC's origin, its capsule's centre, above the ground
/// it stands on: its radius and half length, written as the sum is meant
/// (`0.3 + 0.6` in `f32` is `0.90000004`).
pub const NPC_GROUND_OFFSET: f32 = 0.9;

/// An NPC's body as the format writes it.
pub fn npc_shape() -> localgpt_world_types::Shape {
    localgpt_world_types::Shape::Capsule {
        radius: NPC_RADIUS,
        half_length: NPC_HALF_LENGTH,
    }
}

/// Spawn an NPC entity, and hand back the marker and walk it was given:
/// they are deferred inserts the caller's later edits in the frame read.
pub fn spawn_npc(
    commands: &mut Commands,
    meshes: &mut ResMut<Assets<Mesh>>,
    materials: &mut ResMut<Assets<StandardMaterial>>,
    params: &SpawnNpcParams,
) -> (Entity, Npc, NpcBehavior) {
    let position = Vec3::from_array(params.position);

    // Determine behavior
    let behavior = match params.behavior.to_lowercase().as_str() {
        "patrol" => {
            let points: Vec<Vec3> = params
                .patrol_points
                .iter()
                .map(|p| Vec3::from_array(*p))
                .collect();
            NpcBehavior::Patrol {
                points,
                speed: params.patrol_speed,
                current_index: 0,
                wait_timer: 0.0,
            }
        }
        "wander" => NpcBehavior::Wander {
            spawn_position: position,
            radius: 8.0,
            target_position: None,
            speed: params.patrol_speed * 0.6,
            wait_timer: 0.0,
        },
        _ => NpcBehavior::default(),
    };

    let npc_entity = commands
        .spawn((
            Name::new(params.name.clone()),
            Transform::from_translation(position),
            Visibility::default(),
        ))
        .id();
    let npc = Npc::new(params.name.clone(), params.dialogue_id.clone());
    let [r, g, b, a] = NPC_COLOR;
    let material = materials.add(StandardMaterial {
        base_color: Color::srgba(r, g, b, a),
        ..default()
    });
    make_npc(
        commands,
        npc_entity,
        meshes,
        npc.clone(),
        behavior.clone(),
        material,
    );

    (npc_entity, npc, behavior)
}

/// Make an entity an NPC: its marker and walk, its body (a capsule, as a
/// placeholder) in `material`, terrain following and a nameplate.
pub fn make_npc(
    commands: &mut Commands,
    entity: Entity,
    meshes: &mut ResMut<Assets<Mesh>>,
    npc: Npc,
    behavior: NpcBehavior,
    material: Handle<StandardMaterial>,
) {
    commands.entity(entity).insert((
        Mesh3d(meshes.add(Capsule3d::new(NPC_RADIUS, 2.0 * NPC_HALF_LENGTH))),
        MeshMaterial3d(material),
    ));
    make_character(commands, entity, npc, behavior);
}

/// Make an entity with a body of its own an NPC: its marker and walk, its
/// ground following and a nameplate.
pub fn make_character(commands: &mut Commands, entity: Entity, npc: Npc, behavior: NpcBehavior) {
    let name = npc.name.clone();
    let mut e = commands.entity(entity);
    if npc.follows_ground {
        e.insert((
            crate::terrain::TerrainFollower,
            crate::terrain::GroundOffset(npc.ground_offset),
        ));
    } else {
        e.remove::<(
            crate::terrain::TerrainFollower,
            crate::terrain::GroundOffset,
        )>();
    }
    e.insert((npc, behavior));

    // Spawn Nameplate
    commands.spawn((
        Name::new("Nameplate"),
        Text2d::new(name),
        TextColor(Color::WHITE),
        TextLayout::justify(Justify::Center),
        Transform::from_xyz(0.0, 1.1, 0.0).with_scale(Vec3::splat(0.01)), // Scale down text
        NpcNameplate,
        ChildOf(entity),
    ));
}

/// System for NPC idle behavior - face nearby player.
#[allow(clippy::type_complexity)]
pub fn npc_idle_system(
    player_query: Query<&Transform, With<Player>>,
    mut npc_query: Query<(&mut Transform, &NpcBehavior), (With<Npc>, Without<Player>)>,
) {
    let Ok(player_transform) = player_query.single() else {
        return;
    };

    for (mut transform, behavior) in npc_query.iter_mut() {
        if let NpcBehavior::Idle { radius } = behavior {
            let to_player = player_transform.translation - transform.translation;
            let distance = to_player.length();

            // Face player if within its radius
            if distance <= *radius && distance > 0.1 {
                let look_dir = to_player.xz().normalize();
                let angle = look_dir.y.atan2(look_dir.x);
                transform.rotation = Quat::from_rotation_y(angle - std::f32::consts::FRAC_PI_2);
            }
        }
    }
}

/// System for NPC patrol behavior.
pub fn npc_patrol_system(
    time: Res<Time>,
    mut npc_query: Query<(&mut Transform, &mut NpcBehavior), With<Npc>>,
) {
    for (mut transform, mut behavior) in npc_query.iter_mut() {
        if let NpcBehavior::Patrol {
            points,
            speed,
            current_index,
            wait_timer,
        } = behavior.as_mut()
        {
            // A speed of 0 or less stands where it is: Gen does not run a
            // patrol backwards, and moving by a negative speed would walk
            // away from the point for ever.
            if points.is_empty() || speed.is_nan() || *speed <= 0.0 {
                continue;
            }

            let target = points[*current_index];
            let direction = target - transform.translation;
            let distance = direction.length();

            if *wait_timer > 0.0 {
                // Waiting at patrol point
                *wait_timer -= time.delta_secs();
            } else if distance > 0.1 {
                // Move toward patrol point
                let move_dir = direction.normalize();
                transform.translation += move_dir * (*speed) * time.delta_secs();

                // Face movement direction
                if direction.xz().length() > 0.01 {
                    let look_dir = direction.xz().normalize();
                    let angle = look_dir.y.atan2(look_dir.x);
                    transform.rotation = Quat::from_rotation_y(angle - std::f32::consts::FRAC_PI_2);
                }
            } else {
                // Reached patrol point, advance to next
                *current_index = (*current_index + 1) % points.len();
                *wait_timer = 1.0; // Wait 1 second at each point
            }
        }
    }
}

/// System for NPC wander behavior.
pub fn npc_wander_system(
    time: Res<Time>,
    mut npc_query: Query<(&mut Transform, &mut NpcBehavior), With<Npc>>,
) {
    for (mut transform, mut behavior) in npc_query.iter_mut() {
        if let NpcBehavior::Wander {
            spawn_position,
            radius,
            target_position,
            speed,
            wait_timer,
        } = behavior.as_mut()
        {
            // A radius or a speed of 0 or less holds where it is, as the
            // page holds such a wander on its centre.
            if !radius.is_finite() || *radius <= 0.0 || speed.is_nan() || *speed <= 0.0 {
                continue;
            }
            if *wait_timer > 0.0 {
                // Waiting
                *wait_timer -= time.delta_secs();
            } else if let Some(target) = target_position {
                let direction = *target - transform.translation;
                let distance = direction.length();

                if distance > 0.1 {
                    // Move toward target
                    let move_dir = direction.normalize();
                    transform.translation += move_dir * (*speed) * time.delta_secs();

                    // Face movement direction
                    if direction.xz().length() > 0.01 {
                        let look_dir = direction.xz().normalize();
                        let angle = look_dir.y.atan2(look_dir.x);
                        transform.rotation =
                            Quat::from_rotation_y(angle - std::f32::consts::FRAC_PI_2);
                    }
                } else {
                    // Reached target, pick new one
                    *target_position = None;
                    *wait_timer = 2.0 + (transform.translation.x * 3.0).rem_euclid(3.0); // 2-5 seconds
                }
            } else {
                // Pick new random target within radius
                use rand::RngExt;
                let mut rng = rand::rng();
                let angle = rng.random_range(0.0..std::f32::consts::TAU);
                // At least 2 m away when the radius allows it; within a
                // smaller radius anywhere in it.
                let dist = if *radius > 2.0 {
                    rng.random_range(2.0..*radius)
                } else {
                    rng.random_range(0.0..=*radius)
                };
                *target_position =
                    Some(*spawn_position + Vec3::new(angle.cos() * dist, 0.0, angle.sin() * dist));
            }
        }
    }
}

/// System to billboard nameplates (face camera).
pub fn nameplate_billboard_system(
    camera_query: Query<&GlobalTransform, With<Camera3d>>,
    mut nameplate_query: Query<&mut Transform, With<NpcNameplate>>,
) {
    let Ok(camera_transform) = camera_query.single() else {
        return;
    };

    for mut transform in nameplate_query.iter_mut() {
        transform.look_at(camera_transform.translation(), Vec3::Y);
        // Flip it because look_at makes it face AWAY from camera for Text usually?
        // Or Text faces +Z.
        // Actually look_at makes -Z point to target. Text faces +Z.
        // So we might need to rotate 180 Y.
        transform.rotate_local_y(std::f32::consts::PI);
    }
}

// Import from player module
use super::player::Player;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_spawn_npc_params_default() {
        let params = SpawnNpcParams::default();
        assert_eq!(params.name, "NPC");
        assert_eq!(params.model, "default_humanoid");
        assert_eq!(params.behavior, "idle");
        assert_eq!(params.patrol_speed, 3.0);
        assert!(params.patrol_points.is_empty());
        assert!(params.dialogue_id.is_none());
    }

    #[test]
    fn test_npc_behavior_default() {
        assert_eq!(NpcBehavior::default(), NpcBehavior::Idle { radius: 10.0 });
    }

    #[test]
    fn test_npc_behavior_patrol() {
        let behavior = NpcBehavior::Patrol {
            points: vec![Vec3::ZERO, Vec3::new(10.0, 0.0, 0.0)],
            speed: 3.0,
            current_index: 0,
            wait_timer: 0.0,
        };
        assert!(matches!(behavior, NpcBehavior::Patrol { speed, .. } if speed == 3.0));
    }

    #[test]
    fn test_npc_behavior_wander() {
        let behavior = NpcBehavior::Wander {
            spawn_position: Vec3::ZERO,
            radius: 8.0,
            target_position: None,
            speed: 1.8,
            wait_timer: 0.0,
        };
        assert!(matches!(behavior, NpcBehavior::Wander { radius, .. } if radius == 8.0));
    }

    #[test]
    fn test_npc_component() {
        let npc = Npc::new("Guard", Some("guard_intro".to_string()));
        assert_eq!(npc.name, "Guard");
        assert_eq!(npc.dialogue_id.as_deref(), Some("guard_intro"));
    }
}

/// Plugin for NPC systems.
pub struct NpcPlugin;

impl Plugin for NpcPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                npc_idle_system,
                npc_patrol_system,
                npc_wander_system,
                nameplate_billboard_system,
            ),
        );
    }
}
