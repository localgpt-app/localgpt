// What the wind moves: grass, and the plants, under the ordinary lights. The
// fragment is the standard material's own.

import bevy_pbr::render::mesh_view_bindings::{view, globals};
import bevy_pbr::render::mesh_functions::{get_world_from_local, mesh_normal_local_to_world, get_visibility_range_dither_level};
import bevy_pbr::render::forward_io::{Vertex, VertexOutput, decompress_vertex};

struct Wind {
    // How far a plant's top leans, in metres a metre up; 0 for grass.
    lean: f32,
    // Where the grass ends, in metres from the eye; 0 for a plant.
    reach: f32,
    // Where someone stands in it, for blades to bend away from; far off when
    // nobody does.
    feet: vec2<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> wind: Wind;

@vertex
fn vertex(packed: Vertex) -> VertexOutput {
    let in = decompress_vertex(packed, packed.instance_index);
    let from_local = get_world_from_local(packed.instance_index);
    var out: VertexOutput;
    var at = (from_local * vec4(in.position, 1.0)).xyz;
    let t = globals.time;
    if wind.reach > 0.0 {
        @if(VERTEX_UVS_A && VERTEX_UVS_B && VERTEX_COLORS) {
        // A blade: its tuft's foot in `uv` and `uv_b.x`, how far up it is in
        // the colour's alpha.
        let foot = vec3(in.uv.x, in.uv_b.x, in.uv.y);
        let up = in.color.a;
        let far = distance(foot.xz, view.world_position.xz);
        let k = 1.0 - smoothstep(wind.reach * 0.73, wind.reach, far);
        var p = (at - foot) * vec3(0.55 + 0.45 * k, 1.0, 0.55 + 0.45 * k) * k;
        let s = t * 1.7 + foot.x * 0.3 + foot.z * 0.23;
        p.x += sin(s) * 0.16 * up * up * k;
        p.z += cos(s * 0.7) * 0.16 * up * up * k;
        let away = foot.xz + p.xz - wind.feet;
        let near = length(away);
        let bend = away / max(near, 0.05) * (1.0 - smoothstep(0.2, 1.1, near)) * 0.35 * up;
        p.x += bend.x;
        p.z += bend.y;
        at = foot + p;
        }
    } else {
        // A plant leans from its foot, each in its own time.
        let foot = from_local[3].xyz;
        let s = t * 1.3 + foot.x * 0.15 + foot.z * 0.12;
        let lean = wind.lean * max(at.y - foot.y, 0.0);
        at.x += sin(s) * lean;
        at.z += cos(s * 0.8) * lean;
    }
    out.world_position = vec4(at, 1.0);
    out.position = view.clip_from_world * vec4(at, 1.0);
    @if(VERTEX_NORMALS)
    out.world_normal = mesh_normal_local_to_world(in.normal, packed.instance_index);
    @if(VERTEX_UVS_A)
    out.uv = in.uv;
    @if(VERTEX_UVS_B)
    out.uv_b = in.uv_b;
    @if(VERTEX_COLORS)
    out.color = in.color;
    @if(VERTEX_OUTPUT_INSTANCE_INDEX)
    out.instance_index = packed.instance_index;
    @if(VISIBILITY_RANGE_DITHER)
    out.visibility_range_dither = get_visibility_range_dither_level(packed.instance_index, from_local[3]);
    return out;
}
