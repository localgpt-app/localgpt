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
    /// The height of the drawn surface under a world XZ coordinate, for a
    /// terrain whose origin is at `terrain_transform`'s translation (see
    /// [`TerrainSampler::height`]). To read many points, build the
    /// [`sampler`](Self::sampler) once.
    pub fn sample_height(&self, world_pos: Vec3, terrain_transform: &Transform) -> f32 {
        self.sampler()
            .height(world_pos, terrain_transform.translation)
    }

    /// This terrain's heights, its noise generator built once for many
    /// reads.
    pub fn sampler(&self) -> TerrainSampler {
        let resolution = self.resolution.max(1);
        let has_area = self.size.x > 0.0
            && self.size.y > 0.0
            && self.size.is_finite()
            && !matches!(self.noise_type, NoiseType::Flat);
        TerrainSampler {
            noise: has_area.then(|| {
                HeightNoise::new(
                    self.noise_type,
                    self.seed,
                    self.noise_octaves,
                    self.noise_frequency,
                    self.height_scale,
                    resolution,
                )
            }),
            step: self.size / resolution as f32,
            half_size: self.size / 2.0,
        }
    }

    /// The surface the mesh draws, as a collider's vertices (local to the
    /// terrain's transform) and triangles: the grid and the triangles
    /// `generate_terrain_mesh` writes, from the parameters alone; a flat
    /// terrain's is its two triangles, whatever its resolution. `None` for
    /// a terrain with no area, or one whose noise is not defined over its
    /// grid ([`noise_covers_grid`]).
    pub fn surface(&self) -> Option<(Vec<Vec3>, Vec<[u32; 3]>)> {
        if !(self.size.x > 0.0 && self.size.y > 0.0 && self.size.is_finite()) {
            return None;
        }
        if matches!(self.noise_type, NoiseType::Flat) {
            let (x, z) = (self.size.x / 2.0, self.size.y / 2.0);
            // Top left, top right, bottom left, bottom right, split as the
            // grid's cells are.
            let corners = vec![
                Vec3::new(-x, 0.0, -z),
                Vec3::new(x, 0.0, -z),
                Vec3::new(-x, 0.0, z),
                Vec3::new(x, 0.0, z),
            ];
            return Some((corners, vec![[0, 2, 1], [1, 2, 3]]));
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
        let r = resolution as f32;
        if !(noise.defined(0.0, 0.0) && noise.defined(r, r)) {
            return None;
        }
        let heights = grid_heights(&noise, resolution);
        let vertices = grid_positions(self.size, resolution, &heights)
            .into_iter()
            .map(Vec3::from_array)
            .collect();
        let triangles = grid_indices(resolution)
            .chunks(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        Some((vertices, triangles))
    }
}

/// A terrain's heights, read at many points: see [`Terrain::sampler`].
pub struct TerrainSampler {
    /// `None` for a flat terrain, or one with no area.
    noise: Option<HeightNoise>,
    step: Vec2,
    half_size: Vec2,
}

impl TerrainSampler {
    /// The height of the drawn surface under a world XZ coordinate, for a
    /// terrain whose origin is at `origin`: the mesh's vertex heights at
    /// its grid points, and between them the triangle of the cell that
    /// holds the point, as `generate_terrain_mesh` splits it. Beyond the
    /// terrain's area the same grid goes on, out to its
    /// [`reach`](Self::reach). A flat terrain, or one with no area, is
    /// `origin`'s height everywhere. `None` for a point that is not a
    /// number, one beyond the reach, or a height that is not a number.
    pub fn try_height(&self, world_pos: Vec3, origin: Vec3) -> Option<f32> {
        if !(world_pos.x.is_finite() && world_pos.z.is_finite() && origin.is_finite()) {
            return None;
        }
        let Some(noise) = &self.noise else {
            return Some(origin.y);
        };
        // Grid coordinates, as the mesh lays its vertices.
        let local = world_pos - origin;
        let gx = (local.x + self.half_size.x) / self.step.x;
        let gz = (local.z + self.half_size.y) / self.step.y;
        let (x0, z0) = (gx.floor(), gz.floor());
        // The cell's corners, each axis's nearer and farther.
        if !(noise.defined(x0, z0) && noise.defined(x0 + 1.0, z0 + 1.0)) {
            return None;
        }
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
        Some(height + origin.y).filter(|y| y.is_finite())
    }

    /// [`try_height`](Self::try_height), or `origin`'s height where it has
    /// none.
    pub fn height(&self, world_pos: Vec3, origin: Vec3) -> f32 {
        self.try_height(world_pos, origin).unwrap_or(origin.y)
    }

    /// How far from the terrain's middle, in metres along x and along z,
    /// its noise is defined (a cell short of where it stops, since a point
    /// reads its cell's far corners; 0 when not even the middle is):
    /// `None` when it is everywhere.
    pub fn reach(&self) -> Option<Vec2> {
        let noise = self.noise.as_ref()?;
        let cells = (noise.reach() - 1.0).max(0.0);
        cells.is_finite().then(|| {
            Vec2::new(
                (cells * f64::from(self.step.x)) as f32,
                (cells * f64::from(self.step.y)) as f32,
            )
        })
    }
}

/// The noise generator a terrain's noise type needs, and only that one.
enum NoiseSource {
    Perlin(Fbm<Perlin>),
    Simplex(Fbm<SuperSimplex>),
    Flat,
}

/// A terrain's noise, by grid point: the one function the mesh's vertices,
/// its collider and the height query all read, so they agree.
struct HeightNoise {
    source: NoiseSource,
    frequency: f32,
    height_scale: f32,
    half_res: f32,
    /// What the last octave multiplies a point by: noise-0.9's `Fbm`
    /// multiplies it by its lacunarity, 2π/3, each octave, from 1.
    last_octave: f64,
}

/// The most a terrain's seed may be. noise-0.9 seeds its octaves `seed`,
/// `seed + 1`, … (up to 32 of them, and the 6 an `Fbm` is first built
/// with), which overflows past this; a larger seed is read as this one.
pub const MAX_SEED: u32 = u32::MAX - (Fbm::<Perlin>::MAX_OCTAVES as u32 - 1);

/// The farthest from 0, on each axis, that any octave's noise is read.
/// noise-0.9 floors a point to an `isize` and unwraps it: measured, Perlin
/// panics at 2^63 on an axis and SuperSimplex, which first skews the point
/// by 0.37 of its coordinates' sum, at 2^62.55 on an axis and 2^62.21 on
/// the diagonal. 2^62 is within both.
const NOISE_BOUND: f64 = 4_611_686_018_427_387_904.0;

/// The seed noise-0.9 is given for `seed`: see [`MAX_SEED`].
pub fn noise_seed(seed: u32) -> u32 {
    seed.min(MAX_SEED)
}

/// Whether a terrain's noise is defined over its whole grid, from its
/// corner to the far one, as `generate_terrain_mesh` reads it.
pub fn noise_covers_grid(resolution: u32, frequency: f32, octaves: usize) -> bool {
    let noise = HeightNoise::new(NoiseType::Flat, 0, octaves, frequency, 1.0, resolution);
    let r = resolution as f32;
    noise.defined(0.0, 0.0) && noise.defined(r, r)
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
        let seed = noise_seed(seed);
        let source = match noise_type {
            NoiseType::Perlin => NoiseSource::Perlin(Fbm::new(seed).set_octaves(octaves)),
            NoiseType::Simplex => NoiseSource::Simplex(Fbm::new(seed).set_octaves(octaves)),
            NoiseType::Flat => NoiseSource::Flat,
        };
        let octaves = octaves.clamp(1, Fbm::<Perlin>::MAX_OCTAVES);
        Self {
            source,
            frequency,
            height_scale,
            half_res: resolution as f32 / 2.0,
            last_octave: Fbm::<Perlin>::DEFAULT_LACUNARITY.powi(octaves as i32 - 1),
        }
    }

    /// Whether the noise is defined at grid point (x, z): each octave's
    /// point within [`NOISE_BOUND`] on both axes, as [`Self::at`] reads it.
    fn defined(&self, x: f32, z: f32) -> bool {
        let within = |n: f32| n.is_finite() && f64::from(n).abs() * self.last_octave < NOISE_BOUND;
        within((x - self.half_res) * self.frequency) && within((z - self.half_res) * self.frequency)
    }

    /// How far from the grid's middle, in cells, the noise is defined.
    fn reach(&self) -> f64 {
        NOISE_BOUND / self.last_octave / f64::from(self.frequency.abs())
    }

    /// The height at grid point (x, z), counted from the terrain's corner
    /// in cells: the noise is scaled by the cell, not the metre.
    fn at(&self, x: f32, z: f32) -> f32 {
        let nx = (x - self.half_res) * self.frequency;
        let nz = (z - self.half_res) * self.frequency;
        let noise_value = match &self.source {
            NoiseSource::Perlin(fbm) => fbm.get([nx as f64, nz as f64]),
            NoiseSource::Simplex(fbm) => fbm.get([nx as f64, nz as f64]),
            NoiseSource::Flat => return 0.0,
        };
        // Map from [-1, 1] to [0, height_scale]
        ((noise_value as f32 + 1.0) / 2.0) * self.height_scale
    }
}

/// The height at every grid point, row by row along x; 0 where the noise
/// is not defined, which `gen_add_terrain` refuses to place.
fn grid_heights(noise: &HeightNoise, resolution: u32) -> Vec<f32> {
    let mut heights = Vec::with_capacity(((resolution + 1) * (resolution + 1)) as usize);
    for z in 0..=resolution {
        for x in 0..=resolution {
            let (x, z) = (x as f32, z as f32);
            heights.push(if noise.defined(x, z) {
                noise.at(x, z)
            } else {
                0.0
            });
        }
    }
    heights
}

/// The grid's vertices, centred on the origin, at `heights`.
fn grid_positions(size: Vec2, resolution: u32, heights: &[f32]) -> Vec<[f32; 3]> {
    let half_size = size / 2.0;
    let step = size / resolution as f32;
    let mut positions = Vec::with_capacity(heights.len());
    for z in 0..=resolution {
        for x in 0..=resolution {
            let x_pos = x as f32 * step.x - half_size.x;
            let z_pos = z as f32 * step.y - half_size.y;
            positions.push([x_pos, heights[(z * (resolution + 1) + x) as usize], z_pos]);
        }
    }
    positions
}

/// The grid's triangles, two per cell, sharing the diagonal from each
/// cell's top right to its bottom left corner.
fn grid_indices(resolution: u32) -> Vec<u32> {
    let mut indices = Vec::with_capacity((resolution * resolution * 6) as usize);
    for z in 0..resolution {
        for x in 0..resolution {
            let tl = z * (resolution + 1) + x;
            let tr = tl + 1;
            let bl = (z + 1) * (resolution + 1) + x;
            let br = bl + 1;
            indices.extend([tl, bl, tr, tr, bl, br]);
        }
    }
    indices
}

/// Marker component to make an entity follow the terrain height.
#[derive(Component, Default, Reflect)]
#[reflect(Component)]
pub struct TerrainFollower;

/// How far above the terrain a follower's origin stands: an NPC's capsule
/// is drawn about its centre, so it stands that high to be on the ground.
/// A follower without one has its origin on the terrain.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct GroundOffset(pub f32);

/// Every terrain follower, with how far above the terrain it stands.
type Followers<'w, 's> = Query<
    'w,
    's,
    (Entity, Option<&'static GroundOffset>),
    (With<TerrainFollower>, Without<Terrain>),
>;

/// Generate terrain mesh from noise parameters, centred on the origin: the
/// terrain's transform places it at `params.position`. A caller that keeps
/// the seed resolves it first ([`TerrainParams::with_seed`]).
pub fn generate_terrain_mesh(params: &TerrainParams) -> Mesh {
    let resolution = params.resolution;
    let seed = params.seed.unwrap_or_else(rand::random::<u32>);
    let noise = HeightNoise::new(
        params.noise_type,
        seed,
        params.noise_octaves,
        params.noise_frequency,
        params.height_scale,
        resolution,
    );
    // Local to the terrain's transform, which holds its position.
    let positions = grid_positions(params.size, resolution, &grid_heights(&noise, resolution));
    let mut uvs = Vec::with_capacity(positions.len());
    for z in 0..=resolution {
        for x in 0..=resolution {
            uvs.push([x as f32 / resolution as f32, z as f32 / resolution as f32]);
        }
    }
    let indices = grid_indices(resolution);
    let mut normals = vec![[0.0, 1.0, 0.0]; positions.len()];
    compute_normals(&positions, &indices, &mut normals);

    // Build mesh
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, default());
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_indices(Indices::U32(indices));

    mesh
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

/// Give every terrain a trimesh collider of the surface its mesh draws,
/// built from its parameters ([`Terrain::surface`]) whenever they are put
/// on it, so physics bodies stand on it once it is placed or respawned
/// without waiting for a mesh file to load. The mesh file's own nodes
/// under a terrain get none
/// (`gltf_mesh_collider_system`), so it has one collider.
#[cfg(feature = "physics")]
pub fn terrain_collider_system(
    mut commands: Commands,
    query: Query<(Entity, &Terrain), Changed<Terrain>>,
) {
    for (entity, terrain) in &query {
        if let Some((vertices, triangles)) = terrain.surface() {
            // The terrain may be despawned by a command queued earlier in
            // the frame (an undo, a delete, a load): then there is nothing
            // to make solid.
            commands
                .entity(entity)
                .try_insert(Collider::trimesh(vertices, triangles));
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

/// Set each follower on the surface of the scene's only terrain, both read
/// where they are in the world now: composed from the transforms up their
/// parents as they stand, not from the last frame's propagation. A follower
/// that carries the terrain (one of its ancestors) does not follow it,
/// since its height would move the terrain under it. A follower's parent
/// is read for its position alone, as the terrain's turn and scale are not
/// read.
pub(crate) fn terrain_follow_system(
    terrains: Query<(Entity, &Terrain)>,
    followers: Followers,
    mut transforms: Query<(&'static mut Transform, Option<&'static ChildOf>)>,
) {
    type Transforms<'w, 's> = Query<'w, 's, (&'static mut Transform, Option<&'static ChildOf>)>;
    // `entity` and its ancestors, the root last (at most 256, should a
    // parent chain loop).
    fn chain(entity: Entity, transforms: &Transforms) -> Vec<Entity> {
        let mut chain = vec![entity];
        while chain.len() < 256
            && let Ok((_, Some(parent))) = transforms.get(chain[chain.len() - 1])
        {
            chain.push(parent.parent());
        }
        chain
    }
    // Where the first of `chain` is in the world, from the transforms up it.
    fn world(chain: &[Entity], transforms: &Transforms) -> GlobalTransform {
        chain.iter().rev().fold(GlobalTransform::IDENTITY, |at, e| {
            match transforms.get(*e) {
                Ok((local, _)) => at.mul_transform(*local),
                Err(_) => at,
            }
        })
    }
    let Ok((terrain_entity, terrain)) = terrains.single() else {
        return;
    };
    let carriers = chain(terrain_entity, &transforms);
    let origin = world(&carriers, &transforms).translation();
    let sampler = terrain.sampler();
    // Parents before their children, so a follower under a follower reads
    // where its parent stands this frame.
    let mut order: Vec<(usize, Entity, f32)> = followers
        .iter()
        .filter(|(f, _)| !carriers.contains(f))
        .map(|(f, offset)| (chain(f, &transforms).len(), f, offset.map_or(0.0, |o| o.0)))
        .collect();
    order.sort_unstable_by_key(|(depth, follower, _)| (*depth, *follower));
    for (_, follower, offset) in order {
        let up = chain(follower, &transforms);
        let parent_at = world(&up[1..], &transforms).translation();
        let Ok((mut transform, _)) = transforms.get_mut(follower) else {
            continue;
        };
        let at = parent_at + transform.translation;
        // One where the terrain has no height stays where it is.
        if let Some(height) = sampler.try_height(at, origin) {
            transform.translation.y = height + offset - parent_at.y;
        }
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

    /// The height of the drawn surface at local (x, z): the triangle of the
    /// mesh's index buffer whose XZ projection holds the point, its three
    /// vertices weighted by their barycentric coordinates.
    fn mesh_height(mesh: &Mesh, x: f32, z: f32) -> f32 {
        let positions = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .and_then(|a| a.as_float3())
            .unwrap();
        let Some(Indices::U32(indices)) = mesh.indices() else {
            panic!("a terrain mesh has u32 indices");
        };
        for tri in indices.chunks(3) {
            let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| positions[i as usize]);
            let det = (b[2] - c[2]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[2] - c[2]);
            if det.abs() < f32::EPSILON {
                continue;
            }
            let wa = ((b[2] - c[2]) * (x - c[0]) + (c[0] - b[0]) * (z - c[2])) / det;
            let wb = ((c[2] - a[2]) * (x - c[0]) + (a[0] - c[0]) * (z - c[2])) / det;
            let wc = 1.0 - wa - wb;
            let inside = -1e-5;
            if wa >= inside && wb >= inside && wc >= inside {
                return wa * a[1] + wb * b[1] + wc * c[1];
            }
        }
        panic!("no triangle holds ({x}, {z})");
    }

    /// A terrain with a side of 0, or one not finite, answers its own
    /// height, never NaN.
    #[test]
    fn a_degenerate_terrain_answers_a_number() {
        for size in [
            Vec2::new(0.0, 10.0),
            Vec2::new(10.0, 0.0),
            Vec2::new(f32::NAN, 10.0),
            Vec2::new(f32::INFINITY, 10.0),
        ] {
            let terrain = Terrain {
                size,
                resolution: 8,
                height_scale: 10.0,
                noise_type: NoiseType::Perlin,
                noise_frequency: 0.02,
                noise_octaves: 4,
                seed: 1,
            };
            let at = Transform::from_xyz(0.0, 3.0, 0.0);
            let h = terrain.sample_height(Vec3::new(1.0, 0.0, 1.0), &at);
            assert!(h.is_finite(), "{size:?}: {h}");
        }
    }

    /// A terrain's vertex heights are the ones the noise has always given
    /// for its settings: these were recorded from the formula that built
    /// a Perlin and a SuperSimplex generator for every terrain and read the
    /// one its type named, so a change to the noise shows here.
    #[test]
    fn the_noise_is_the_heights_it_always_was() {
        // (noise, seed, grid point, the height's bits)
        let recorded = [
            (NoiseType::Perlin, 7, (0, 0), 0x415b_f1eb_u32),
            (NoiseType::Perlin, 7, (3, 5), 0x413d_e45c),
            (NoiseType::Perlin, 7, (16, 16), 0x40b9_6095),
            (NoiseType::Perlin, 7, (9, 2), 0x413f_8926),
            (NoiseType::Perlin, 123_456, (0, 0), 0x40f0_3803),
            (NoiseType::Perlin, 123_456, (3, 5), 0x40b5_960e),
            (NoiseType::Perlin, 123_456, (16, 16), 0x4149_0a1a),
            (NoiseType::Perlin, 123_456, (9, 2), 0x40b5_b5e4),
            (NoiseType::Simplex, 7, (0, 0), 0x4145_0f12),
            (NoiseType::Simplex, 7, (3, 5), 0x4150_3990),
            (NoiseType::Simplex, 7, (16, 16), 0x40a6_780a),
            (NoiseType::Simplex, 7, (9, 2), 0x4138_9bd4),
            (NoiseType::Simplex, 123_456, (0, 0), 0x4130_0297),
            (NoiseType::Simplex, 123_456, (3, 5), 0x40f2_12aa),
            (NoiseType::Simplex, 123_456, (16, 16), 0x4110_79f7),
            (NoiseType::Simplex, 123_456, (9, 2), 0x4105_12f5),
        ];
        for (noise_type, seed, (x, z), bits) in recorded {
            let params = TerrainParams {
                size: Vec2::new(32.0, 32.0),
                resolution: 16,
                height_scale: 20.0,
                noise_type,
                noise_octaves: 4,
                noise_frequency: 0.05,
                seed: Some(seed),
                ..default()
            };
            let mesh = generate_terrain_mesh(&params);
            let positions = mesh
                .attribute(Mesh::ATTRIBUTE_POSITION)
                .and_then(|a| a.as_float3())
                .unwrap();
            let height = positions[(z * 17 + x) as usize][1];
            assert_eq!(
                height.to_bits(),
                bits,
                "{noise_type:?} seed {seed} at ({x}, {z}): {height}, recorded {}",
                f32::from_bits(bits)
            );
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
            // Between them, the triangle of the index buffer that draws the
            // point.
            let step = size / resolution as f32;
            let stride = (positions.len() / 300).max(3);
            for (i, [x, _, z]) in positions.iter().enumerate().step_by(stride) {
                let (x, z) = (
                    x + step.x * (0.25 + (i % 5) as f32 * 0.1),
                    z + step.y * (0.6 - (i % 7) as f32 * 0.07),
                );
                if x > size.x / 2.0 || z > size.y / 2.0 {
                    continue;
                }
                let world = at.translation + Vec3::new(x, 0.0, z);
                let h = terrain.sample_height(world, &at);
                let drawn = mesh_height(&mesh, x, z) + 2.0;
                assert!(
                    (h - drawn).abs() < 1e-3,
                    "{noise_type:?} between vertices at ({x}, {z}): query {h}, drawn {drawn}"
                );
            }
        }
    }

    /// Where noise-0.9 stops, as measured: it floors each octave's point
    /// to an `isize` and unwraps, so Perlin panics at 2^63 on an axis, and
    /// SuperSimplex, which first skews a point by 0.37 of the sum of its
    /// coordinates, at about 2^62.55 on an axis and 2^62.21 on the
    /// diagonal. The terrain keeps every octave within 2^62 on each axis,
    /// which both answer.
    #[test]
    fn the_noise_is_defined_within_its_bound() {
        let perlin = |p: [f64; 2]| {
            std::panic::catch_unwind(|| Fbm::<Perlin>::new(0).set_octaves(1).get(p)).is_ok()
        };
        let simplex = |p: [f64; 2]| {
            std::panic::catch_unwind(|| Fbm::<SuperSimplex>::new(0).set_octaves(1).get(p)).is_ok()
        };
        let edge = NOISE_BOUND;
        for p in [
            [edge, edge],
            [-edge, -edge],
            [edge, -edge],
            [edge, 0.0],
            [0.0, -edge],
        ] {
            assert!(perlin(p) && simplex(p), "{p:?}");
        }
        assert!(!perlin([2f64.powi(63), 0.0]));
        assert!(!simplex([1.2 * edge, 1.2 * edge]));
        assert!(!simplex([1.5 * edge, 0.0]));
        // With every octave, a point is multiplied by the lacunarity, 2π/3,
        // 31 times before the last reads it.
        let last = Fbm::<Perlin>::DEFAULT_LACUNARITY.powi(31);
        let all = |p: [f64; 2]| {
            std::panic::catch_unwind(|| Fbm::<SuperSimplex>::new(0).set_octaves(32).get(p)).is_ok()
        };
        let inner = edge / last;
        assert!(all([inner, inner]) && all([-inner, inner]));
        assert!(!all([1.2 * inner, 1.2 * inner]));
    }

    /// A seed at the top of its range builds a terrain: noise-0.9 adds an
    /// octave's index to the seed, which would overflow.
    #[test]
    fn a_seed_at_the_top_of_its_range_builds() {
        let params = TerrainParams {
            size: Vec2::new(10.0, 10.0),
            resolution: 4,
            noise_octaves: 32,
            seed: Some(u32::MAX),
            ..default()
        };
        assert_eq!(generate_terrain_mesh(&params).count_vertices(), 25);
    }

    /// A terrain answers out to its reach, where its last octave's noise
    /// meets the bound, and not two metres past it: there the noise would
    /// panic.
    #[test]
    fn a_terrain_answers_out_to_its_reach() {
        let terrain = Terrain {
            size: Vec2::new(10.0, 10.0),
            resolution: 10,
            height_scale: 5.0,
            noise_type: NoiseType::Simplex,
            // 32 octaves at this frequency reach the bound about half a
            // kilometre out, where an f32 still holds the metre.
            noise_frequency: 1.0e6,
            noise_octaves: 32,
            seed: 9,
        };
        let sampler = terrain.sampler();
        let reach = sampler.reach().expect("a terrain with noise has a reach");
        // A square terrain's cells are as long on both axes.
        assert_eq!(reach.x, reach.y);
        let reach = reach.x;
        assert!((250.0..1000.0).contains(&reach), "{reach}");
        for (x, z) in [(reach - 2.0, 0.0), (0.0, -(reach - 2.0))] {
            assert!(
                sampler
                    .try_height(Vec3::new(x, 0.0, z), Vec3::ZERO)
                    .is_some(),
                "({x}, {z})"
            );
        }
        for (x, z) in [(reach + 2.0, 0.0), (0.0, -(reach + 2.0)), (f32::NAN, 0.0)] {
            assert!(
                sampler
                    .try_height(Vec3::new(x, 0.0, z), Vec3::ZERO)
                    .is_none(),
                "({x}, {z})"
            );
        }
    }

    /// The reach is each axis's own, and 0 rather than less when not even
    /// the terrain's middle is defined.
    #[test]
    fn the_reach_is_per_axis_and_never_negative() {
        let long = Terrain {
            size: Vec2::new(10.0, 1000.0),
            resolution: 10,
            height_scale: 5.0,
            noise_type: NoiseType::Simplex,
            noise_frequency: 1.0e6,
            noise_octaves: 32,
            seed: 9,
        };
        let sampler = long.sampler();
        let reach = sampler.reach().unwrap();
        // Its cells are 1 m along x and 100 m along z.
        assert!((reach.y / reach.x - 100.0).abs() < 1e-3, "{reach}");
        let far = Vec3::new(0.0, 0.0, reach.x * 50.0);
        assert!(sampler.try_height(far, Vec3::ZERO).is_some(), "{reach}");
        let undefined = Terrain {
            noise_frequency: 3.0e9,
            ..long
        };
        assert_eq!(undefined.sampler().reach(), Some(Vec2::ZERO));
    }
}
