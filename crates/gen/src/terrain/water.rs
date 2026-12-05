//! Water: a transparent plane at a height, whose waves are two bobs.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// Parameters for water generation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaterParams {
    /// Height of the water plane.
    #[serde(default)]
    pub height: f32,
    /// Size of the water plane (X, Z).
    #[serde(default = "default_size")]
    pub size: Vec2,
    /// Water color (hex string).
    #[serde(default = "default_color")]
    pub color: String,
    /// Transparency (0.0 = invisible, 1.0 = opaque).
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    /// Wave animation speed multiplier.
    #[serde(default = "default_wave_speed")]
    pub wave_speed: f32,
    /// Wave height amplitude.
    #[serde(default = "default_wave_height")]
    pub wave_height: f32,
    /// World position (XZ center, Y from height param).
    #[serde(default)]
    pub position: Option<Vec3>,
}

fn default_size() -> Vec2 {
    Vec2::splat(100.0)
}
fn default_color() -> String {
    "#2389da".to_string()
}
fn default_opacity() -> f32 {
    0.7
}
fn default_wave_speed() -> f32 {
    1.0
}
fn default_wave_height() -> f32 {
    0.3
}

impl Default for WaterParams {
    fn default() -> Self {
        Self {
            height: 0.0,
            size: default_size(),
            color: default_color(),
            opacity: default_opacity(),
            wave_speed: default_wave_speed(),
            wave_height: default_wave_height(),
            position: None,
        }
    }
}

/// The behaviors a water surface's waves are: two bobs along +Y, the
/// first of `0.6 × height` at `0.5 × speed` radians a second, the second of
/// `0.4 × height` at `0.8 × speed`, which the format composes onto the
/// surface's position. None when the water is still.
pub fn wave_bobs(speed: f32, height: f32) -> Vec<localgpt_world_types::BehaviorDef> {
    if speed == 0.0 || height == 0.0 {
        return Vec::new();
    }
    [(0.6, 0.5), (0.4, 0.8)]
        .into_iter()
        .map(|(amplitude, rate)| localgpt_world_types::BehaviorDef::Bob {
            axis: [0.0, 1.0, 0.0],
            amplitude: amplitude * height,
            frequency: rate * speed / std::f32::consts::TAU,
            phase: 0.0,
        })
        .collect()
}

/// Parse hex color string to Color.
pub fn parse_water_color(hex: &str) -> Option<Color> {
    let hex = hex.trim_start_matches('#');
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()? as f32 / 255.0;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()? as f32 / 255.0;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()? as f32 / 255.0;
        Some(Color::srgb(r, g, b))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_water_color() {
        let color = parse_water_color("#2389da");
        assert!(color.is_some());

        let color = parse_water_color("invalid");
        assert!(color.is_none());
    }

    #[test]
    fn test_water_params_default() {
        let params = WaterParams::default();
        assert_eq!(params.height, 0.0);
        assert_eq!(params.size, Vec2::splat(100.0));
        assert_eq!(params.color, "#2389da");
        assert!((params.opacity - 0.7).abs() < f32::EPSILON);
        assert!((params.wave_speed - 1.0).abs() < f32::EPSILON);
        assert!((params.wave_height - 0.3).abs() < f32::EPSILON);
        assert!(params.position.is_none());
    }

    #[test]
    fn waves_are_two_bobs_of_the_old_formula() {
        let bobs = wave_bobs(1.5, 0.5);
        // The old system set y = base + sin(t·s·0.5)·h·0.6 + sin(t·s·0.8)·h·0.4.
        for t in [0.0f32, 0.3, 1.7, 4.2] {
            let want = (t * 1.5 * 0.5).sin() * 0.5 * 0.6 + (t * 1.5 * 0.8).sin() * 0.5 * 0.4;
            let got: f32 = bobs
                .iter()
                .map(|b| match b {
                    localgpt_world_types::BehaviorDef::Bob {
                        amplitude,
                        frequency,
                        ..
                    } => amplitude * (std::f32::consts::TAU * frequency * t).sin(),
                    _ => unreachable!(),
                })
                .sum();
            assert!((got - want).abs() < 1e-5, "t {t}: {got} vs {want}");
        }
        assert!(wave_bobs(0.0, 0.5).is_empty());
        assert!(wave_bobs(1.0, 0.0).is_empty());
    }

    #[test]
    fn test_parse_water_color_rgb() {
        let color = parse_water_color("#ff0000");
        assert!(color.is_some());
    }

    #[test]
    fn test_parse_water_color_short_hex() {
        // Only 6-char hex supported
        let color = parse_water_color("#fff");
        assert!(color.is_none());
    }

    #[test]
    fn test_water_default_functions() {
        assert_eq!(default_size(), Vec2::splat(100.0));
        assert_eq!(default_color(), "#2389da");
        assert!((default_opacity() - 0.7).abs() < f32::EPSILON);
        assert!((default_wave_speed() - 1.0).abs() < f32::EPSILON);
        assert!((default_wave_height() - 0.3).abs() < f32::EPSILON);
    }
}
