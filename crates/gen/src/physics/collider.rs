//! Collision shapes.
//!
//! Implements Spec 5.2: `gen_add_collider` — Add collision shapes.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

#[cfg(feature = "physics")]
use avian3d::prelude::*;

/// Collider shape types.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, Reflect)]
#[serde(rename_all = "snake_case")]
pub enum ColliderShape {
    #[default]
    Box,
    Sphere,
    Capsule,
    Cylinder,
    Mesh,
}

/// Parameters for collider configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColliderParams {
    /// Target entity ID.
    pub entity_id: String,
    /// Shape type.
    #[serde(default)]
    pub shape: ColliderShape,
    /// Dimensions (optional, auto-fit to mesh).
    #[serde(default)]
    pub size: Option<Vec3>,
    /// Offset from entity origin.
    #[serde(default)]
    pub offset: Vec3,
    /// Is this a sensor (trigger only).
    #[serde(default)]
    pub is_trigger: bool,
    /// Show in debug view.
    #[serde(default = "default_visible_in_debug")]
    pub visible_in_debug: bool,
}

fn default_visible_in_debug() -> bool {
    true
}

impl Default for ColliderParams {
    fn default() -> Self {
        Self {
            entity_id: String::new(),
            shape: ColliderShape::default(),
            size: None,
            offset: Vec3::ZERO,
            is_trigger: false,
            visible_in_debug: true,
        }
    }
}

/// Component for collider configuration.
#[derive(Component, Reflect)]
#[reflect(Component)]
pub struct ColliderConfig {
    /// Shape type.
    pub shape: ColliderShape,
    /// Explicit dimensions (auto-sized from transform scale if None).
    pub size: Option<Vec3>,
    /// Offset from entity origin.
    pub offset: Vec3,
    /// Is sensor.
    pub is_trigger: bool,
    /// Debug visibility.
    pub visible_in_debug: bool,
}

/// Component for sensor colliders.
#[derive(Component, Default)]
pub struct SensorCollider;

/// System to convert ColliderConfig into Avian Collider components.
///
/// Uses explicit size if provided, otherwise derives from entity transform scale.
/// Box uses half-extents, sphere uses max scale axis as radius, etc.
#[cfg(feature = "physics")]
pub fn collider_setup_system(
    mut commands: Commands,
    query: Query<(Entity, &ColliderConfig, &Transform), Added<ColliderConfig>>,
) {
    for (entity, config, transform) in query.iter() {
        let scale = transform.scale;
        let collider = match config.shape {
            ColliderShape::Box => {
                let half = config.size.unwrap_or(scale) * 0.5;
                Collider::cuboid(half.x, half.y, half.z)
            }
            ColliderShape::Sphere => {
                let radius = config
                    .size
                    .map(|s| s.x * 0.5)
                    .unwrap_or(scale.max_element() * 0.5);
                Collider::sphere(radius)
            }
            ColliderShape::Capsule => {
                let s = config.size.unwrap_or(scale);
                let radius = s.x * 0.5;
                let height = s.y - radius * 2.0;
                Collider::capsule(radius, height.max(0.01))
            }
            ColliderShape::Cylinder => {
                let s = config.size.unwrap_or(scale);
                let radius = s.x * 0.5;
                let height = s.y;
                Collider::cylinder(radius, height)
            }
            ColliderShape::Mesh => {
                // Mesh colliders require actual mesh data; fall back to box
                let half = config.size.unwrap_or(scale) * 0.5;
                Collider::cuboid(half.x, half.y, half.z)
            }
        };

        commands.entity(entity).insert(collider);

        if config.is_trigger {
            commands.entity(entity).insert(Sensor);
        }
    }
}

/// How thick the collider of a plane is. A plane is drawn with no thickness;
/// its collider is a slab, thin enough to be the plane it is drawn as.
#[cfg(feature = "physics")]
const PLANE_THICKNESS: f32 = 0.01;

/// Auto-attaches colliders to newly spawned parametric shapes.
///
/// Mirrors `terrain_collider_system` pattern: reacts to `Added<ParametricShape>`
/// and inserts a matching Avian `Collider` so physics bodies don't fall through.
/// Each collider is the size its shape is drawn, in the shape's own frame.
/// Avian's constructors take full lengths: `Collider::cuboid` takes a box's
/// extents, `Collider::cylinder` a cylinder's height, and `Collider::capsule`
/// the length between a capsule's hemispheres, twice the format's
/// `half_length`. A radius is the one argument that is a radius.
///
/// A cone's collider is Avian's cone, whose base and tip are where the drawn
/// cone's are, and a prism's the cylinder through the vertices of its caps. An
/// icosahedron's is the sphere through its vertices. Complex shapes (torus,
/// pyramid, tetrahedron, wedge) use the box `Shape::local_aabb_half` declares
/// for them, which is conservative for a tetrahedron.
/// A blockout's region volumes and hero slots are markers a player walks
/// through, and get none. A flat terrain's plane gets none either: a
/// terrain's collider is its own (`terrain_collider_system`).
#[cfg(feature = "physics")]
#[allow(clippy::type_complexity)]
pub fn auto_collider_system(
    mut commands: Commands,
    query: Query<
        (Entity, &crate::gen3d::registry::ParametricShape),
        (
            Added<crate::gen3d::registry::ParametricShape>,
            Without<Collider>,
            Without<crate::worldgen::BlockoutVolume>,
            Without<crate::terrain::Terrain>,
        ),
    >,
) {
    use localgpt_world_types::Shape;

    for (entity, param) in query.iter() {
        let collider = match &param.shape {
            Shape::Cuboid { x, y, z } => Collider::cuboid(*x, *y, *z),
            Shape::Sphere { radius } => Collider::sphere(*radius),
            Shape::Cylinder { radius, height } => Collider::cylinder(*radius, *height),
            // Avian's cone stands as the drawn one: its base at -height/2, its
            // tip at +height/2.
            Shape::Cone { radius, height } => Collider::cone(*radius, *height),
            Shape::Capsule {
                radius,
                half_length,
            } => Collider::capsule(*radius, *half_length * 2.0),
            Shape::Icosahedron { radius } => Collider::sphere(*radius),
            // A prism's circumradius makes the cylinder its caps' vertices lie on.
            Shape::Prism { radius, height, .. } => Collider::cylinder(*radius, *height),
            // A slab: solid to the plane's edges, a centimetre thick.
            Shape::Plane { x, z } => Collider::cuboid(*x, PLANE_THICKNESS, *z),
            // Complex shapes: the box they are drawn in
            Shape::Torus { .. }
            | Shape::Pyramid { .. }
            | Shape::Tetrahedron { .. }
            | Shape::Wedge { .. } => {
                let h = param.shape.local_aabb_half();
                Collider::cuboid(h[0] * 2.0, (h[1] * 2.0).max(PLANE_THICKNESS), h[2] * 2.0)
            }
        };
        // The entity may be despawned by a command queued earlier this frame
        // (a world load clearing the scene), so don't panic if it is gone.
        commands
            .entity(entity)
            .try_insert((RigidBody::Static, collider));
    }
}

/// Auto-attaches trimesh colliders to glTF-loaded meshes.
///
/// glTF scenes load asynchronously — child entities with `Mesh3d` appear after
/// the scene is ready. This system catches newly added meshes that lack colliders
/// and generates trimesh colliders from vertex/index data, identical to the
/// terrain collider approach.
#[cfg(feature = "physics")]
#[allow(clippy::type_complexity)]
pub fn gltf_mesh_collider_system(
    mut commands: Commands,
    query: Query<
        (Entity, &Mesh3d),
        (
            Added<Mesh3d>,
            Without<Collider>,
            Without<crate::gen3d::registry::ParametricShape>,
        ),
    >,
    meshes: Res<Assets<Mesh>>,
    parents: Query<&ChildOf>,
    volumes: Query<(), With<crate::worldgen::BlockoutVolume>>,
    terrains: Query<(), With<crate::terrain::Terrain>>,
    entities: Query<(), With<crate::gen3d::registry::GenEntity>>,
) {
    use bevy::mesh::Indices;

    for (entity, mesh_handle) in query.iter() {
        // A blockout volume drawn by a mesh file (one wider than a shape
        // may be) is a marker a player walks through: a node whose
        // nearest world entity is that volume gets no collider. A
        // terrain's collider is its own, built from its parameters
        // (`terrain_collider_system`), so its file's nodes get none.
        if parents
            .iter_ancestors(entity)
            .find(|a| entities.contains(*a))
            .is_some_and(|owner| volumes.contains(owner) || terrains.contains(owner))
        {
            continue;
        }
        let Some(mesh) = meshes.get(&mesh_handle.0) else {
            continue;
        };
        let Some(positions) = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .and_then(|attr| attr.as_float3())
        else {
            continue;
        };
        let vertices: Vec<Vec3> = positions.iter().map(|p| Vec3::from_array(*p)).collect();
        let Some(indices) = mesh.indices() else {
            continue;
        };
        let tri_indices: Vec<[u32; 3]> = match indices {
            Indices::U32(idx) => idx.chunks(3).map(|c| [c[0], c[1], c[2]]).collect(),
            Indices::U16(idx) => idx
                .chunks(3)
                .map(|c| [c[0] as u32, c[1] as u32, c[2] as u32])
                .collect(),
        };
        if !vertices.is_empty() && !tri_indices.is_empty() {
            // The node may go with its entity in a command queued earlier
            // in the frame, as `collider_setup_system` allows.
            commands
                .entity(entity)
                .try_insert((RigidBody::Static, Collider::trimesh(vertices, tri_indices)));
        }
    }
}

/// Plugin for collider systems.
pub struct ColliderPlugin;

impl Plugin for ColliderPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(feature = "physics")]
        {
            app.add_systems(Update, collider_setup_system);
            app.add_systems(Update, auto_collider_system);
            app.add_systems(Update, gltf_mesh_collider_system);
        }

        let _ = app;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_collider_params() {
        let params = ColliderParams {
            entity_id: "test".to_string(),
            shape: ColliderShape::Sphere,
            is_trigger: true,
            ..default()
        };
        assert!(params.is_trigger);
    }

    #[test]
    fn test_collider_params_default() {
        let params = ColliderParams::default();
        assert!(matches!(params.shape, ColliderShape::Box));
        assert!(!params.is_trigger);
        assert!(params.visible_in_debug);
        assert!(params.size.is_none());
        assert_eq!(params.offset, Vec3::ZERO);
    }

    #[test]
    fn test_collider_shape_default_is_box() {
        assert!(matches!(ColliderShape::default(), ColliderShape::Box));
    }

    #[test]
    fn test_collider_shape_variants() {
        assert!(!matches!(ColliderShape::Sphere, ColliderShape::Box));
        assert!(!matches!(ColliderShape::Capsule, ColliderShape::Cylinder));
        assert!(!matches!(ColliderShape::Mesh, ColliderShape::Sphere));
    }

    #[test]
    fn test_collider_config_component() {
        let config = ColliderConfig {
            shape: ColliderShape::Capsule,
            size: None,
            offset: Vec3::ZERO,
            is_trigger: true,
            visible_in_debug: false,
        };
        assert!(matches!(config.shape, ColliderShape::Capsule));
        assert!(config.is_trigger);
        assert!(!config.visible_in_debug);
    }

    #[test]
    fn test_collider_params_with_size() {
        let params = ColliderParams {
            entity_id: "box1".to_string(),
            shape: ColliderShape::Box,
            size: Some(Vec3::new(2.0, 3.0, 4.0)),
            offset: Vec3::new(0.0, 1.5, 0.0),
            is_trigger: false,
            visible_in_debug: true,
        };
        assert_eq!(params.size, Some(Vec3::new(2.0, 3.0, 4.0)));
        assert_eq!(params.offset, Vec3::new(0.0, 1.5, 0.0));
    }

    // What `auto_collider_system` makes of each shape: a collider the size
    // the shape is drawn, solid to its edges and no further.

    #[cfg(feature = "physics")]
    use localgpt_world_types::Shape;

    /// The collider `auto_collider_system` gives a shape just spawned at the
    /// origin, unscaled.
    #[cfg(feature = "physics")]
    fn auto_collider(shape: Shape) -> Collider {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = World::new();
        let entity = world
            .spawn((
                crate::gen3d::registry::ParametricShape { shape },
                Transform::default(),
            ))
            .id();
        world.run_system_once(auto_collider_system).unwrap();
        world.get::<Collider>(entity).expect("a collider").clone()
    }

    /// Whether a collider is solid at a point of its own frame.
    #[cfg(feature = "physics")]
    fn solid(collider: &Collider, p: [f32; 3]) -> bool {
        collider.contains_point(Vec3::ZERO, Quat::IDENTITY, Vec3::from_array(p))
    }

    /// A collider is solid a centimetre inside the place named and hollow a
    /// centimetre outside it.
    #[cfg(feature = "physics")]
    fn solid_to(collider: &Collider, place: &str, inside: [f32; 3], outside: [f32; 3]) {
        assert!(
            solid(collider, inside),
            "hollow a centimetre inside its {place}, at {inside:?}"
        );
        assert!(
            !solid(collider, outside),
            "solid a centimetre outside its {place}, at {outside:?}"
        );
    }

    /// One shape of every kind the format has, at sizes that tell its axes apart.
    #[cfg(feature = "physics")]
    fn every_kind_of_shape() -> Vec<Shape> {
        vec![
            Shape::Cuboid {
                x: 4.0,
                y: 2.0,
                z: 6.0,
            },
            Shape::Sphere { radius: 2.0 },
            Shape::Cylinder {
                radius: 1.0,
                height: 4.0,
            },
            Shape::Cone {
                radius: 1.0,
                height: 4.0,
            },
            Shape::Capsule {
                radius: 0.5,
                half_length: 1.5,
            },
            Shape::Icosahedron { radius: 2.0 },
            Shape::Prism {
                sides: 6,
                radius: 1.0,
                height: 2.0,
            },
            Shape::Plane { x: 10.0, z: 10.0 },
            Shape::Torus {
                major_radius: 2.0,
                minor_radius: 0.5,
            },
            Shape::Pyramid {
                base_x: 2.0,
                base_z: 2.0,
                height: 2.0,
            },
            Shape::Tetrahedron {
                radius: 3.0_f32.sqrt(),
            },
            Shape::Wedge {
                x: 4.0,
                y: 2.0,
                z: 2.0,
            },
        ]
    }

    /// A box 4 × 2 × 6 is solid to ±2, ±1 and ±3: its faces.
    #[cfg(feature = "physics")]
    #[test]
    fn a_box_is_solid_to_its_faces() {
        let c = auto_collider(Shape::Cuboid {
            x: 4.0,
            y: 2.0,
            z: 6.0,
        });
        for (place, inside, outside) in [
            ("+x face", [1.99, 0.0, 0.0], [2.01, 0.0, 0.0]),
            ("-x face", [-1.99, 0.0, 0.0], [-2.01, 0.0, 0.0]),
            ("+y face", [0.0, 0.99, 0.0], [0.0, 1.01, 0.0]),
            ("-y face", [0.0, -0.99, 0.0], [0.0, -1.01, 0.0]),
            ("+z face", [0.0, 0.0, 2.99], [0.0, 0.0, 3.01]),
            ("-z face", [0.0, 0.0, -2.99], [0.0, 0.0, -3.01]),
        ] {
            solid_to(&c, place, inside, outside);
        }
    }

    /// A sphere of radius 2 is solid to its surface and no further. Its
    /// radius is a radius for Avian too, so it was never halved.
    #[cfg(feature = "physics")]
    #[test]
    fn a_sphere_is_solid_to_its_surface() {
        let c = auto_collider(Shape::Sphere { radius: 2.0 });
        solid_to(&c, "surface at +x", [1.99, 0.0, 0.0], [2.01, 0.0, 0.0]);
        solid_to(&c, "surface at -y", [0.0, -1.99, 0.0], [0.0, -2.01, 0.0]);
        // 1.4 up and 1.4 along is 1.98 from the centre; 1.42 and 1.42 is 2.008.
        solid_to(
            &c,
            "surface between +y and +z",
            [0.0, 1.4, 1.4],
            [0.0, 1.42, 1.42],
        );
    }

    /// A cylinder of radius 1 and height 4 is solid to its rim and to ±2,
    /// its caps.
    #[cfg(feature = "physics")]
    #[test]
    fn a_cylinder_is_solid_to_its_rim_and_its_caps() {
        let c = auto_collider(Shape::Cylinder {
            radius: 1.0,
            height: 4.0,
        });
        solid_to(&c, "rim", [0.99, 0.0, 0.0], [1.01, 0.0, 0.0]);
        solid_to(&c, "top cap", [0.0, 1.99, 0.0], [0.0, 2.01, 0.0]);
        solid_to(&c, "bottom cap", [0.0, -1.99, 0.0], [0.0, -2.01, 0.0]);
        solid_to(&c, "top rim", [0.7, 1.99, 0.7], [0.7, 2.01, 0.7]);
    }

    /// A cone of radius 1 and height 4 is solid to its base at -2, to its tip
    /// at +2 and to its base's rim.
    #[cfg(feature = "physics")]
    #[test]
    fn a_cone_is_solid_to_its_base_and_its_tip() {
        let c = auto_collider(Shape::Cone {
            radius: 1.0,
            height: 4.0,
        });
        solid_to(&c, "tip", [0.0, 1.99, 0.0], [0.0, 2.01, 0.0]);
        solid_to(&c, "base", [0.0, -1.99, 0.0], [0.0, -2.01, 0.0]);
        solid_to(&c, "base's rim", [0.99, -1.995, 0.0], [1.01, -1.995, 0.0]);
    }

    /// A cone's collider is the cone, not the cylinder around it: at y = 1.5
    /// the drawn cone of radius 1 and height 4 is 0.125 wide, so a point 0.1
    /// out is solid there and one 0.9 out, which the cylinder held, is not.
    #[cfg(feature = "physics")]
    #[test]
    fn a_cone_is_hollow_beside_its_tip() {
        let c = auto_collider(Shape::Cone {
            radius: 1.0,
            height: 4.0,
        });
        assert!(
            solid(&c, [0.1, 1.5, 0.0]),
            "hollow inside the cone, near its tip"
        );
        assert!(
            !solid(&c, [0.9, 1.5, 0.0]),
            "solid beside the cone, under its tip"
        );
    }

    /// A capsule of radius 0.5 and half length 1.5 is drawn 4 tall: it is
    /// solid to ±2, its ends, to its sides along its whole length, and no
    /// further.
    #[cfg(feature = "physics")]
    #[test]
    fn a_capsule_is_solid_to_its_ends_and_its_sides() {
        let c = auto_collider(Shape::Capsule {
            radius: 0.5,
            half_length: 1.5,
        });
        solid_to(&c, "side", [0.49, 0.0, 0.0], [0.51, 0.0, 0.0]);
        solid_to(&c, "top", [0.0, 1.99, 0.0], [0.0, 2.01, 0.0]);
        solid_to(&c, "bottom", [0.0, -1.99, 0.0], [0.0, -2.01, 0.0]);
        // 0.38 and 0.42 above the centre of the top hemisphere (0, 1.5, 0),
        // 0.3 to its side: 0.484 and 0.516 from it.
        solid_to(&c, "shoulder", [0.3, 1.88, 0.0], [0.3, 1.92, 0.0]);
    }

    /// An icosahedron of radius 2 is solid out to each of its vertices and no
    /// further: its collider is the sphere through them, whose radius was
    /// never halved.
    #[cfg(feature = "physics")]
    #[test]
    fn an_icosahedron_is_solid_to_its_vertices() {
        let c = auto_collider(Shape::Icosahedron { radius: 2.0 });
        // A vertex of the icosahedron world-bevy draws is (0, 1, φ) out to the radius.
        let vertex = Vec3::new(0.0, 1.0, (1.0 + 5.0_f32.sqrt()) / 2.0).normalize() * 2.0;
        solid_to(
            &c,
            "vertex",
            (vertex * Vec3::splat(0.995)).to_array(),
            (vertex * Vec3::splat(1.005)).to_array(),
        );
    }

    /// A hexagonal prism of radius 1 and height 2 is solid to ±1, its caps,
    /// and to its vertices, which lie on the cylinder around it, and no
    /// further.
    #[cfg(feature = "physics")]
    #[test]
    fn a_prism_is_solid_to_its_caps() {
        let c = auto_collider(Shape::Prism {
            sides: 6,
            radius: 1.0,
            height: 2.0,
        });
        solid_to(&c, "top cap", [0.0, 0.99, 0.0], [0.0, 1.01, 0.0]);
        solid_to(&c, "bottom cap", [0.0, -0.99, 0.0], [0.0, -1.01, 0.0]);
        solid_to(&c, "vertex", [0.99, 0.0, 0.0], [1.01, 0.0, 0.0]);
    }

    /// A plane 10 × 10 is solid to ±5, its edges, and is a slab, not a block.
    #[cfg(feature = "physics")]
    #[test]
    fn a_plane_is_solid_to_its_edges() {
        let c = auto_collider(Shape::Plane { x: 10.0, z: 10.0 });
        solid_to(&c, "+x edge", [4.99, 0.0, 0.0], [5.01, 0.0, 0.0]);
        solid_to(&c, "-z edge", [0.0, 0.0, -4.99], [0.0, 0.0, -5.01]);
        solid_to(&c, "corner", [4.99, 0.0, 4.99], [5.01, 0.0, 5.01]);
        assert!(!solid(&c, [0.0, 0.02, 0.0]), "solid 2 cm above the plane");
    }

    /// A torus of major radius 2 and minor radius 0.5 is drawn out to ±2.5
    /// and ±0.5, where its tube meets its box: both are solid.
    #[cfg(feature = "physics")]
    #[test]
    fn a_torus_is_solid_to_its_outer_rim() {
        let c = auto_collider(Shape::Torus {
            major_radius: 2.0,
            minor_radius: 0.5,
        });
        solid_to(&c, "outer rim", [2.49, 0.0, 0.0], [2.51, 0.0, 0.0]);
        solid_to(&c, "top of its tube", [2.0, 0.49, 0.0], [2.0, 0.51, 0.0]);
    }

    /// A pyramid on a 2 × 2 base, 2 tall, is solid to its base at -1, to its
    /// apex at +1 and to the corners of its base.
    #[cfg(feature = "physics")]
    #[test]
    fn a_pyramid_is_solid_to_its_base_and_its_apex() {
        let c = auto_collider(Shape::Pyramid {
            base_x: 2.0,
            base_z: 2.0,
            height: 2.0,
        });
        solid_to(&c, "base", [0.0, -0.99, 0.0], [0.0, -1.01, 0.0]);
        solid_to(&c, "apex", [0.0, 0.99, 0.0], [0.0, 1.01, 0.0]);
        solid_to(
            &c,
            "base's corner",
            [0.99, -0.99, 0.99],
            [1.01, -0.99, 1.01],
        );
    }

    /// A tetrahedron of radius √3 is drawn out to ±1 on each axis, at the
    /// middle of one of its edges: it is solid there. (Its collider is the
    /// box the format declares for it, out to ±radius, which is larger.)
    #[cfg(feature = "physics")]
    #[test]
    fn a_tetrahedron_is_solid_to_its_edges() {
        let c = auto_collider(Shape::Tetrahedron {
            radius: 3.0_f32.sqrt(),
        });
        for axis in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
            for sign in [1.0, -1.0] {
                let p = Vec3::from_array(axis) * sign * 0.99;
                assert!(
                    solid(&c, p.to_array()),
                    "hollow just inside its edge at {p}"
                );
            }
        }
    }

    /// A wedge 4 × 2 × 2 has its vertical face at x = -2, its base at y = -1
    /// and its two ends at z = ±1: it is solid to each and no further.
    #[cfg(feature = "physics")]
    #[test]
    fn a_wedge_is_solid_to_its_faces() {
        let c = auto_collider(Shape::Wedge {
            x: 4.0,
            y: 2.0,
            z: 2.0,
        });
        solid_to(&c, "vertical face", [-1.99, 0.0, 0.0], [-2.01, 0.0, 0.0]);
        solid_to(&c, "base", [0.0, -0.99, 0.0], [0.0, -1.01, 0.0]);
        solid_to(&c, "end", [0.0, 0.0, 0.99], [0.0, 0.0, 1.01]);
    }

    /// Where world-bevy draws a shape, its collider is solid: a millimetre
    /// under the centre of every nondegenerate triangle of the mesh it is drawn
    /// with, along that triangle's inward normal. A face's centre and normal stay clear of
    /// its edges, where vertices and their normals can belong to another face.
    #[cfg(feature = "physics")]
    #[test]
    fn every_shape_is_solid_just_under_where_it_is_drawn() {
        for shape in every_kind_of_shape() {
            let collider = auto_collider(shape.clone());
            let mesh = localgpt_world_bevy::shape_mesh(&shape);
            let positions = mesh
                .attribute(Mesh::ATTRIBUTE_POSITION)
                .and_then(|a| a.as_float3())
                .unwrap_or_else(|| panic!("{}: no positions", shape.kind()));
            let indices: Vec<usize> = mesh
                .indices()
                .unwrap_or_else(|| panic!("{}: no indices", shape.kind()))
                .iter()
                .collect();
            for tri in indices.as_chunks::<3>().0 {
                let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| Vec3::from_array(positions[i]));
                let normal = (b - a).cross(c - a);
                if normal.length_squared() < 1e-12 {
                    continue;
                }
                let centre = (a + b + c) / 3.0;
                let p = centre - normal.normalize() * 0.001;
                assert!(
                    solid(&collider, p.to_array()),
                    "{}: hollow at {p:?}, a millimetre in from the centre {centre:?} \
                     of its mesh's triangle {tri:?}",
                    shape.kind()
                );
            }
        }
    }
}
