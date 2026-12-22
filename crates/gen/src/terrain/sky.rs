//! Sky and atmosphere configuration.
//!
//! What the sky tool asks for: the sun's angles and brightness, the ambient
//! light and the fog. The sky tool's edit turns the scene's own sun and sets
//! its ambient (`gen3d::plugin`'s `sun` module); this plugin draws the fog,
//! which is the only part of the sky kept in a resource ([`SkyFog`]).

use bevy::pbr::{DistanceFog, FogFalloff};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// Sky preset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Reflect)]
#[serde(rename_all = "lowercase")]
pub enum SkyPreset {
    #[default]
    Day,
    Sunset,
    Night,
    Overcast,
    /// No preset: a call with it changes only the values it gives, as a
    /// call with none does. It has no values of its own.
    Custom,
}

/// Parameters for sky configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkyParams {
    /// Preset to use: it sets the sun, the ambient light and the fog to its
    /// values. With none (or `custom`), a call changes only the values it
    /// gives.
    #[serde(default)]
    pub preset: Option<SkyPreset>,
    /// Sun angle above the horizon in degrees, from −90 to 90 (90 overhead,
    /// negative under the horizon); at or below 0 the sun gives no light.
    #[serde(default)]
    pub sun_altitude: Option<f32>,
    /// Sun compass direction in degrees, clockwise seen from above: 0 = north
    /// (−Z), 90 = east (+X).
    #[serde(default)]
    pub sun_azimuth: Option<f32>,
    /// Sun brightness: 1 is [`SUN_LUX`] lux.
    #[serde(default)]
    pub sun_intensity: Option<f32>,
    /// Ambient light color (hex).
    #[serde(default)]
    pub ambient_color: Option<String>,
    /// Ambient light brightness: 1 is [`AMBIENT_SCALE`] in the unit the
    /// world's environment and `gen_set_environment` take.
    #[serde(default)]
    pub ambient_intensity: Option<f32>,
    /// Enable distance fog.
    #[serde(default)]
    pub fog_enabled: Option<bool>,
    /// Fog color (hex).
    #[serde(default)]
    pub fog_color: Option<String>,
    /// Fog start distance.
    #[serde(default)]
    pub fog_start: Option<f32>,
    /// Fog end distance.
    #[serde(default)]
    pub fog_end: Option<f32>,
}

impl SkyParams {
    /// The preset's values, when the call gives a preset that has any
    /// (`custom` has none).
    pub fn preset_values(&self) -> Option<SkyConfig> {
        self.preset.and_then(SkyConfig::from_preset)
    }

    /// Whether the call names the sun: a preset, or one of its values.
    pub fn names_sun(&self) -> bool {
        self.preset_values().is_some()
            || self.sun_altitude.is_some()
            || self.sun_azimuth.is_some()
            || self.sun_intensity.is_some()
    }

    /// Whether the call names the ambient light: a preset, or one of its
    /// values.
    pub fn names_ambient(&self) -> bool {
        self.preset_values().is_some()
            || self.ambient_color.is_some()
            || self.ambient_intensity.is_some()
    }

    /// Whether the call names the fog: a preset, or one of its values.
    pub fn names_fog(&self) -> bool {
        self.preset_values().is_some()
            || self.fog_enabled.is_some()
            || self.fog_color.is_some()
            || self.fog_start.is_some()
            || self.fog_end.is_some()
    }

    /// Why the call cannot be drawn, if it cannot: an altitude outside −90
    /// to 90, a negative brightness, a number that is not finite (or whose
    /// lux or ambient brightness is not), or a colour that does not parse.
    /// The sun and the ambient are saved and synced, so nothing they cannot
    /// hold is let through; the fog distances, Gen's own, need only be
    /// finite.
    pub fn refusal(&self) -> Option<String> {
        let finite = |name: &str, v: Option<f32>| match v {
            Some(v) if !v.is_finite() => Some(format!("{name} must be a finite number")),
            _ => None,
        };
        let brightness = |name: &str, v: Option<f32>, scale: f32| match v {
            Some(v) if !(v * scale).is_finite() => Some(format!("{name} is too large to draw")),
            Some(v) if v < 0.0 => Some(format!("{name} cannot be negative (got {v})")),
            _ => None,
        };
        let colour = |name: &str, v: &Option<String>| match v {
            Some(hex) if parse_hex_color_to_rgb(hex).is_none() => Some(format!(
                "{name} '{hex}' is not a colour: give it as hex, like #ffcc88"
            )),
            _ => None,
        };
        if let Some(a) = self.sun_altitude
            && !(-90.0..=90.0).contains(&a)
        {
            return Some(format!(
                "sun_altitude must be from -90 to 90 degrees (got {a})"
            ));
        }
        finite("sun_azimuth", self.sun_azimuth)
            .or_else(|| brightness("sun_intensity", self.sun_intensity, SUN_LUX))
            .or_else(|| brightness("ambient_intensity", self.ambient_intensity, AMBIENT_SCALE))
            .or_else(|| colour("ambient_color", &self.ambient_color))
            .or_else(|| colour("fog_color", &self.fog_color))
            .or_else(|| finite("fog_start", self.fog_start))
            .or_else(|| finite("fog_end", self.fog_end))
    }
}

/// The sky's fog as the sky tool last asked for it: the only part of the
/// sky Gen keeps in a resource and draws from one. It is Gen's own and is
/// not saved with the world.
#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource)]
pub struct SkyFog {
    /// Whether fog is drawn.
    pub enabled: bool,
    /// Fog colour (sRGB).
    pub color: [f32; 3],
    /// Where the fog starts, in metres from the camera.
    pub start: f32,
    /// Where it is whole.
    pub end: f32,
}

impl Default for SkyFog {
    /// No sky asked for: no fog.
    fn default() -> Self {
        Self {
            enabled: false,
            ..SkyConfig::day().fog
        }
    }
}

impl SkyFog {
    /// The fog a call asks for over this one: the preset's when it gives
    /// one, else this; each fog value the call gives goes over either.
    pub fn asked(&self, params: &SkyParams) -> Self {
        let mut fog = params
            .preset_values()
            .map_or_else(|| self.clone(), |preset| preset.fog);
        if let Some(on) = params.fog_enabled {
            fog.enabled = on;
        }
        if let Some(rgb) = params.fog_color.as_deref().and_then(parse_hex_color_to_rgb) {
            fog.color = rgb;
        }
        if let Some(start) = params.fog_start {
            fog.start = start;
        }
        if let Some(end) = params.fog_end {
            fog.end = end;
        }
        fog
    }
}

/// What a preset sets: the sun's angles and brightness, the ambient light
/// and the fog.
#[derive(Clone, Debug, PartialEq)]
pub struct SkyConfig {
    /// Sun altitude in degrees.
    pub sun_altitude: f32,
    /// Sun azimuth in degrees.
    pub sun_azimuth: f32,
    /// Sun brightness: 1 is [`SUN_LUX`] lux.
    pub sun_intensity: f32,
    /// Ambient colour (sRGB).
    pub ambient_color: [f32; 3],
    /// Ambient brightness: 1 is [`AMBIENT_SCALE`].
    pub ambient_intensity: f32,
    /// The fog.
    pub fog: SkyFog,
}

/// Lux of a sun of `sun_intensity` 1.
pub const SUN_LUX: f32 = 10_000.0;

/// The world's ambient brightness for an `ambient_intensity` of 1.
pub const AMBIENT_SCALE: f32 = 1000.0;

impl SkyConfig {
    /// The day preset's values, which a sun added where a call names no
    /// value of its own takes.
    pub fn day() -> Self {
        Self {
            sun_altitude: 60.0,
            sun_azimuth: 180.0,
            sun_intensity: 1.0,
            ambient_color: [0.53, 0.81, 0.92], // Sky blue
            ambient_intensity: 0.3,
            fog: SkyFog {
                enabled: false,
                color: [0.78, 0.82, 0.85],
                start: 50.0,
                end: 200.0,
            },
        }
    }

    /// A preset's values; `custom` has none.
    pub fn from_preset(preset: SkyPreset) -> Option<Self> {
        Some(match preset {
            SkyPreset::Day => Self::day(),
            SkyPreset::Sunset => Self {
                sun_altitude: 5.0,
                sun_azimuth: 270.0,
                sun_intensity: 0.8,
                ambient_color: [1.0, 0.6, 0.3], // Warm amber
                ambient_intensity: 0.4,
                fog: SkyFog {
                    enabled: true,
                    color: [0.9, 0.7, 0.6],
                    start: 30.0,
                    end: 150.0,
                },
            },
            SkyPreset::Night => Self {
                sun_altitude: -10.0,
                sun_azimuth: 0.0,
                sun_intensity: 0.1,
                ambient_color: [0.1, 0.1, 0.2], // Dark blue
                ambient_intensity: 0.05,
                fog: SkyFog {
                    enabled: false,
                    color: [0.1, 0.1, 0.15],
                    start: 20.0,
                    end: 100.0,
                },
            },
            SkyPreset::Overcast => Self {
                sun_altitude: 45.0,
                sun_azimuth: 180.0,
                sun_intensity: 0.3,
                ambient_color: [0.7, 0.7, 0.7], // Gray
                ambient_intensity: 0.5,
                fog: SkyFog {
                    enabled: true,
                    color: [0.78, 0.82, 0.85],
                    start: 30.0,
                    end: 120.0,
                },
            },
            SkyPreset::Custom => return None,
        })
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
        self.fog = self.fog.asked(&SkyParams {
            preset: None,
            ..params.clone()
        });
        self
    }

    /// The sun's brightness in lux: none while it is on or below the horizon
    /// (a step there, not a fade), else `sun_intensity × 10 000`.
    pub fn sun_illuminance(&self) -> f32 {
        sun_lux(self.sun_altitude, self.sun_intensity * SUN_LUX)
    }

    /// The direction toward the sun, from its altitude and azimuth.
    pub fn sun_direction(&self) -> Vec3 {
        toward_sun(self.sun_altitude, self.sun_azimuth)
    }
}

/// A sun's brightness at `altitude`: `lux` above the horizon, none on or
/// below it (a step there, not a fade).
pub fn sun_lux(altitude: f32, lux: f32) -> f32 {
    if altitude.to_radians().sin() <= 0.0 {
        0.0
    } else {
        lux
    }
}

/// The direction toward the sun, from its altitude and azimuth in degrees.
///
/// Gen's world has north at −Z, east at +X and up at +Y, and an azimuth is a
/// compass bearing in it, clockwise from north seen from above. The altitude
/// is the angle above the horizon (negative below it), so the height is its
/// sine.
pub fn toward_sun(altitude: f32, azimuth: f32) -> Vec3 {
    let alt_rad = altitude.to_radians();
    let az_rad = azimuth.to_radians();
    Vec3::new(
        alt_rad.cos() * az_rad.sin(),
        alt_rad.sin(),
        -alt_rad.cos() * az_rad.cos(),
    )
    .normalize_or_zero()
}

/// Parse a hex colour, `rrggbb` with an optional `#` before it, to RGB
/// values: exactly six ASCII hex digits, nothing else (no sign, no other
/// character, which would not be a digit's single byte).
pub fn parse_hex_color_to_rgb(hex: &str) -> Option<[f32; 3]> {
    let digits = hex.strip_prefix('#').unwrap_or(hex).as_bytes();
    if digits.len() != 6 || !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let channel = |i: usize| {
        let pair = std::str::from_utf8(&digits[i..i + 2]).ok()?;
        Some(u8::from_str_radix(pair, 16).ok()? as f32 / 255.0)
    };
    Some([channel(0)?, channel(2)?, channel(4)?])
}

/// Parse hex color string to Bevy Color.
pub fn parse_hex_color(hex: &str) -> Option<Color> {
    let rgb = parse_hex_color_to_rgb(hex)?;
    Some(Color::srgb(rgb[0], rgb[1], rgb[2]))
}

/// Draw the sky's fog on the cameras. The sun and the ambient light the sky
/// asks for are the scene's own, set by the sky tool's edit of the scene;
/// the fog is the sky's alone, and is not saved.
pub fn sky_apply_system(
    fog: Res<SkyFog>,
    cameras: Query<Entity, With<Camera3d>>,
    new_cameras: Query<Entity, Added<Camera3d>>,
    mut commands: Commands,
) {
    if !fog.is_changed() {
        // A camera spawned since (a shot's thumbnail, a sampled screenshot)
        // draws the fog the others do.
        for camera in &new_cameras {
            apply_fog(&fog, &mut commands, camera);
        }
        return;
    }

    // Fog on every 3D camera: none of Gen's carries one of its own.
    for camera in &cameras {
        apply_fog(&fog, &mut commands, camera);
    }
}

/// Put the sky's fog on a camera, or take it off when the sky has none.
/// The `try_` forms pass over a camera despawned before they apply (a shot's
/// thumbnail, a sampled screenshot), where `insert` would stop the app.
fn apply_fog(fog: &SkyFog, commands: &mut Commands, camera: Entity) {
    let mut camera = commands.entity(camera);
    if fog.enabled {
        let [r, g, b] = fog.color;
        camera.try_insert(DistanceFog {
            color: Color::srgb(r, g, b),
            falloff: FogFalloff::Linear {
                start: fog.start,
                end: fog.end,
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
        app.init_resource::<SkyFog>()
            .add_systems(Update, sky_apply_system);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(preset: SkyPreset) -> SkyConfig {
        SkyConfig::from_preset(preset).unwrap()
    }

    #[test]
    fn test_day_preset() {
        let config = preset(SkyPreset::Day);
        assert_eq!(config.sun_altitude, 60.0);
        assert!(!config.fog.enabled);
    }

    #[test]
    fn test_sunset_preset() {
        let config = preset(SkyPreset::Sunset);
        assert_eq!(config.sun_altitude, 5.0);
        assert!(config.fog.enabled);
    }

    #[test]
    fn test_sun_direction() {
        let config = preset(SkyPreset::Day);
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
        let config = preset(SkyPreset::Night);
        assert_eq!(config.sun_altitude, -10.0);
        assert!(config.sun_intensity < 0.2);
    }

    #[test]
    fn test_overcast_preset() {
        let config = preset(SkyPreset::Overcast);
        assert!(config.fog.enabled);
        assert!(config.sun_intensity < 0.5);
    }

    #[test]
    fn test_with_overrides() {
        let config = preset(SkyPreset::Day).with_overrides(&SkyParams {
            sun_altitude: Some(45.0),
            fog_enabled: Some(true),
            ..Default::default()
        });
        assert_eq!(config.sun_altitude, 45.0);
        assert!(config.fog.enabled);
    }

    /// A colour is six ASCII hex digits, with a `#` before them or not; a
    /// string of six bytes that is not (a multi-byte character, a sign) is
    /// no colour, and does not panic.
    #[test]
    fn a_colour_is_six_hex_digits() {
        let near = |got: Option<[f32; 3]>, want: [f32; 3]| {
            got.is_some_and(|g| g.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-6))
        };
        assert!(near(parse_hex_color_to_rgb("#336699"), [0.2, 0.4, 0.6]));
        assert!(near(
            parse_hex_color_to_rgb("ff8000"),
            [1.0, 128.0 / 255.0, 0.0]
        ));
        for not in [
            "a\u{e9}\u{e9}a",
            "+f+f+f",
            "",
            "#",
            "33669",
            "3366990",
            "#33669g",
            "##336699",
        ] {
            assert_eq!(parse_hex_color_to_rgb(not), None, "{not:?}");
        }
    }

    /// `custom` is no preset: it has no values, and names nothing.
    #[test]
    fn custom_is_no_preset() {
        assert!(SkyConfig::from_preset(SkyPreset::Custom).is_none());
        let custom = SkyParams {
            preset: Some(SkyPreset::Custom),
            ..Default::default()
        };
        assert!(!custom.names_sun() && !custom.names_ambient() && !custom.names_fog());
    }

    #[test]
    fn test_sky_params_default() {
        let params = SkyParams::default();
        assert!(params.preset.is_none());
        assert!(params.sun_altitude.is_none());
        assert!(params.sun_azimuth.is_none());
        assert!(params.fog_enabled.is_none());
        assert!(params.fog_color.is_none());
        assert!(params.fog_start.is_none());
        assert!(params.fog_end.is_none());
    }

    #[test]
    fn test_sun_direction_night() {
        let config = preset(SkyPreset::Night);
        let dir = config.sun_direction();
        // At -10° altitude, sun is below horizon
        assert!(dir.y < 0.0);
    }

    #[test]
    fn test_with_overrides_ambient() {
        let config = preset(SkyPreset::Day).with_overrides(&SkyParams {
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
        let day = preset(SkyPreset::Day);
        assert_eq!(day.sun_altitude, 60.0);
        assert!((day.ambient_intensity - 0.3).abs() < f32::EPSILON);

        let sunset = preset(SkyPreset::Sunset);
        assert_eq!(sunset.sun_altitude, 5.0);
        assert_eq!(sunset.sun_azimuth, 270.0);

        let night = preset(SkyPreset::Night);
        assert_eq!(night.sun_altitude, -10.0);

        let overcast = preset(SkyPreset::Overcast);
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
            let mut fog = preset(SkyPreset::Sunset).fog;
            fog.enabled = fog_on;
            // No sync point between the two: the sky system still sees the
            // camera, and the despawn, queued first, is applied first.
            app.insert_resource(fog).add_systems(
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
        app.insert_resource(preset(SkyPreset::Sunset).fog)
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

        app.insert_resource(preset(SkyPreset::Day).fog);
        app.update();
        for camera in [main, thumb, later] {
            assert_eq!(camera_fog(&app, camera), None);
        }
    }

    /// The format's rule: east +X, up +Y, north −Z, the azimuth clockwise
    /// from north seen from above. Toward the sun is
    /// (cos alt·sin az, sin alt, −cos alt·cos az). The scene's sun is
    /// drawn along its negation (the plugin's tests check the drawn light).
    #[test]
    fn the_sun_stands_where_its_angles_say() {
        use SkyPreset::*;
        use std::f32::consts::FRAC_1_SQRT_2;
        for (p, toward) in [
            (Day, Vec3::new(0.0, 0.8660, 0.5)),
            (Sunset, Vec3::new(-0.9962, 0.0872, 0.0)),
            (Night, Vec3::new(0.0, -0.1736, -0.9848)),
            (Overcast, Vec3::new(0.0, FRAC_1_SQRT_2, FRAC_1_SQRT_2)),
        ] {
            let got = preset(p).sun_direction();
            assert!(got.abs_diff_eq(toward, 1e-3), "{p:?}: {got:.4}");
        }
        let got = toward_sun(30.0, 90.0);
        assert!(
            got.abs_diff_eq(Vec3::new(0.8660, 0.5, 0.0), 1e-3),
            "{got:.4}"
        );
    }

    /// A sun at or below the horizon gives no light (the format's step at
    /// the horizon); above it, its stated brightness.
    #[test]
    fn a_sun_at_or_below_the_horizon_gives_no_light() {
        assert_eq!(preset(SkyPreset::Night).sun_illuminance(), 0.0);
        assert_eq!(sun_lux(0.0, 10_000.0), 0.0, "on the horizon");
        assert_eq!(sun_lux(-30.0, 10_000.0), 0.0, "below it");
        assert_eq!(sun_lux(0.5, 10_000.0), 10_000.0, "just above it");
    }
}
