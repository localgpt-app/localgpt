//! MCP tool handlers for P3: Terrain & Landscape System.

use anyhow::Result;
use async_trait::async_trait;
use bevy::prelude::*;
use serde_json::{Value, json};
use std::sync::Arc;

use crate::gen3d::GenBridge;
use crate::gen3d::commands::*;
use crate::terrain;
use localgpt_world_agent::mcp::{Tool, ToolSchema};

// ---------------------------------------------------------------------------
// gen_add_terrain
// ---------------------------------------------------------------------------

pub struct GenAddTerrainTool {
    bridge: Arc<GenBridge>,
}

impl GenAddTerrainTool {
    pub fn new(bridge: Arc<GenBridge>) -> Self {
        Self { bridge }
    }
}

#[async_trait]
impl Tool for GenAddTerrainTool {
    fn name(&self) -> &str {
        "gen_add_terrain"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "gen_add_terrain".to_string(),
            description: "Generate procedural terrain from noise, with a collision mesh of its \
                          surface that undo and redo keep (a terrain loaded from a folder \
                          collides through what it draws: its mesh file, or a flat one's \
                          plane, whose box covers it to its edges). \
                          A terrain with heights is stored as a mesh file, which undo, redo and \
                          saves keep; a flat one is a plane, or a mesh file when a side is over \
                          400 m (wider than the format lets a plane be), which the answer says. \
                          Its resolution is cells per side, from 1 to 512 (513 vertices, a mesh \
                          file of about 15 MB)."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "size": {
                        "type": "array",
                        "items": { "type": "number" },
                        "default": [100, 100],
                        "description": "Terrain size in meters [x, z]"
                    },
                    "resolution": {
                        "type": "integer",
                        "default": 128,
                        "minimum": 1,
                        "description": "Cells per side, from 1 to 512 (513 vertices): a larger value is placed at 512 and 0 at 1"
                    },
                    "height_scale": {
                        "type": "number",
                        "default": 20.0,
                        "description": "Maximum height in meters"
                    },
                    "noise_type": {
                        "type": "string",
                        "enum": ["perlin", "simplex", "flat"],
                        "default": "perlin",
                        "description": "Noise algorithm"
                    },
                    "noise_octaves": {
                        "type": "integer",
                        "default": 4,
                        "description": "Number of noise octaves"
                    },
                    "noise_frequency": {
                        "type": "number",
                        "default": 0.02,
                        "description": "Noise frequency"
                    },
                    "seed": {
                        "type": "integer",
                        "description": "Random seed (optional)"
                    },
                    "material": {
                        "type": "string",
                        "enum": ["grass", "sand", "snow", "rock", "custom"],
                        "default": "grass",
                        "description": "Material preset"
                    },
                    "position": {
                        "type": "array",
                        "items": { "type": "number" },
                        "default": [0, 0, 0],
                        "description": "World position [x, y, z]"
                    }
                },
                "required": []
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args: Value = serde_json::from_str(arguments)?;

        let size = args["size"]
            .as_array()
            .map(|a| {
                Vec2::new(
                    a[0].as_f64().unwrap_or(100.0) as f32,
                    a[1].as_f64().unwrap_or(100.0) as f32,
                )
            })
            .unwrap_or(Vec2::splat(100.0));

        let position = args["position"]
            .as_array()
            .map(|a| {
                Vec3::new(
                    a[0].as_f64().unwrap_or(0.0) as f32,
                    a[1].as_f64().unwrap_or(0.0) as f32,
                    a[2].as_f64().unwrap_or(0.0) as f32,
                )
            })
            .unwrap_or(Vec3::ZERO);

        let noise_type = match args["noise_type"].as_str().unwrap_or("perlin") {
            "simplex" => terrain::NoiseType::Simplex,
            "flat" => terrain::NoiseType::Flat,
            _ => terrain::NoiseType::Perlin,
        };

        let material = match args["material"].as_str().unwrap_or("grass") {
            "sand" => terrain::TerrainMaterial::Sand,
            "snow" => terrain::TerrainMaterial::Snow,
            "rock" => terrain::TerrainMaterial::Rock,
            "custom" => terrain::TerrainMaterial::Custom,
            _ => terrain::TerrainMaterial::Grass,
        };

        let params = terrain::TerrainParams {
            size,
            resolution: args["resolution"].as_u64().unwrap_or(128) as u32,
            height_scale: args["height_scale"].as_f64().unwrap_or(20.0) as f32,
            noise_type,
            noise_octaves: args["noise_octaves"].as_u64().unwrap_or(4) as usize,
            noise_frequency: args["noise_frequency"].as_f64().unwrap_or(0.02) as f32,
            // Clamped from the number as given, so a seed past a u32 does
            // not wrap.
            seed: args["seed"]
                .as_u64()
                .map(|v| v.min(u64::from(terrain::MAX_SEED)) as u32),
            material,
            position,
        };

        let asked = params.resolution;
        let asked_seed = args["seed"].as_u64();
        let wide_flat = matches!(params.noise_type, terrain::NoiseType::Flat)
            && !crate::gen3d::plugin::fits_plane(size);
        let cmd = GenCommand::AddTerrain(params);
        let response = self.bridge.send(cmd).await?;
        match response {
            GenResponse::Spawned { name, .. } => {
                let mut answer = format!("Terrain '{name}' created");
                if asked > terrain::MAX_RESOLUTION {
                    answer.push_str(&format!(
                        " at resolution {}, the most a terrain is placed with ({asked} was \
                         asked for)",
                        terrain::MAX_RESOLUTION
                    ));
                } else if asked == 0 {
                    answer.push_str(
                        " at resolution 1, the least a terrain is placed with (0 was asked for)",
                    );
                }
                if let Some(seed) = asked_seed.filter(|s| *s > u64::from(terrain::MAX_SEED)) {
                    answer.push_str(&format!(
                        ", with seed {}: a seed is clamped to {} at most, the highest the \
                         noise builds all its octaves from ({seed} was asked for)",
                        terrain::MAX_SEED,
                        terrain::MAX_SEED
                    ));
                }
                if wide_flat {
                    answer.push_str(
                        ", as a mesh file: a side over 400 m is wider than the format lets a \
                         plane be",
                    );
                }
                Ok(answer)
            }
            GenResponse::Error { message } => Err(anyhow::anyhow!("{}", message)),
            _ => Ok("Terrain created successfully".to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// gen_add_water
// ---------------------------------------------------------------------------

pub struct GenAddWaterTool {
    bridge: Arc<GenBridge>,
}

impl GenAddWaterTool {
    pub fn new(bridge: Arc<GenBridge>) -> Self {
        Self { bridge }
    }
}

#[async_trait]
impl Tool for GenAddWaterTool {
    fn name(&self) -> &str {
        "gen_add_water"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "gen_add_water".to_string(),
            description: "Create a transparent water plane at a specified height. Its waves are \
                two bob behaviors on the plane, so undo, redo and a saved world keep them. \
                Water with a side over 400 m, wider than the format lets a plane be, is placed \
                as a mesh file instead, and the answer says so, as it does for an opacity \
                outside 0 to 1, which is placed at the nearest end."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "height": {
                        "type": "number",
                        "default": 0.0,
                        "description": "Water plane Y height"
                    },
                    "size": {
                        "type": "array",
                        "items": { "type": "number" },
                        "default": [100, 100],
                        "description": "Water plane size [x, z]"
                    },
                    "color": {
                        "type": "string",
                        "default": "#2389da",
                        "description": "Water color (hex)"
                    },
                    "opacity": {
                        "type": "number",
                        "default": 0.7,
                        "description": "Transparency (0-1)"
                    },
                    "wave_speed": {
                        "type": "number",
                        "default": 1.0,
                        "description": "Wave animation speed"
                    },
                    "wave_height": {
                        "type": "number",
                        "default": 0.3,
                        "description": "Wave height amplitude"
                    },
                    "position": {
                        "type": "array",
                        "items": { "type": "number" },
                        "description": "Center position [x, y, z]; the plane is at `height`, so y is not used"
                    }
                },
                "required": []
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args: Value = serde_json::from_str(arguments)?;

        let size = args["size"]
            .as_array()
            .map(|a| {
                Vec2::new(
                    a[0].as_f64().unwrap_or(100.0) as f32,
                    a[1].as_f64().unwrap_or(100.0) as f32,
                )
            })
            .unwrap_or(Vec2::splat(100.0));

        let position = args["position"].as_array().map(|a| {
            Vec3::new(
                a[0].as_f64().unwrap_or(0.0) as f32,
                a[1].as_f64().unwrap_or(0.0) as f32,
                a[2].as_f64().unwrap_or(0.0) as f32,
            )
        });

        let params = terrain::WaterParams {
            height: args["height"].as_f64().unwrap_or(0.0) as f32,
            size,
            color: args["color"].as_str().unwrap_or("#2389da").to_string(),
            opacity: args["opacity"].as_f64().unwrap_or(0.7) as f32,
            wave_speed: args["wave_speed"].as_f64().unwrap_or(1.0) as f32,
            wave_height: args["wave_height"].as_f64().unwrap_or(0.3) as f32,
            position,
        };

        let opacity = params.opacity;
        let cmd = GenCommand::AddWater(params);
        let response = self.bridge.send(cmd).await?;
        match response {
            GenResponse::Spawned { name, .. } => Ok(water_answer(&name, size, opacity)),
            GenResponse::Error { message } => Err(anyhow::anyhow!("{}", message)),
            _ => Ok("Water plane created successfully".to_string()),
        }
    }
}

/// `gen_add_water`'s answer for water `name` placed at `size` with the
/// `opacity` asked for.
fn water_answer(name: &str, size: Vec2, opacity: f32) -> String {
    let mut answer = format!("Water '{name}' created");
    if !crate::gen3d::plugin::fits_plane(size) {
        answer.push_str(
            " as a mesh file: a side over 400 m is wider than the format lets a plane be",
        );
    }
    if !(0.0..=1.0).contains(&opacity) {
        answer.push_str(&format!(
            "; opacity {opacity} is kept as {}",
            opacity.clamp(0.0, 1.0)
        ));
    }
    answer
}

// ---------------------------------------------------------------------------
// gen_add_path
// ---------------------------------------------------------------------------

pub struct GenAddPathTool {
    bridge: Arc<GenBridge>,
}

impl GenAddPathTool {
    pub fn new(bridge: Arc<GenBridge>) -> Self {
        Self { bridge }
    }
}

#[async_trait]
impl Tool for GenAddPathTool {
    fn name(&self) -> &str {
        "gen_add_path"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "gen_add_path".to_string(),
            description: "Create a walkable path between waypoints with terrain-conforming mesh."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "points": {
                        "type": "array",
                        "items": {
                            "type": "array",
                            "items": { "type": "number" }
                        },
                        "description": "Waypoints [[x,y,z], ...]"
                    },
                    "width": {
                        "type": "number",
                        "default": 2.0,
                        "description": "Path width in meters"
                    },
                    "material": {
                        "type": "string",
                        "enum": ["stone", "dirt", "wood", "cobblestone", "custom"],
                        "default": "stone",
                        "description": "Path material"
                    },
                    "curved": {
                        "type": "boolean",
                        "default": true,
                        "description": "Use smooth curves between points"
                    },
                    "raised": {
                        "type": "number",
                        "default": 0.02,
                        "description": "Height above terrain"
                    },
                    "border": {
                        "type": "boolean",
                        "default": false,
                        "description": "Add stone border edges"
                    }
                },
                "required": ["points"]
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args: Value = serde_json::from_str(arguments)?;

        let points: Vec<Vec3> = args["points"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("points is required"))?
            .iter()
            .filter_map(|p| {
                p.as_array().map(|a| {
                    Vec3::new(
                        a[0].as_f64().unwrap_or(0.0) as f32,
                        a[1].as_f64().unwrap_or(0.0) as f32,
                        a[2].as_f64().unwrap_or(0.0) as f32,
                    )
                })
            })
            .collect();

        let material = match args["material"].as_str().unwrap_or("stone") {
            "dirt" => terrain::PathMaterial::Dirt,
            "wood" => terrain::PathMaterial::Wood,
            "cobblestone" => terrain::PathMaterial::Cobblestone,
            "custom" => terrain::PathMaterial::Custom,
            _ => terrain::PathMaterial::Stone,
        };

        let params = terrain::PathParams {
            points,
            width: args["width"].as_f64().unwrap_or(2.0) as f32,
            material,
            curved: args["curved"].as_bool().unwrap_or(true),
            raised: args["raised"].as_f64().unwrap_or(0.02) as f32,
            border: args["border"].as_bool().unwrap_or(false),
        };

        let cmd = GenCommand::AddPath(params);
        let response = self.bridge.send(cmd).await?;
        match response {
            GenResponse::Spawned { name, .. } => Ok(format!("Path '{}' created", name)),
            GenResponse::Error { message } => Err(anyhow::anyhow!("{}", message)),
            _ => Ok("Path created successfully".to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// gen_add_foliage
// ---------------------------------------------------------------------------

pub struct GenAddFoliageTool {
    bridge: Arc<GenBridge>,
}

impl GenAddFoliageTool {
    pub fn new(bridge: Arc<GenBridge>) -> Self {
        Self { bridge }
    }
}

#[async_trait]
impl Tool for GenAddFoliageTool {
    fn name(&self) -> &str {
        "gen_add_foliage"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "gen_add_foliage".to_string(),
            description: "Scatter vegetation (trees, bushes, grass, flowers, rocks) across terrain using Poisson disk sampling. The patch is one mesh file whose instances are its nodes, so gen_undo and gen_redo keep the patch and all its instances, as a save does.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "foliage_type": {
                        "type": "string",
                        "enum": ["tree", "bush", "grass", "flower", "rock"],
                        "default": "tree",
                        "description": "Type of foliage"
                    },
                    "center": {
                        "type": "array",
                        "items": { "type": "number" },
                        "default": [0, 0, 0],
                        "description": "Center of placement area [x, y, z]"
                    },
                    "radius": {
                        "type": "number",
                        "default": 30.0,
                        "description": "Placement area radius"
                    },
                    "density": {
                        "type": "number",
                        "default": 0.5,
                        "description": "Density (0-1, items per area)"
                    },
                    "scale_range": {
                        "type": "array",
                        "items": { "type": "number" },
                        "default": [0.8, 1.2],
                        "description": "Random scale range [min, max]"
                    },
                    "seed": {
                        "type": "integer",
                        "description": "Random seed"
                    },
                    "avoid_paths": {
                        "type": "boolean",
                        "default": true,
                        "description": "Avoid placing on paths"
                    },
                    "avoid_water": {
                        "type": "boolean",
                        "default": true,
                        "description": "Avoid placing in water"
                    },
                    "max_slope": {
                        "type": "number",
                        "default": 30.0,
                        "description": "Maximum terrain slope (degrees)"
                    }
                },
                "required": ["foliage_type"]
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args: Value = serde_json::from_str(arguments)?;

        let foliage_type = match args["foliage_type"].as_str().unwrap_or("tree") {
            "bush" => terrain::FoliageType::Bush,
            "grass" => terrain::FoliageType::Grass,
            "flower" => terrain::FoliageType::Flower,
            "rock" => terrain::FoliageType::Rock,
            _ => terrain::FoliageType::Tree,
        };

        let center = args["center"]
            .as_array()
            .map(|a| {
                Vec3::new(
                    a[0].as_f64().unwrap_or(0.0) as f32,
                    a[1].as_f64().unwrap_or(0.0) as f32,
                    a[2].as_f64().unwrap_or(0.0) as f32,
                )
            })
            .unwrap_or(Vec3::ZERO);

        let scale_range = args["scale_range"]
            .as_array()
            .map(|a| {
                Vec2::new(
                    a[0].as_f64().unwrap_or(0.8) as f32,
                    a[1].as_f64().unwrap_or(1.2) as f32,
                )
            })
            .unwrap_or(Vec2::new(0.8, 1.2));

        let params = terrain::FoliageParams {
            foliage_type,
            area: terrain::FoliageArea {
                center,
                radius: args["radius"].as_f64().unwrap_or(30.0) as f32,
            },
            density: args["density"].as_f64().unwrap_or(0.5) as f32,
            scale_range,
            seed: args["seed"].as_u64(),
            avoid_paths: args["avoid_paths"].as_bool().unwrap_or(true),
            avoid_water: args["avoid_water"].as_bool().unwrap_or(true),
            max_slope: args["max_slope"].as_f64().unwrap_or(30.0) as f32,
        };

        let cmd = GenCommand::AddFoliage(params);
        let response = self.bridge.send(cmd).await?;
        match response {
            GenResponse::FoliageSpawned {
                name, instances, ..
            } => Ok(format!(
                "Foliage '{name}' created with {instances} instances"
            )),
            GenResponse::Error { message } => Err(anyhow::anyhow!("{}", message)),
            _ => Ok("Foliage scattered successfully".to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// gen_set_sky
// ---------------------------------------------------------------------------

pub struct GenSetSkyTool {
    bridge: Arc<GenBridge>,
}

impl GenSetSkyTool {
    pub fn new(bridge: Arc<GenBridge>) -> Self {
        Self { bridge }
    }
}

#[async_trait]
impl Tool for GenSetSkyTool {
    fn name(&self) -> &str {
        "gen_set_sky"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "gen_set_sky".to_string(),
            description: "Set the sky: the scene's sun, the ambient light and the fog, each only when the call names it. The sun is the scene's own: the lowest-id directional light with no parent, shape or mesh file; in a scene with none, a call that gives a preset other than custom, or a sun value, adds a directional light named 'sun' (or 'sun_2' and so on when that name is taken), with the preset's values, or day's where the call gives no preset, for what it does not give. A preset sets all three, each replaced by a value given here; without a preset (or with custom) only the values given change, and a part the call gives nothing for is left exactly as it was. One undo takes the call back. The fog is drawn on the cameras and is not saved with the world.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "preset": {
                        "type": "string",
                        "enum": ["day", "sunset", "night", "overcast", "custom"],
                        "description": "Sky preset: sets the sun's angles and brightness, the ambient light and the fog to its values, whatever the scene held. Leave it out, or give custom (which has no values of its own), to change only the values given here."
                    },
                    "sun_altitude": {
                        "type": "number",
                        "description": "Sun angle above the horizon in degrees, from -90 to 90 (90 overhead, negative under the horizon); at 0 or below the sun is down and gives no light. Given without the azimuth and with no preset, the azimuth is read from the way the sun shines now"
                    },
                    "sun_azimuth": {
                        "type": "number",
                        "description": "Sun compass direction in degrees, clockwise seen from above: 0 = north (−Z), 90 = east (+X). Given without the altitude and with no preset, the altitude is read from the way the sun shines now, and the brightness stays as it is"
                    },
                    "sun_intensity": {
                        "type": "number",
                        "description": "Sun brightness, 0 or more: 1 is 10 000 lux (day's sun is 1, sunset's 0.8). Not given, with no preset, the sun keeps its own lux"
                    },
                    "ambient_color": {
                        "type": "string",
                        "description": "Ambient light color (hex, like #ffcc88)"
                    },
                    "ambient_intensity": {
                        "type": "number",
                        "description": "Ambient light brightness, 0 or more: 1 is 1000 in the unit gen_set_environment takes (day's 0.3 is 300)"
                    },
                    "fog_enabled": {
                        "type": "boolean",
                        "description": "Enable distance fog (default: the preset's, sunset and overcast having fog; with no preset, as it is now)"
                    },
                    "fog_color": {
                        "type": "string",
                        "description": "Fog color (hex; default: the preset's, else as it is now)"
                    },
                    "fog_start": {
                        "type": "number",
                        "description": "Fog start distance (default: the preset's, else as it is now)"
                    },
                    "fog_end": {
                        "type": "number",
                        "description": "Fog end distance (default: the preset's, else as it is now)"
                    }
                },
                "required": []
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args: Value = serde_json::from_str(arguments)?;

        // No preset changes only the values given; `custom` says the same.
        let preset = match args["preset"].as_str() {
            None => None,
            Some("day") => Some(terrain::SkyPreset::Day),
            Some("sunset") => Some(terrain::SkyPreset::Sunset),
            Some("night") => Some(terrain::SkyPreset::Night),
            Some("overcast") => Some(terrain::SkyPreset::Overcast),
            Some("custom") => Some(terrain::SkyPreset::Custom),
            Some(other) => anyhow::bail!(
                "unknown sky preset '{other}': day, sunset, night, overcast or custom"
            ),
        };

        let params = terrain::SkyParams {
            preset,
            sun_altitude: args["sun_altitude"].as_f64().map(|v| v as f32),
            sun_azimuth: args["sun_azimuth"].as_f64().map(|v| v as f32),
            sun_intensity: args["sun_intensity"].as_f64().map(|v| v as f32),
            ambient_color: args["ambient_color"].as_str().map(|s| s.to_string()),
            ambient_intensity: args["ambient_intensity"].as_f64().map(|v| v as f32),
            fog_enabled: args["fog_enabled"].as_bool(),
            fog_color: args["fog_color"].as_str().map(|s| s.to_string()),
            fog_start: args["fog_start"].as_f64().map(|v| v as f32),
            fog_end: args["fog_end"].as_f64().map(|v| v as f32),
        };
        // A number the sun or the ambient cannot hold is refused with why,
        // and nothing is sent.
        if let Some(why) = params.refusal() {
            anyhow::bail!("{why}");
        }

        let cmd = GenCommand::SetSky(params);
        let response = self.bridge.send(cmd).await?;
        match response {
            GenResponse::SkySet { sun, ambient, fog } => Ok(sky_answer(sun.as_ref(), ambient, fog)),
            GenResponse::Error { message } => Err(anyhow::anyhow!("{}", message)),
            _ => Ok("Sky configured successfully".to_string()),
        }
    }
}

/// What the sky tool tells its caller, a sentence for each part of the sky:
/// the light it drove or added, by name and id, with its brightness in lux,
/// why a sun gives no light when it gives none, and that one under the
/// horizon still shines when it does; the ambient brightness, in the unit
/// `gen_set_environment` takes; whether fog is drawn, which is Gen's own
/// and not saved with the world; or that a part was left as it was, the
/// call naming nothing of it.
fn sky_answer(sun: Option<&SunEdit>, ambient: Option<f32>, fog: Option<bool>) -> String {
    if sun.is_none() && ambient.is_none() && fog.is_none() {
        return "Nothing was asked for, so nothing changed: give a preset, or a sun, ambient or fog value.".to_string();
    }
    let mut parts = vec![match sun {
        Some(sun) if sun.added => format!(
            "The scene had no sun, so a directional light named '{}' (id {}) was added at {} lux; one undo removes it.",
            sun.name, sun.id, sun.lux_after
        ),
        Some(sun) => format!(
            "Drove the scene's sun '{}' (id {}): {} → {} lux.",
            sun.name, sun.id, sun.lux_before, sun.lux_after
        ),
        None => "The sun was left as it was.".to_string(),
    }];
    if let Some(sun) = sun {
        if sun.lux_after == 0.0 && !sun.above_horizon {
            parts.push("The sun is down (at or below the horizon), so it gives no light.".into());
        } else if sun.lux_after == 0.0 {
            parts.push(
                "The sun is up but gives no light: give sun_intensity (1 is 10 000 lux), or a preset, to light it."
                    .into(),
            );
        } else if !sun.above_horizon {
            parts.push(
                "The sun shines from under the horizon: an azimuth alone leaves its brightness as it was, and a sun_altitude or sun_intensity applies the horizon."
                    .into(),
            );
        }
    }
    parts.push(match ambient {
        Some(brightness) => format!(
            "Ambient light {brightness} (the brightness gen_set_environment takes; ambient_intensity 1 is 1000)."
        ),
        None => "The ambient light was left as it was.".to_string(),
    });
    parts.push(
        match fog {
            Some(true) => "Fog is drawn on the cameras, but it is not saved with the world.",
            Some(false) => "No fog.",
            None => "The fog was left as it was.",
        }
        .to_string(),
    );
    format!("Sky set. {}", parts.join(" "))
}

// ---------------------------------------------------------------------------
// gen_query_terrain_height
// ---------------------------------------------------------------------------

pub struct GenQueryTerrainHeightTool {
    bridge: Arc<GenBridge>,
}

impl GenQueryTerrainHeightTool {
    pub fn new(bridge: Arc<GenBridge>) -> Self {
        Self { bridge }
    }
}

#[async_trait]
impl Tool for GenQueryTerrainHeightTool {
    fn name(&self) -> &str {
        "gen_query_terrain_height"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema {
            name: "gen_query_terrain_height".to_string(),
            description: "Query terrain height at one or more (x, z) coordinates. Returns the world Y of the surface the terrain's mesh draws at each point, read unturned and unscaled, for placing entities on it. With several terrains, a point samples the latest one whose area holds it; a point outside every terrain gets the latest terrain's surface continued beyond its edge. A terrain loaded from a folder is not seen: only one placed since. A point that is not two numbers, whose coordinates are not finite, or that lies beyond where the terrain's noise is defined, is left out of `heights` and listed under `refused` with why.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "points": {
                        "type": "array",
                        "items": {
                            "type": "array",
                            "items": { "type": "number" },
                            "minItems": 2,
                            "maxItems": 2
                        },
                        "description": "Array of [x, z] coordinates to query"
                    },
                    "x": {
                        "type": "number",
                        "description": "Single point X coordinate (shortcut for one point)"
                    },
                    "z": {
                        "type": "number",
                        "description": "Single point Z coordinate (shortcut for one point)"
                    }
                },
                "required": []
            }),
        }
    }

    async fn execute(&self, arguments: &str) -> Result<String> {
        let args: Value = serde_json::from_str(arguments)?;

        let mut points: Vec<[f32; 2]> = Vec::new();
        // Points that are not two numbers, each with why.
        let mut malformed: Vec<String> = Vec::new();

        // Support batch: {"points": [[x,z], [x,z], ...]}
        if let Some(pts) = args["points"].as_array() {
            for p in pts {
                match p.as_array().map(|a| a.as_slice()) {
                    Some([x, z]) if x.is_number() && z.is_number() => points.push([
                        x.as_f64().unwrap_or_default() as f32,
                        z.as_f64().unwrap_or_default() as f32,
                    ]),
                    _ => malformed.push(format!("{p}: not two numbers [x, z]")),
                }
            }
        }

        // Support single: {"x": 10, "z": 20}
        if points.is_empty()
            && let (Some(x), Some(z)) = (args["x"].as_f64(), args["z"].as_f64())
        {
            points.push([x as f32, z as f32]);
        }

        if points.is_empty() {
            if !malformed.is_empty() {
                return Ok(serde_json::to_string_pretty(
                    &json!({"heights": [], "refused": malformed}),
                )?);
            }
            return Err(anyhow::anyhow!(
                "Provide either 'points' array or 'x'+'z' for a single query"
            ));
        }

        let cmd = GenCommand::QueryTerrainHeight { points };
        let response = self.bridge.send(cmd).await?;
        match response {
            GenResponse::TerrainHeights {
                heights,
                mut refused,
            } => {
                refused.splice(0..0, malformed);
                let results: Vec<Value> = heights
                    .iter()
                    .map(|[x, y, z]| json!({"x": *x, "y": *y, "z": *z}))
                    .collect();
                let mut answer = json!({"heights": results});
                if !refused.is_empty() {
                    answer["refused"] = json!(refused);
                }
                Ok(serde_json::to_string_pretty(&answer)?)
            }
            GenResponse::Error { message } => Err(anyhow::anyhow!("{}", message)),
            _ => Ok("Unexpected response".to_string()),
        }
    }
}

/// Create all P3 terrain tools.
pub fn create_terrain_tools(bridge: Arc<GenBridge>) -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(GenAddTerrainTool::new(bridge.clone())),
        Box::new(GenAddWaterTool::new(bridge.clone())),
        Box::new(GenAddPathTool::new(bridge.clone())),
        Box::new(GenAddFoliageTool::new(bridge.clone())),
        Box::new(GenSetSkyTool::new(bridge.clone())),
        Box::new(GenQueryTerrainHeightTool::new(bridge)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An opacity outside 0..1 is placed clamped, and the answer says so,
    /// for a plane and for a mesh file alike.
    #[test]
    fn a_clamped_water_opacity_is_named_in_the_answer() {
        for size in [Vec2::splat(50.0), Vec2::new(500.0, 50.0)] {
            let answer = water_answer("Water", size, 1.5);
            assert!(answer.contains("opacity 1.5"), "{answer}");
            assert!(!water_answer("Water", size, 0.7).contains("opacity"));
        }
    }

    /// Bevy's side for a tool test: answers every height query with each
    /// point at height 1, and every terrain with its name, keeping what it
    /// was sent.
    fn stand_in() -> (
        Arc<GenBridge>,
        std::sync::Arc<std::sync::Mutex<Vec<GenCommand>>>,
    ) {
        let (bridge, mut channels) = crate::gen3d::create_gen_channels();
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let keep = sent.clone();
        tokio::spawn(async move {
            while let Some(cmd) = channels.cmd_rx.recv().await {
                let answer = match &cmd {
                    GenCommand::QueryTerrainHeight { points } => GenResponse::TerrainHeights {
                        heights: points.iter().map(|[x, z]| [*x, 1.0, *z]).collect(),
                        refused: Vec::new(),
                    },
                    _ => GenResponse::Spawned {
                        name: "Terrain".into(),
                        entity_id: 1,
                    },
                };
                keep.lock().unwrap().push(cmd);
                let _ = channels.resp_tx.send(answer);
            }
        });
        (bridge, sent)
    }

    /// A point that is not two numbers is refused, with why, and the others
    /// are answered; one alone answers nothing rather than failing.
    #[tokio::test]
    async fn the_height_query_tool_refuses_a_point_that_is_not_two_numbers() {
        let (bridge, _) = stand_in();
        let tool = GenQueryTerrainHeightTool::new(bridge);
        let out: Value = serde_json::from_str(
            &tool
                .execute(r#"{"points": [[3], [1, 2], [4, "a"], [5, 6, 7]]}"#)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(out["heights"].as_array().unwrap().len(), 1, "{out}");
        let refused = out["refused"].as_array().unwrap();
        assert_eq!(refused.len(), 3, "{out}");
        assert!(
            refused[0].as_str().unwrap().contains("two numbers"),
            "{out}"
        );
        let out: Value =
            serde_json::from_str(&tool.execute(r#"{"points": [[3]]}"#).await.unwrap()).unwrap();
        assert_eq!(out["heights"].as_array().unwrap().len(), 0, "{out}");
        assert_eq!(out["refused"].as_array().unwrap().len(), 1, "{out}");
    }

    /// A seed past a u32 is clamped, not wrapped, and the answer names it
    /// as it was asked for.
    #[tokio::test]
    async fn a_seed_past_a_u32_is_clamped_as_asked() {
        let (bridge, sent) = stand_in();
        let tool = GenAddTerrainTool::new(bridge);
        let asked = u64::from(u32::MAX) + 5;
        let answer = tool
            .execute(&format!(r#"{{"size": [10, 10], "seed": {asked}}}"#))
            .await
            .unwrap();
        assert!(
            answer.contains(&format!("({asked} was asked for)")),
            "{answer}"
        );
        let seed = match &sent.lock().unwrap()[0] {
            GenCommand::AddTerrain(p) => p.seed,
            other => panic!("{other:?}"),
        };
        assert_eq!(seed, Some(terrain::MAX_SEED));
    }

    /// The fog the handler asks for from what the tool sent, over none
    /// asked for yet, by the same function.
    async fn sky_from(args: &str) -> terrain::SkyFog {
        let (bridge, sent) = stand_in();
        GenSetSkyTool::new(bridge).execute(args).await.unwrap();
        match &sent.lock().unwrap()[0] {
            GenCommand::SetSky(p) => terrain::SkyFog::default().asked(p),
            other => panic!("{other:?}"),
        }
    }

    fn sun_edit(added: bool, lux_before: f32, lux_after: f32, above_horizon: bool) -> SunEdit {
        SunEdit {
            name: if added { "sun" } else { "main_light" }.into(),
            id: if added { 7 } else { 3 },
            added,
            lux_before,
            lux_after,
            above_horizon,
        }
    }

    /// The answer names the light the sky drove or added and its
    /// brightness in lux, gives the ambient brightness in the unit
    /// `gen_set_environment` takes, says the fog is not saved, and says
    /// which parts the call left as they were.
    #[test]
    fn the_sky_answer_names_the_sun_and_what_is_not_saved() {
        let text = sky_answer(
            Some(&sun_edit(false, 10_000.0, 8_000.0, true)),
            Some(50.0),
            Some(false),
        );
        assert!(
            text.contains("'main_light' (id 3): 10000 → 8000 lux"),
            "{text}"
        );
        assert!(
            text.contains("Ambient light 50 (the brightness gen_set_environment takes; ambient_intensity 1 is 1000)"),
            "{text}"
        );
        assert!(text.contains("No fog."), "{text}");
        assert!(!text.contains("gives no light"), "{text}");
        let text = sky_answer(
            Some(&sun_edit(true, 0.0, 8_000.0, true)),
            Some(400.0),
            Some(true),
        );
        assert!(
            text.contains("named 'sun' (id 7) was added at 8000 lux"),
            "{text}"
        );
        assert!(text.contains("one undo removes it"), "{text}");
        assert!(text.contains("not saved"), "{text}");

        let text = sky_answer(None, None, Some(true));
        assert!(text.contains("The sun was left as it was."), "{text}");
        assert!(
            text.contains("The ambient light was left as it was."),
            "{text}"
        );
        assert!(!text.contains("Drove") && !text.contains("added"), "{text}");
        let text = sky_answer(None, Some(300.0), None);
        assert!(text.contains("The fog was left as it was."), "{text}");
        let text = sky_answer(None, None, None);
        assert!(text.starts_with("Nothing was asked for"), "{text}");
    }

    /// A sun the call leaves dark says why: one at or below the horizon is
    /// down; one above it at 0 lux is up but unlit, and the answer says
    /// what lights it. One under the horizon that still has its lux, which
    /// an azimuth alone leaves, is said to shine from there, never to give
    /// no light.
    #[test]
    fn the_sky_answer_says_why_a_sun_gives_no_light() {
        let text = sky_answer(Some(&sun_edit(false, 0.0, 0.0, true)), None, None);
        assert!(
            text.contains("The sun is up but gives no light: give sun_intensity (1 is 10 000 lux), or a preset, to light it."),
            "{text}"
        );
        assert!(!text.contains("under the horizon"), "{text}");
        let text = sky_answer(Some(&sun_edit(false, 10_000.0, 0.0, false)), None, None);
        assert!(
            text.contains("The sun is down (at or below the horizon), so it gives no light."),
            "{text}"
        );
        assert!(!text.contains("is up"), "{text}");
        let text = sky_answer(Some(&sun_edit(false, 9_000.0, 9_000.0, false)), None, None);
        assert!(
            text.contains("The sun shines from under the horizon: an azimuth alone leaves its brightness as it was, and a sun_altitude or sun_intensity applies the horizon."),
            "{text}"
        );
        assert!(!text.contains("gives no light"), "{text}");
    }

    /// The units an agent reads back are the ones it sends: the tool's
    /// descriptions state the scale of both brightnesses.
    #[tokio::test]
    async fn the_sky_tool_states_its_units() {
        let schema = GenSetSkyTool::new(stand_in().0).schema();
        let described = |name: &str| {
            schema.parameters["properties"][name]["description"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert!(
            described("sun_intensity").contains("1 is 10 000 lux"),
            "{}",
            described("sun_intensity")
        );
        assert!(
            described("ambient_intensity")
                .contains("1 is 1000 in the unit gen_set_environment takes"),
            "{}",
            described("ambient_intensity")
        );
    }

    /// A preset the tool does not know is refused where the tool reads it,
    /// and nothing is sent.
    #[tokio::test]
    async fn an_unknown_sky_preset_is_refused() {
        let (bridge, sent) = stand_in();
        let err = GenSetSkyTool::new(bridge)
            .execute(r#"{"preset": "dusk"}"#)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("unknown sky preset 'dusk'"),
            "{err}"
        );
        assert!(sent.lock().unwrap().is_empty());
    }

    /// Numbers the sun or the ambient cannot hold, and colours that do not
    /// parse, are refused with why, and nothing is sent.
    #[tokio::test]
    async fn the_sky_tool_refuses_what_it_cannot_draw() {
        for (args, why) in [
            (r#"{"sun_altitude": 91}"#, "from -90 to 90"),
            (r#"{"sun_altitude": -90.5}"#, "from -90 to 90"),
            (r#"{"sun_altitude": 1e308}"#, "from -90 to 90"),
            (r#"{"sun_intensity": -1}"#, "cannot be negative"),
            (r#"{"sun_intensity": 1e35}"#, "too large"),
            (r#"{"ambient_intensity": -0.5}"#, "cannot be negative"),
            (r#"{"ambient_intensity": 1e38}"#, "too large"),
            (r#"{"sun_azimuth": 1e308}"#, "finite"),
            (
                r#"{"fog_start": 1e308}"#,
                "fog_start must be a finite number",
            ),
            (r#"{"fog_end": 1e308}"#, "fog_end must be a finite number"),
            (r#"{"ambient_color": "a\u00e9\u00e9a"}"#, "is not a colour"),
            (r#"{"fog_color": "+f+f+f"}"#, "is not a colour"),
            (r#"{"ambient_color": "teal"}"#, "is not a colour"),
            (r##"{"fog_color": "#12345"}"##, "is not a colour"),
        ] {
            let (bridge, sent) = stand_in();
            let err = GenSetSkyTool::new(bridge)
                .execute(args)
                .await
                .expect_err(args);
            assert!(err.to_string().contains(why), "{args}: {err}");
            assert!(sent.lock().unwrap().is_empty(), "{args}: sent");
        }
        for args in [
            r#"{"sun_altitude": 90, "sun_intensity": 0, "ambient_intensity": 0}"#,
            r#"{"sun_altitude": -90, "sun_azimuth": 720}"#,
        ] {
            let (bridge, sent) = stand_in();
            GenSetSkyTool::new(bridge).execute(args).await.unwrap();
            assert_eq!(sent.lock().unwrap().len(), 1, "{args}");
        }
    }

    fn fog(f: &terrain::SkyFog) -> (bool, [f32; 3], f32, f32) {
        (f.enabled, f.color, f.start, f.end)
    }

    /// A fog setting the caller leaves out is the preset's; one the caller
    /// gives wins; with no preset (or `custom`), the fog as it stands (here,
    /// none asked for yet) keeps what is not given.
    #[tokio::test]
    async fn a_sky_preset_keeps_its_own_fog_unless_told_otherwise() {
        use terrain::SkyPreset::*;
        for (name, preset) in [
            ("day", Day),
            ("sunset", Sunset),
            ("night", Night),
            ("overcast", Overcast),
        ] {
            let stated = terrain::SkyConfig::from_preset(preset).unwrap().fog;
            let got = sky_from(&format!(r#"{{"preset": "{name}"}}"#)).await;
            assert_eq!(fog(&got), fog(&stated), "{name}, fog left out");
            let got = sky_from(&format!(r#"{{"preset": "{name}", "fog_enabled": true}}"#)).await;
            assert_eq!(
                fog(&got),
                (true, stated.color, stated.start, stated.end),
                "{name}, fog turned on"
            );
        }
        let got =
            sky_from(r##"{"preset": "sunset", "fog_color": "#000000", "fog_end": 80}"##).await;
        assert_eq!(fog(&got), (true, [0.0; 3], 30.0, 80.0));
        let got = sky_from(r#"{"preset": "overcast", "fog_enabled": false}"#).await;
        assert!(!got.enabled);
        let none = terrain::SkyFog::default();
        let got = sky_from(r#"{"preset": "custom"}"#).await;
        assert_eq!(fog(&got), fog(&none), "custom");
        let got = sky_from(r#"{"fog_enabled": true}"#).await;
        assert_eq!(fog(&got), (true, none.color, none.start, none.end));
    }
}
