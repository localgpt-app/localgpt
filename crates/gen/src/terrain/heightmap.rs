//! Procedural terrain generation using noise.
//!
//! Creates terrain meshes from Perlin/Simplex noise with automatic collision.

use bevy::mesh::{Indices, Mesh, PrimitiveTopology};
use bevy::prelude::*;
use noise::{Fbm, MultiFractal, NoiseFn, Perlin, SuperSimplex};
use serde::{Deserialize, Serialize};

#[cfg(feature = "physics")]
use avian3d::prelude::*;

/// Noise type for terrain generation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Reflect)]
#[serde(rename_all = "lowercase")]
pub enum NoiseType {
    #[default]
    Perlin,
    Simplex,
    Flat,
}

/// Material preset for terrain.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TerrainMaterial {
    #[default]
    Grass,
    Sand,
    Snow,
    Rock,
    Custom,
}

/// The most cells per side a terrain is placed with (513 vertices): its
/// mesh file is then about 15 MB. A larger resolution is placed at this
/// one, and 0 at 1.
pub const MAX_RESOLUTION: u32 = 512;

/// Parameters for terrain generation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerrainParams {
    /// Size of the terrain in meters (X, Z).
    #[serde(default = "default_size")]
    pub size: Vec2,
    /// Cells per side (one more vertex per side).
    #[serde(default = "default_resolution")]
    pub resolution: u32,
    /// Maximum height in meters.
    #[serde(default = "default_height_scale")]
    pub height_scale: f32,
    /// Noise algorithm.
    #[serde(default)]
    pub noise_type: NoiseType,
    /// Number of noise octaves.
    #[serde(default = "default_octaves")]
    pub noise_octaves: usize,
    /// Noise frequency.
    #[serde(default = "default_frequency")]
    pub noise_frequency: f32,
    /// Random seed.
    #[serde(default)]
    pub seed: Option<u32>,
    /// Material preset.
    #[serde(default)]
    pub material: TerrainMaterial,
    /// World position.
    #[serde(default)]
    pub position: Vec3,
}

fn default_size() -> Vec2 {
    Vec2::splat(100.0)
}
fn default_resolution() -> u32 {
    128
}
fn default_height_scale() -> f32 {
    20.0
}
fn default_octaves() -> usize {
    4
}
fn default_frequency() -> f32 {
    0.02
}

impl Default for TerrainParams {
    fn default() -> Self {
        Self {
            size: default_size(),
            resolution: default_resolution(),
            height_scale: default_height_scale(),
            noise_type: NoiseType::Perlin,
            noise_octaves: default_octaves(),
            noise_frequency: default_frequency(),
            seed: None,
            material: TerrainMaterial::Grass,
            position: Vec3::ZERO,
        }
    }
}
impl TerrainParams {
    /// These parameters with their seed drawn once, if none was given, so
    /// the mesh and the `Terrain` that records it use the same one.
    pub fn with_seed(self) -> Self {
        Self {
            seed: Some(self.seed.unwrap_or_else(rand::random::<u32>)),
            ..self
        }
    }

    /// The seed, once [`with_seed`](Self::with_seed) resolved it.
    pub fn resolved_seed(&self) -> u32 {
        self.seed.unwrap_or_default()
    }
}

/// Marker component for terrain entities.
#[derive(Component, Clone, Debug, PartialEq, Reflect)]
#[reflect(Component)]
pub struct Terrain {
    /// Size of the terrain.
    pub size: Vec2,
    /// Resolution (cells per side; one more vertex per side).
    pub resolution: u32,
    /// Height scale.
    pub height_scale: f32,
    /// Noise algorithm.
    pub noise_type: NoiseType,
    /// Noise frequency.
    pub noise_frequency: f32,
    /// Number of noise octaves.
    pub noise_octaves: usize,
    /// Seed.
    pub seed: u32,
}

impl Terrain {
    /// The height of the drawn surface under a world XZ coordinate: the
    /// mesh's vertex heights at its grid points, and between them the
    /// triangle of the cell that holds the point, as `generate_terrain_mesh`
    /// splits it. Beyond the terrain's area the same grid goes on. Only the
    /// transform's translation is read.
    pub fn sample_height(&self, world_pos: Vec3, terrain_transform: &Transform) -> f32 {
        if matches!(self.noise_type, NoiseType::Flat) {
            return terrain_transform.translation.y;
        }
        let resolution = self.resolution.max(1);
        let noise = HeightNoise::new(
            self.noise_type,
            self.seed,
            self.noise_octaves,
            self.noise_frequency,
            self.height_scale,
            resolution,
        );
        // Grid coordinates, as the mesh lays its vertices.
        let local = world_pos - terrain_transform.translation;
        let step = self.size / resolution as f32;
        let gx = (local.x + self.size.x / 2.0) / step.x;
        let gz = (local.z + self.size.y / 2.0) / step.y;
        let (x0, z0) = (gx.floor(), gz.floor());
        let (fx, fz) = (gx - x0, gz - z0);
        let corner = |dx: f32, dz: f32| noise.at(x0 + dx, z0 + dz);
        // The cell's two triangles share the diagonal from its top right
        // to its bottom left corner.
        let height = if fx + fz <= 1.0 {
            let (tl, tr, bl) = (corner(0.0, 0.0), corner(1.0, 0.0), corner(0.0, 1.0));
            tl + fx * (tr - tl) + fz * (bl - tl)
        } else {
            let (tr, bl, br) = (corner(1.0, 0.0), corner(0.0, 1.0), corner(1.0, 1.0));
            br + (1.0 - fx) * (bl - br) + (1.0 - fz) * (tr - br)
        };
        height + terrain_transform.translation.y
    }
}

/// A terrain's noise, by grid point: the one function the mesh's vertices
/// and the height query both read, so they agree.
struct HeightNoise {
    noise_type: NoiseType,
    perlin: Fbm<Perlin>,
    simplex: Fbm<SuperSimplex>,
    frequency: f32,
    height_scale: f32,
    half_res: f32,
}

impl HeightNoise {
    fn new(
        noise_type: NoiseType,
        seed: u32,
        octaves: usize,
        frequency: f32,
        height_scale: f32,
        resolution: u32,
    ) -> Self {
        Self {
            noise_type,
            perlin: Fbm::new(seed).set_octaves(octaves),
            simplex: Fbm::new(seed).set_octaves(octaves),
            frequency,
            height_scale,
            half_res: resolution as f32 / 2.0,
        }
    }

    /// The height at grid point (x, z), counted from the terrain's corner
    /// in cells: the noise is scaled by the cell, not the metre.
    fn at(&self, x: f32, z: f32) -> f32 {
        let nx = (x - self.half_res) * self.frequency;
        let nz = (z - self.half_res) * self.frequency;
        let noise_value = match self.noise_type {
            NoiseType::Perlin => self.perlin.get([nx as f64, nz as f64]),
            NoiseType::Simplex => self.simplex.get([nx as f64, nz as f64]),
            NoiseType::Flat => return 0.0,
        };
        // Map from [-1, 1] to [0, height_scale]
        ((noise_value as f32 + 1.0) / 2.0) * self.height_scale
    }
}

/// Marker component to make an entity follow the terrain height.
#[derive(Component, Default, Reflect)]
#[reflect(Component)]
pub struct TerrainFollower;

/// Generate terrain mesh from noise parameters, centred on the origin: the
/// terrain's transform places it at `params.position`. A caller that keeps
/// the seed resolves it first ([`TerrainParams::with_seed`]).
pub fn generate_terrain_mesh(params: &TerrainParams) -> Mesh {
    let resolution = params.resolution;
    let size = params.size;
    let seed = params.seed.unwrap_or_else(rand::random::<u32>);

    // Create vertex buffers
    let vertex_count = (resolution + 1) * (resolution + 1);
    let mut positions = Vec::with_capacity(vertex_count as usize);
    let mut normals = Vec::with_capacity(vertex_count as usize);
    let mut uvs = Vec::with_capacity(vertex_count as usize);

    // Generate height values using noise
    let heights = generate_heightmap(params, seed);

    // Generate vertices
    let half_size = size / 2.0;
    let step = size / resolution as f32;

    for z in 0..=resolution {
        for x in 0..=resolution {
            let x_pos = x as f32 * step.x - half_size.x;
            let z_pos = z as f32 * step.y - half_size.y;
            let height = heights[(z * (resolution + 1) + x) as usize];

            // Local to the terrain's transform, which holds its position.
            positions.push([x_pos, height, z_pos]);
            uvs.push([x as f32 / resolution as f32, z as f32 / resolution as f32]);
            // Normal will be computed after we have all positions
            normals.push([0.0, 1.0, 0.0]);
        }
    }

    // Generate indices for triangles
    let mut indices = Vec::with_capacity((resolution * resolution * 6) as usize);
    for z in 0..resolution {
        for x in 0..resolution {
            let tl = z * (resolution + 1) + x;
            let tr = tl + 1;
            let bl = (z + 1) * (resolution + 1) + x;
            let br = bl + 1;

            // Two triangles per quad
            indices.push(tl);
            indices.push(bl);
            indices.push(tr);

            indices.push(tr);
            indices.push(bl);
            indices.push(br);
        }
    }

    // Compute smooth normals
    compute_normals(&positions, &indices, &mut normals);

    // Build mesh
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, default());
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_indices(Indices::U32(indices));

    mesh
}

/// Generate height values for each vertex.
fn generate_heightmap(params: &TerrainParams, seed: u32) -> Vec<f32> {
    let resolution = params.resolution;
    let count = (resolution + 1) * (resolution + 1);
    let mut heights = vec![0.0f32; count as usize];

    if matches!(params.noise_type, NoiseType::Flat) {
        return heights;
    }

    let noise = HeightNoise::new(
        params.noise_type,
        seed,
        params.noise_octaves,
        params.noise_frequency,
        params.height_scale,
        resolution,
    );
    for z in 0..=resolution {
        for x in 0..=resolution {
            heights[(z * (resolution + 1) + x) as usize] = noise.at(x as f32, z as f32);
        }
    }

    heights
}

/// Compute smooth normals from height map.
fn compute_normals(positions: &[[f32; 3]], indices: &[u32], normals: &mut [[f32; 3]]) {
    // Accumulate face normals to each vertex
    let mut accumulated: Vec<Vec3> = vec![Vec3::ZERO; positions.len()];

    for chunk in indices.chunks(3) {
        if chunk.len() != 3 {
            continue;
        }
        let i0 = chunk[0] as usize;
        let i1 = chunk[1] as usize;
        let i2 = chunk[2] as usize;

        let v0 = Vec3::from_array(positions[i0]);
        let v1 = Vec3::from_array(positions[i1]);
        let v2 = Vec3::from_array(positions[i2]);

        let edge1 = v1 - v0;
        let edge2 = v2 - v0;
        let face_normal = edge1.cross(edge2);

        accumulated[i0] += face_normal;
        accumulated[i1] += face_normal;
        accumulated[i2] += face_normal;
    }

    // Normalize and write back
    for (i, normal) in normals.iter_mut().enumerate() {
        let n = accumulated[i].normalize_or_zero();
        *normal = n.to_array();
    }
}

/// Get material color for terrain preset.
pub fn get_terrain_material_color(material: TerrainMaterial) -> Color {
    match material {
        TerrainMaterial::Grass => Color::srgb(0.2, 0.6, 0.2),
        TerrainMaterial::Sand => Color::srgb(0.76, 0.70, 0.50),
        TerrainMaterial::Snow => Color::srgb(0.95, 0.95, 0.98),
        TerrainMaterial::Rock => Color::srgb(0.5, 0.5, 0.5),
        TerrainMaterial::Custom => Color::srgb(1.0, 1.0, 1.0),
    }
}

/// System to generate an Avian trimesh collider from the terrain mesh.
///
/// Runs on newly added Terrain entities that also have a Mesh3d.
/// Extracts vertex positions and triangle indices from the mesh asset
/// and creates a `Collider::trimesh` so physics bodies don't fall through.
#[cfg(feature = "physics")]
#[allow(clippy::type_complexity)]
pub fn terrain_collider_system(
    mut commands: Commands,
    query: Query<(Entity, &Mesh3d), (Added<Terrain>, Without<Collider>)>,
    meshes: Res<Assets<Mesh>>,
) {
    for (entity, mesh_handle) in query.iter() {
        let Some(mesh) = meshes.get(&mesh_handle.0) else {
            continue;
        };

        // Extract positions
        let Some(positions) = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .and_then(|attr| attr.as_float3())
        else {
            continue;
        };

        let vertices: Vec<Vec3> = positions.iter().map(|p| Vec3::from_array(*p)).collect();

        // Extract indices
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
            commands
                .entity(entity)
                .insert(Collider::trimesh(vertices, tri_indices));
        }
    }
}

/// Plugin for terrain systems.
pub struct TerrainPlugin;

impl Plugin for TerrainPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, terrain_follow_system);

        #[cfg(feature = "physics")]
        app.add_systems(Update, terrain_collider_system);
    }
}

fn terrain_follow_system(
    terrain_query: Query<(&Terrain, &Transform)>,
    mut follower_query: Query<&mut Transform, (With<TerrainFollower>, Without<Terrain>)>,
) {
    let Ok((terrain, terrain_transform)) = terrain_query.single() else {
        return;
    };

    for mut transform in follower_query.iter_mut() {
        let height = terrain.sample_height(transform.translation, terrain_transform);
        transform.translation.y = height;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_generate_flat_terrain() {
        let params = TerrainParams {
            noise_type: NoiseType::Flat,
            resolution: 16,
            ..default()
        };
        let mesh = generate_terrain_mesh(&params);
        assert_eq!(mesh.count_vertices(), 289);
    }

    #[test]
    fn test_generate_perlin_terrain() {
        let params = TerrainParams {
            noise_type: NoiseType::Perlin,
            resolution: 32,
            seed: Some(42),
            ..default()
        };
        let mesh = generate_terrain_mesh(&params);
        assert_eq!(mesh.count_vertices(), 1089);
    }

    #[test]
    fn test_deterministic_seed() {
        let params = TerrainParams {
            seed: Some(12345),
            resolution: 16,
            ..default()
        };
        let mesh1 = generate_terrain_mesh(&params);
        let mesh2 = generate_terrain_mesh(&params);
        assert_eq!(mesh1.count_vertices(), mesh2.count_vertices());
    }

    #[test]
    fn test_terrain_params_default() {
        let params = TerrainParams::default();
        assert_eq!(params.size, Vec2::splat(100.0));
        assert_eq!(params.resolution, 128);
        assert_eq!(params.height_scale, 20.0);
        assert!(matches!(params.noise_type, NoiseType::Perlin));
        assert_eq!(params.noise_octaves, 4);
        assert!((params.noise_frequency - 0.02).abs() < f32::EPSILON);
        assert!(params.seed.is_none());
        assert!(matches!(params.material, TerrainMaterial::Grass));
        assert_eq!(params.position, Vec3::ZERO);
    }

    #[test]
    fn test_generate_simplex_terrain() {
        let params = TerrainParams {
            noise_type: NoiseType::Simplex,
            resolution: 16,
            seed: Some(99),
            ..default()
        };
        let mesh = generate_terrain_mesh(&params);
        assert_eq!(mesh.count_vertices(), 289);
    }

    #[test]
    fn test_terrain_material_colors_distinct() {
        let grass = get_terrain_material_color(TerrainMaterial::Grass);
        let sand = get_terrain_material_color(TerrainMaterial::Sand);
        let snow = get_terrain_material_color(TerrainMaterial::Snow);
        let rock = get_terrain_material_color(TerrainMaterial::Rock);
        assert_ne!(grass, sand);
        assert_ne!(snow, rock);
    }

    #[test]
    fn test_terrain_with_position_offset() {
        let params = TerrainParams {
            noise_type: NoiseType::Flat,
            resolution: 4,
            position: Vec3::new(10.0, 5.0, 20.0),
            ..default()
        };
        let mesh = generate_terrain_mesh(&params);
        assert_eq!(mesh.count_vertices(), 25);
        // The position is the transform's, not the vertices'.
        let positions = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .and_then(|a| a.as_float3())
            .unwrap();
        assert_eq!(positions[0], [-50.0, 0.0, -50.0]);
        assert_eq!(positions[24], [50.0, 0.0, 50.0]);
    }

    #[test]
    fn a_seed_is_drawn_once() {
        let params = TerrainParams::default().with_seed();
        assert!(params.seed.is_some());
        assert_eq!(params.clone().with_seed().seed, params.seed);
    }

    #[test]
    fn test_terrain_sample_height_flat() {
        let terrain = Terrain {
            size: Vec2::splat(100.0),
            resolution: 16,
            height_scale: 20.0,
            noise_type: NoiseType::Flat,
            noise_frequency: 0.02,
            noise_octaves: 4,
            seed: 0,
        };
        let transform = Transform::from_xyz(0.0, 5.0, 0.0);
        let height = terrain.sample_height(Vec3::new(10.0, 0.0, 10.0), &transform);
        assert_eq!(height, 5.0);
    }

    /// The height of the drawn surface at local (x, z): the triangle of
    /// the mesh's cell that holds it, as `generate_terrain_mesh` splits it.
    fn mesh_height(positions: &[[f32; 3]], p: &TerrainParams, x: f32, z: f32) -> f32 {
        let res = p.resolution as f32;
        let step = p.size / res;
        let gx = ((x + p.size.x / 2.0) / step.x).clamp(0.0, res);
        let gz = ((z + p.size.y / 2.0) / step.y).clamp(0.0, res);
        let (cx, cz) = (gx.floor().min(res - 1.0), gz.floor().min(res - 1.0));
        let (fx, fz) = (gx - cx, gz - cz);
        let at = |dx: u32, dz: u32| {
            let i = (cz as u32 + dz) * (p.resolution + 1) + cx as u32 + dx;
            positions[i as usize][1]
        };
        let (tl, tr, bl, br) = (at(0, 0), at(1, 0), at(0, 1), at(1, 1));
        if fx + fz <= 1.0 {
            tl + fx * (tr - tl) + fz * (bl - tl)
        } else {
            br + (1.0 - fx) * (bl - br) + (1.0 - fz) * (tr - br)
        }
    }

    #[test]
    fn a_height_query_is_the_drawn_surface() {
        for (noise_type, resolution, size) in [
            (NoiseType::Perlin, 16, Vec2::new(40.0, 30.0)),
            (NoiseType::Simplex, 8, Vec2::new(100.0, 100.0)),
            (NoiseType::Perlin, 128, Vec2::new(100.0, 100.0)),
        ] {
            let params = TerrainParams {
                noise_type,
                resolution,
                size,
                seed: Some(7),
                position: Vec3::new(10.0, 2.0, -5.0),
                ..default()
            };
            let mesh = generate_terrain_mesh(&params);
            let positions = mesh
                .attribute(Mesh::ATTRIBUTE_POSITION)
                .and_then(|a| a.as_float3())
                .unwrap()
                .to_vec();
            let terrain = Terrain {
                size,
                resolution,
                height_scale: params.height_scale,
                noise_type,
                noise_frequency: params.noise_frequency,
                noise_octaves: params.noise_octaves,
                seed: 7,
            };
            let at = Transform::from_translation(params.position);
            // At every vertex, the vertex's height.
            for [x, y, z] in &positions {
                let world = at.translation + Vec3::new(*x, 0.0, *z);
                let h = terrain.sample_height(world, &at);
                assert!(
                    (h - (y + 2.0)).abs() < 1e-3,
                    "{noise_type:?} at ({x}, {z}): query {h}, mesh {}",
                    y + 2.0
                );
            }
            // Between them, the triangle that draws the point.
            let step = size / resolution as f32;
            for (i, [x, _, z]) in positions.iter().enumerate().step_by(3) {
                let (x, z) = (
                    x + step.x * (0.25 + (i % 5) as f32 * 0.1),
                    z + step.y * (0.6 - (i % 7) as f32 * 0.07),
                );
                if x > size.x / 2.0 || z > size.y / 2.0 {
                    continue;
                }
                let world = at.translation + Vec3::new(x, 0.0, z);
                let h = terrain.sample_height(world, &at);
                let drawn = mesh_height(&positions, &params, x, z) + 2.0;
                assert!(
                    (h - drawn).abs() < 1e-3,
                    "{noise_type:?} between vertices at ({x}, {z}): query {h}, drawn {drawn}"
                );
            }
        }
    }
}
