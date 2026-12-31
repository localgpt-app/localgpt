//! The two materials a seed world is dressed in: [`Dress`] draws its sky,
//! the surface of its sea, the light around its lamps and what drifts in
//! its air; [`Wind`] moves its grass and plants under the ordinary lights.

use bevy::asset::{embedded_asset, embedded_path};
use bevy::mesh::{MeshVertexBufferLayoutRef, VertexAttributeDescriptor};
use bevy::pbr::{
    ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline,
    MaterialPipeline, MaterialPipelineKey,
};
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
};
use bevy::shader::ShaderRef;
use localgpt_seed::look::Look;
use localgpt_seed::recipe::at;
use localgpt_seed::soup::{V3, light_of};
use localgpt_seed::world::World as SeedWorld;

/// Grass and plants: the standard material, moved by the wind.
pub type Windy = ExtendedMaterial<StandardMaterial, Wind>;

pub struct MaterialsPlugin;

impl Plugin for MaterialsPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "dress.wesl");
        embedded_asset!(app, "wind.wesl");
        app.add_plugins((
            MaterialPlugin::<Dress>::default(),
            MaterialPlugin::<Windy>::default(),
        ));
    }
}

fn shader(path: std::path::PathBuf) -> ShaderRef {
    bevy::asset::AssetPath::from_path_buf(path)
        .with_source("embedded")
        .into()
}

/// Which part of the dressing a material draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    Sky,
    Sea,
    Halo,
    Air,
}

/// The dressing's numbers, laid out as `Dress` in `dress.wesl`, which says
/// what each is.
#[derive(Clone, Copy, Debug, Default, ShaderType)]
pub struct DressUniform {
    pub top: Vec4,
    pub low: Vec4,
    pub sun: Vec4,
    pub sun_at: Vec4,
    pub key: Vec4,
    pub key_at: Vec4,
    pub sky: Vec4,
    pub sea: Vec4,
    pub air: Vec4,
    pub moon: Vec4,
    pub moons: [Vec4; 3],
    pub lamps: [Vec4; 8],
    pub lamp_colors: [Vec4; 8],
}

impl DressUniform {
    pub fn new(w: &SeedWorld, look: &Look, haze: f32) -> Self {
        let set = &w.recipe.set;
        let v = |c: V3, more: f64| Vec4::new(c[0] as f32, c[1] as f32, c[2] as f32, more as f32);
        let share = |i: usize| set.f(i) / 100.0;
        // By day a lamp is lost in the sun.
        let lost = 0.82 * look.day * (set.f(at::SUN_HEIGHT) / 25.0 + 0.3).min(1.0);
        let mut moons = [Vec4::ZERO; 3];
        for (to, moon) in moons.iter_mut().zip(&look.moons) {
            *to = v(moon.toward, moon.size);
        }
        Self {
            top: v(look.sky_top, f64::from(haze)),
            low: v(look.sky_low, look.day),
            sun: v(look.sun_color, share(at::STARS)),
            sun_at: v(look.sun, share(at::CLOUDS)),
            key: v(look.key_light, share(at::AURORA)),
            key_at: v(look.key, 1.0 - lost),
            sky: v(look.sky_light, 0.0),
            sea: v(look.sea_color, set.f(at::SEA)),
            air: v(light_of(set.0[at::AIR_COLOR]), set.f(at::AIR)),
            moon: v(look.moon_color, 0.0),
            moons,
            ..default()
        }
    }
}

#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
#[bind_group_data(Part)]
pub struct Dress {
    #[uniform(0)]
    pub look: DressUniform,
    pub part: Part,
}

impl From<&Dress> for Part {
    fn from(dress: &Dress) -> Self {
        dress.part
    }
}

impl Material for Dress {
    fn vertex_shader() -> ShaderRef {
        shader(embedded_path!("dress.wesl"))
    }

    fn fragment_shader() -> ShaderRef {
        shader(embedded_path!("dress.wesl"))
    }

    fn alpha_mode(&self) -> AlphaMode {
        match self.part {
            Part::Sky => AlphaMode::Opaque,
            Part::Sea => AlphaMode::Blend,
            // What is drawn says how much it hides.
            Part::Halo | Part::Air => AlphaMode::Premultiplied,
        }
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        let position = Mesh::ATTRIBUTE_POSITION.at_shader_location(0);
        let uv = Mesh::ATTRIBUTE_UV_0.at_shader_location(1);
        let (vertex, fragment, takes): (_, _, Vec<VertexAttributeDescriptor>) =
            match key.bind_group_data {
                Part::Sky => ("sky_vertex", "sky_fragment", vec![position]),
                Part::Sea => ("sea_vertex", "sea_fragment", vec![position, uv]),
                Part::Air => ("air_vertex", "air_fragment", vec![position, uv]),
                Part::Halo => (
                    "halo_vertex",
                    "halo_fragment",
                    vec![
                        position,
                        uv,
                        Mesh::ATTRIBUTE_UV_1.at_shader_location(2),
                        Mesh::ATTRIBUTE_COLOR.at_shader_location(3),
                    ],
                ),
            };
        descriptor.vertex.entry_point = Some(vertex.into());
        descriptor.vertex.buffers = vec![layout.0.get_layout(&takes)?];
        if let Some(f) = &mut descriptor.fragment {
            f.entry_point = Some(fragment.into());
        }
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

/// What moves in the wind, as `Wind` in `wind.wesl` has it.
#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
pub struct Wind {
    #[uniform(100)]
    pub how: WindUniform,
}

#[derive(Clone, Copy, Debug, ShaderType)]
pub struct WindUniform {
    pub lean: f32,
    pub reach: f32,
    pub feet: Vec2,
}

impl MaterialExtension for Wind {
    fn vertex_shader() -> ShaderRef {
        shader(embedded_path!("wind.wesl"))
    }

    fn specialize(
        _: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        _: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // Shadows come from the standing plant: only what is seen sways.
        let _ = descriptor;
        Ok(())
    }
}
