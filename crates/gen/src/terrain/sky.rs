//! Sky and atmosphere configuration.
//!
//! Sets sun direction, ambient light, fog, and sky appearance.

use bevy::pbr::{DistanceFog, FogFalloff};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// Sky preset.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, Reflect)]
#[serde(rename_all = "lowercase")]
pub enum SkyPreset {
    #[default]
    Day,
    Sunset,
    Night,
    Overcast,
    Custom,
}

/// Parameters for sky configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkyParams {
    /// Preset to use.
    #[serde(default)]
    pub preset: SkyPreset,
    /// Sun angle above the horizon in degrees, from −90 to 90 (90 overhead,
    /// negative under the horizon); at or below 0 the sun gives no light.
    #[serde(default)]
    pub sun_altitude: Option<f32>,
    /// Sun compass direction in degrees, clockwise seen from above: 0 = north
    /// (−Z), 90 = east (+X).
    #[serde(default)]
    pub sun_azimuth: Option<f32>,
    /// Sun brightness multiplier.
    #[serde(default)]
    pub sun_intensity: Option<f32>,
    /// Ambient light color (hex).
    #[serde(default)]
    pub ambient_color: Option<String>,
    /// Ambient light brightness.
    #[serde(default)]
    pub ambient_intensity: Option<f32>,
    /// Enable distance fog; the preset's when not given.
    #[serde(default)]
    pub fog_enabled: Option<bool>,
    /// Fog color (hex); the preset's when not given.
    #[serde(default)]
    pub fog_color: Option<String>,
    /// Fog start distance; the preset's when not given.
    #[serde(default)]
    pub fog_start: Option<f32>,
    /// Fog end distance; the preset's when not given.
    #[serde(default)]
    pub fog_end: Option<f32>,
}

impl Default for SkyParams {
    fn default() -> Self {
        Self {
            preset: SkyPreset::Day,
            sun_altitude: None,
            sun_azimuth: None,
            sun_intensity: None,
            ambient_color: None,
            ambient_intensity: None,
            fog_enabled: None,
            fog_color: None,
            fog_start: None,
            fog_end: None,
        }
    }
}

/// Resource holding current sky configuration.
#[derive(Resource, Reflect, Clone)]
#[reflect(Resource)]
pub struct SkyConfig {
    /// Current preset.
    pub preset: SkyPreset,
    /// Sun altitude in degrees.
    pub sun_altitude: f32,
    /// Sun azimuth in degrees.
    pub sun_azimuth: f32,
    /// Sun intensity (lux multiplier).
    pub sun_intensity: f32,
    /// Ambient color (RGB).
    pub ambient_color: [f32; 3],
    /// Ambient intensity.
    pub ambient_intensity: f32,
    /// Fog enabled.
    pub fog_enabled: bool,
    /// Fog color (RGB).
    pub fog_color: [f32; 3],
    /// Fog start distance.
    pub fog_start: f32,
    /// Fog end distance.
    pub fog_end: f32,
    /// Whether a sky was asked for: until one is, the scene's own light
    /// and ambient stand, and no fog is drawn.
    pub asked: bool,
}

impl Default for SkyConfig {
    /// No sky asked for.
    fn default() -> Self {
        Self {
            asked: false,
            fog_enabled: false,
            ..Self::from_preset(SkyPreset::Day)
        }
    }
}

impl SkyConfig {
    /// Create config from preset.
    pub fn from_preset(preset: SkyPreset) -> Self {
        match preset {
            SkyPreset::Day => Self {
                preset,
                sun_altitude: 60.0,
                sun_azimuth: 180.0,
                sun_intensity: 1.0,
                ambient_color: [0.53, 0.81, 0.92], // Sky blue
                ambient_intensity: 0.3,
                fog_enabled: false,
                fog_color: [0.78, 0.82, 0.85],
                fog_start: 50.0,
                fog_end: 200.0,
                asked: true,
            },
            SkyPreset::Sunset => Self {
                preset,
                sun_altitude: 5.0,
                sun_azimuth: 270.0,
                sun_intensity: 0.8,
                ambient_color: [1.0, 0.6, 0.3], // Warm amber
                ambient_intensity: 0.4,
                fog_enabled: true,
                fog_color: [0.9, 0.7, 0.6],
                fog_start: 30.0,
                fog_end: 150.0,
                asked: true,
            },
            SkyPreset::Night => Self {
                preset,
                sun_altitude: -10.0,
                sun_azimuth: 0.0,
                sun_intensity: 0.1,
                ambient_color: [0.1, 0.1, 0.2], // Dark blue
                ambient_intensity: 0.05,
                fog_enabled: false,
                fog_color: [0.1, 0.1, 0.15],
                fog_start: 20.0,
                fog_end: 100.0,
                asked: true,
            },
            SkyPreset::Overcast => Self {
                preset,
                sun_altitude: 45.0,
                sun_azimuth: 180.0,
                sun_intensity: 0.3,
                ambient_color: [0.7, 0.7, 0.7], // Gray
                ambient_intensity: 0.5,
                fog_enabled: true,
                fog_color: [0.78, 0.82, 0.85],
                fog_start: 30.0,
                fog_end: 120.0,
                asked: true,
            },
            SkyPreset::Custom => Self {
                preset,
                sun_altitude: 45.0,
                sun_azimuth: 180.0,
                sun_intensity: 1.0,
                ambient_color: [1.0, 1.0, 1.0],
                ambient_intensity: 0.3,
                fog_enabled: false,
                fog_color: [0.78, 0.82, 0.85],
                fog_start: 50.0,
                fog_end: 200.0,
                asked: true,
            },
        }
    }

    /// The sky the tool's parameters ask for: the preset's, with each value
    /// the caller gave over it.
    pub fn from_params(params: &SkyParams) -> Self {
        Self::from_preset(params.preset).with_overrides(params)
    }

    /// Apply parameter overrides.
    pub fn with_overrides(mut self, params: &SkyParams) -> Self {
        if let Some(alt) = params.sun_altitude {
            self.sun_altitude = alt;
        }
        if let Some(az) = params.sun_azimuth {
            self.sun_azimuth = az;
        }
        if let Some(int) = params.sun_intensity {
            self.sun_intensity = int;
        }
        if let Some(rgb) = params
            .ambient_color
            .as_deref()
            .and_then(parse_hex_color_to_rgb)
        {
            self.ambient_color = rgb;
        }
        if let Some(int) = params.ambient_intensity {
            self.ambient_intensity = int;
        }
        if let Some(on) = params.fog_enabled {
            self.fog_enabled = on;
        }
        if let Some(rgb) = params.fog_color.as_deref().and_then(parse_hex_color_to_rgb) {
            self.fog_color = rgb;
        }
        if let Some(start) = params.fog_start {
            self.fog_start = start;
        }
        if let Some(end) = params.fog_end {
            self.fog_end = end;
        }
        self
    }

    /// The sun's brightness in lux: none while it is on or below the horizon
    /// (a step there, not a fade), else `sun_intensity × 10 000`.
    pub fn sun_illuminance(&self) -> f32 {
        if self.sun_altitude.to_radians().sin() <= 0.0 {
            0.0
        } else {
            self.sun_intensity * 10000.0
        }
    }

    /// The direction toward the sun, from its altitude and azimuth.
    ///
    /// Gen's world has north at −Z, east at +X and up at +Y, and an azimuth
    /// is a compass bearing in it, clockwise from north seen from above. The
    /// altitude is the angle above the horizon (negative below it), so the
    /// height is its sine.
    pub fn sun_direction(&self) -> Vec3 {
        let alt_rad = self.sun_altitude.to_radians();
        let az_rad = self.sun_azimuth.to_radians();
        Vec3::new(
            alt_rad.cos() * az_rad.sin(),
            alt_rad.sin(),
            -alt_rad.cos() * az_rad.cos(),
        )
        .normalize_or_zero()
    }
}

/// Parse hex color string to RGB values.
pub fn parse_hex_color_to_rgb(hex: &str) -> Option<[f32; 3]> {
    let hex = hex.trim_start_matches('#');
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()? as f32 / 255.0;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()? as f32 / 255.0;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()? as f32 / 255.0;
        Some([r, g, b])
    } else {
        None
    }
}

/// Parse hex color string to Bevy Color.
pub fn parse_hex_color(hex: &str) -> Option<Color> {
    let rgb = parse_hex_color_to_rgb(hex)?;
    Some(Color::srgb(rgb[0], rgb[1], rgb[2]))
}

/// Marker component for directional light (sun).
#[derive(Component)]
pub struct SunLight;

/// System to apply SkyConfig changes to the scene's directional light, ambient light, and fog.
pub fn sky_apply_system(
    sky: Res<SkyConfig>,
    mut sun_query: Query<(&mut DirectionalLight, &mut Transform), With<SunLight>>,
    cameras: Query<Entity, With<Camera3d>>,
    new_cameras: Query<Entity, Added<Camera3d>>,
    mut commands: Commands,
) {
    if !sky.is_changed() {
        // A camera spawned since (a shot's thumbnail, a sampled screenshot)
        // draws the fog the others do.
        for camera in &new_cameras {
            apply_fog(&sky, &mut commands, camera);
        }
        return;
    }

    // Until a sky is asked for, the scene's own light and ambient stand.
    if sky.asked {
        apply_sun_and_ambient(&sky, &mut sun_query, &mut commands);
    }

    // Fog on every 3D camera: none of Gen's carries one of its own.
    for camera in &cameras {
        apply_fog(&sky, &mut commands, camera);
    }
}

/// The sky's own sun, and the sky's ambient light.
fn apply_sun_and_ambient(
    sky: &SkyConfig,
    sun_query: &mut Query<(&mut DirectionalLight, &mut Transform), With<SunLight>>,
    commands: &mut Commands,
) {
    let sun_dir = sky.sun_direction();

    // Update existing sun light, or spawn one if none exists
    if let Ok((mut light, mut transform)) = sun_query.single_mut() {
        light.illuminance = sky.sun_illuminance();
        light.color = Color::WHITE;
        // Point the light in the sun direction (light shines in -Z of its local space)
        if sun_dir != Vec3::ZERO {
            transform.rotation = Transform::IDENTITY.looking_to(-sun_dir, Vec3::Y).rotation;
        }
    } else {
        // Spawn a sun light entity
        let mut transform = Transform::IDENTITY;
        if sun_dir != Vec3::ZERO {
            transform.rotation = Transform::IDENTITY.looking_to(-sun_dir, Vec3::Y).rotation;
        }
        commands.spawn((
            SunLight,
            DirectionalLight {
                illuminance: sky.sun_illuminance(),
                shadow_maps_enabled: true,
                color: Color::WHITE,
                ..default()
            },
            transform,
        ));
    }

    // Update ambient light
    let [r, g, b] = sky.ambient_color;
    commands.insert_resource(GlobalAmbientLight {
        color: Color::srgb(r, g, b),
        brightness: sky.ambient_intensity * 1000.0,
        affects_lightmapped_meshes: true,
    });
}

/// Put the sky's fog on a camera, or take it off when the sky has none.
/// The `try_` forms pass over a camera despawned before they apply (a shot's
/// thumbnail, a sampled screenshot), where `insert` would stop the app.
fn apply_fog(sky: &SkyConfig, commands: &mut Commands, camera: Entity) {
    let mut camera = commands.entity(camera);
    if sky.fog_enabled {
        let [r, g, b] = sky.fog_color;
        camera.try_insert(DistanceFog {
            color: Color::srgb(r, g, b),
            falloff: FogFalloff::Linear {
                start: sky.fog_start,
                end: sky.fog_end,
            },
            ..default()
        });
    } else {
        camera.try_remove::<DistanceFog>();
    }
}

/// Plugin for sky systems.
pub struct SkyPlugin;

impl Plugin for SkyPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SkyConfig>()
            .add_systems(Update, sky_apply_system);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_day_preset() {
        let config = SkyConfig::from_preset(SkyPreset::Day);
        assert_eq!(config.sun_altitude, 60.0);
        assert!(!config.fog_enabled);
    }

    #[test]
    fn test_sunset_preset() {
        let config = SkyConfig::from_preset(SkyPreset::Sunset);
        assert_eq!(config.sun_altitude, 5.0);
        assert!(config.fog_enabled);
    }

    #[test]
    fn test_sun_direction() {
        let config = SkyConfig::from_preset(SkyPreset::Day);
        let dir = config.sun_direction();
        // At 60° altitude, Y component should be positive
        assert!(dir.y > 0.0);
    }

    #[test]
    fn test_parse_hex_color() {
        let color = parse_hex_color("#ff0000");
        assert!(color.is_some());

        let rgb = parse_hex_color_to_rgb("#00ff00");
        assert!(rgb.is_some());
        assert!((rgb.unwrap()[1] - 1.0).abs() < 0.01);

        let color = parse_hex_color("invalid");
        assert!(color.is_none());
    }

    #[test]
    fn test_night_preset() {
        let config = SkyConfig::from_preset(SkyPreset::Night);
        assert_eq!(config.sun_altitude, -10.0);
        assert!(config.sun_intensity < 0.2);
    }

    #[test]
    fn test_overcast_preset() {
        let config = SkyConfig::from_preset(SkyPreset::Overcast);
        assert!(config.fog_enabled);
        assert!(config.sun_intensity < 0.5);
    }

    #[test]
    fn test_with_overrides() {
        let config = SkyConfig::from_preset(SkyPreset::Day).with_overrides(&SkyParams {
            sun_altitude: Some(45.0),
            fog_enabled: Some(true),
            ..Default::default()
        });
        assert_eq!(config.sun_altitude, 45.0);
        assert!(config.fog_enabled);
    }

    #[test]
    fn test_custom_preset() {
        let config = SkyConfig::from_preset(SkyPreset::Custom);
        assert_eq!(config.sun_altitude, 45.0);
        assert_eq!(config.sun_intensity, 1.0);
        assert!(!config.fog_enabled);
    }

    #[test]
    fn test_sky_params_default() {
        let params = SkyParams::default();
        assert!(matches!(params.preset, SkyPreset::Day));
        assert!(params.sun_altitude.is_none());
        assert!(params.sun_azimuth.is_none());
        assert!(params.fog_enabled.is_none());
        assert!(params.fog_color.is_none());
        assert!(params.fog_start.is_none());
        assert!(params.fog_end.is_none());
    }

    #[test]
    fn test_sun_direction_night() {
        let config = SkyConfig::from_preset(SkyPreset::Night);
        let dir = config.sun_direction();
        // At -10° altitude, sun is below horizon
        assert!(dir.y < 0.0);
    }

    #[test]
    fn test_with_overrides_ambient() {
        let config = SkyConfig::from_preset(SkyPreset::Day).with_overrides(&SkyParams {
            ambient_color: Some("#ff0000".to_string()),
            ambient_intensity: Some(0.8),
            ..Default::default()
        });
        assert!((config.ambient_color[0] - 1.0).abs() < 0.01);
        assert!((config.ambient_intensity - 0.8).abs() < f32::EPSILON);
    }

    #[test]
    fn test_preset_sun_values() {
        // Verify presets match spec values
        let day = SkyConfig::from_preset(SkyPreset::Day);
        assert_eq!(day.sun_altitude, 60.0);
        assert!((day.ambient_intensity - 0.3).abs() < f32::EPSILON);

        let sunset = SkyConfig::from_preset(SkyPreset::Sunset);
        assert_eq!(sunset.sun_altitude, 5.0);
        assert_eq!(sunset.sun_azimuth, 270.0);

        let night = SkyConfig::from_preset(SkyPreset::Night);
        assert_eq!(night.sun_altitude, -10.0);

        let overcast = SkyConfig::from_preset(SkyPreset::Overcast);
        assert_eq!(overcast.sun_altitude, 45.0);
        assert!((overcast.sun_intensity - 0.3).abs() < f32::EPSILON);
    }

    /// The fog each 3D camera draws, as (colour, start, end).
    fn camera_fog(app: &App, camera: Entity) -> Option<([f32; 3], f32, f32)> {
        let fog = app.world().get::<DistanceFog>(camera)?;
        let c = fog.color.to_srgba();
        match fog.falloff {
            FogFalloff::Linear { start, end } => Some(([c.red, c.green, c.blue], start, end)),
            _ => panic!("{:?}", fog.falloff),
        }
    }

    /// The camera a system before the sky despawns.
    #[derive(Resource)]
    struct Doomed(Entity);

    fn despawn_doomed(doomed: Res<Doomed>, mut commands: Commands) {
        commands.entity(doomed.0).despawn();
    }

    /// A camera despawned in the same flush as the sky's fog command (a
    /// shot's thumbnail, a sampled screenshot) is passed over: the frame
    /// finishes, with the fog on and with it off.
    #[test]
    fn a_camera_despawned_in_the_same_flush_is_passed_over() {
        for fog_on in [true, false] {
            let mut app = App::new();
            let mut sky = SkyConfig::from_preset(SkyPreset::Sunset);
            sky.fog_enabled = fog_on;
            // No sync point between the two: the sky system still sees the
            // camera, and the despawn, queued first, is applied first.
            app.insert_resource(sky).add_systems(
                Update,
                (despawn_doomed, sky_apply_system).chain_ignore_deferred(),
            );
            let doomed = app.world_mut().spawn(Camera3d::default()).id();
            let kept = app.world_mut().spawn(Camera3d::default()).id();
            app.insert_resource(Doomed(doomed));
            app.update();
            assert!(app.world().get_entity(doomed).is_err());
            assert_eq!(camera_fog(&app, kept).is_some(), fog_on);
        }
    }

    /// Gen's cameras carry no fog of their own: the sky's fog is put on
    /// every 3D camera, one spawned later too, and taken off when it ends.
    #[test]
    fn the_sky_fog_is_drawn_on_every_camera() {
        let mut app = App::new();
        app.insert_resource(SkyConfig::from_preset(SkyPreset::Sunset))
            .add_systems(Update, sky_apply_system);
        let main = app.world_mut().spawn(Camera3d::default()).id();
        let thumb = app.world_mut().spawn(Camera3d::default()).id();
        app.update();
        let sunset = Some(([0.9, 0.7, 0.6], 30.0, 150.0));
        assert_eq!(camera_fog(&app, main), sunset);
        assert_eq!(camera_fog(&app, thumb), sunset);
        let later = app.world_mut().spawn(Camera3d::default()).id();
        app.update();
        assert_eq!(camera_fog(&app, later), sunset);

        app.insert_resource(SkyConfig::from_preset(SkyPreset::Day));
        app.update();
        for camera in [main, thumb, later] {
            assert_eq!(camera_fog(&app, camera), None);
        }
    }

    /// The sun stands as high above the horizon as its altitude says, for
    /// every preset: the night's 10° below it (where it gives no light).
    #[test]
    fn the_sun_is_drawn_at_its_altitude() {
        use SkyPreset::*;
        for preset in [Day, Sunset, Night, Overcast, Custom] {
            let sky = SkyConfig::from_preset(preset);
            let mut app = App::new();
            app.insert_resource(sky.clone())
                .add_systems(Update, sky_apply_system);
            app.update();
            let mut suns = app
                .world_mut()
                .query_filtered::<&Transform, With<SunLight>>();
            let beam = *suns.single(app.world()).unwrap().forward();
            let drawn = (-beam.y).asin().to_degrees();
            assert!(
                (drawn - sky.sun_altitude).abs() < 0.01,
                "{preset:?}: the sun stands at {drawn:.1}°, not {}°",
                sky.sun_altitude
            );
        }
    }

    /// The drawn sun after one frame: the way its light travels, and its
    /// brightness in lux.
    fn drawn_sun(app: &mut App) -> (Vec3, f32) {
        app.update();
        let mut suns = app
            .world_mut()
            .query_filtered::<(&Transform, &DirectionalLight), With<SunLight>>();
        let (transform, light) = suns.single(app.world()).unwrap();
        (*transform.forward(), light.illuminance)
    }

    fn sky_app(sky: SkyConfig) -> App {
        let mut app = App::new();
        app.insert_resource(sky)
            .add_systems(Update, sky_apply_system);
        app
    }

    /// The format's rule: east +X, up +Y, north −Z, the azimuth clockwise
    /// from north seen from above. Toward the sun is
    /// (cos alt·sin az, sin alt, −cos alt·cos az); the beam is its negation.
    #[test]
    fn the_sun_shines_from_where_its_azimuth_says() {
        use SkyPreset::*;
        for (preset, beam) in [
            (Day, Vec3::new(0.0, -0.8660, -0.5)),
            (Sunset, Vec3::new(0.9962, -0.0872, 0.0)),
            (Night, Vec3::new(0.0, 0.1736, 0.9848)),
            (Overcast, Vec3::new(0.0, -0.7071, -0.7071)),
            (Custom, Vec3::new(0.0, -0.7071, -0.7071)),
        ] {
            let (drawn, _) = drawn_sun(&mut sky_app(SkyConfig::from_preset(preset)));
            assert!(
                drawn.abs_diff_eq(beam, 1e-3),
                "{preset:?}: the beam is {drawn:.4}, not {beam:.4}"
            );
        }
        // Altitude 30, azimuth 90: the sun in the east, toward +X.
        let east = SkyConfig::from_preset(Custom).with_overrides(&SkyParams {
            sun_altitude: Some(30.0),
            sun_azimuth: Some(90.0),
            ..Default::default()
        });
        let (drawn, _) = drawn_sun(&mut sky_app(east));
        let toward = Vec3::new(0.8660, 0.5, 0.0);
        assert!(
            (-drawn).abs_diff_eq(toward, 1e-3),
            "azimuth 90: the sun stands toward {:.4}, not {toward:.4}",
            -drawn
        );
    }

    /// A sun at or below the horizon gives no light (the format's step at
    /// the horizon); above it, its stated brightness.
    #[test]
    fn a_sun_at_or_below_the_horizon_gives_no_light() {
        let (_, night) = drawn_sun(&mut sky_app(SkyConfig::from_preset(SkyPreset::Night)));
        assert_eq!(night, 0.0, "the night's sun, 10° below the horizon");
        let at = |altitude: f32| {
            let mut sky = SkyConfig::from_preset(SkyPreset::Day);
            sky.sun_altitude = altitude;
            drawn_sun(&mut sky_app(sky)).1
        };
        assert_eq!(at(0.0), 0.0, "on the horizon");
        assert_eq!(at(0.5), 10_000.0, "just above it");
    }

    /// The step works both ways on a sun already drawn: night, then day,
    /// brings the light back.
    #[test]
    fn the_sun_comes_back_after_the_night() {
        let mut app = sky_app(SkyConfig::from_preset(SkyPreset::Night));
        assert_eq!(drawn_sun(&mut app).1, 0.0);
        app.insert_resource(SkyConfig::from_preset(SkyPreset::Day));
        assert_eq!(drawn_sun(&mut app).1, 10_000.0);
        app.insert_resource(SkyConfig::from_preset(SkyPreset::Night));
        assert_eq!(drawn_sun(&mut app).1, 0.0);
    }

    /// Every sky after the first turns the sun already drawn: after each
    /// change the drawn beam is the format's.
    #[test]
    fn the_sun_turns_when_the_sky_changes() {
        let mut app = sky_app(SkyConfig::from_preset(SkyPreset::Day));
        let (day, _) = drawn_sun(&mut app);
        assert!(
            day.abs_diff_eq(Vec3::new(0.0, -0.8660, -0.5), 1e-3),
            "{day:.4}"
        );
        let east = SkyConfig::from_preset(SkyPreset::Custom).with_overrides(&SkyParams {
            sun_altitude: Some(30.0),
            sun_azimuth: Some(90.0),
            ..Default::default()
        });
        for (name, sky, beam) in [
            (
                "sunset",
                SkyConfig::from_preset(SkyPreset::Sunset),
                Vec3::new(0.9962, -0.0872, 0.0),
            ),
            (
                "altitude 30, azimuth 90",
                east,
                Vec3::new(-0.8660, -0.5, 0.0),
            ),
        ] {
            app.insert_resource(sky);
            let (drawn, _) = drawn_sun(&mut app);
            assert!(
                drawn.abs_diff_eq(beam, 1e-3),
                "{name}: the beam is {drawn:.4}, not {beam:.4}"
            );
        }
    }
}
