//! Generated geometry as a mesh file: one mesh and one material written as
//! a binary glTF, named by the SHA-256 of its bytes.
//!
//! A placing tool whose geometry the format has no shape for (a terrain's
//! heights, a path's ribbon, a foliage patch, a raw mesh) writes it here and
//! records the file in `mesh_asset`, so every reader draws it from the file:
//! an undo, a redo, a reopened world, a session and other renderers. The
//! package rules this follows (`package.md`): meshes are `.glb`; a stored
//! file is named by the lowercase hex digest of its bytes plus its
//! extension, sits directly in `assets/`, and its bytes never change.
//!
//! The file holds one scene with one root node named [`NODE`] at the
//! identity transform (the record's transform places it), one mesh with one
//! triangle-list primitive and one `pbrMetallicRoughness` material, and
//! nothing else: no names of the entity, no generator parameters, no
//! extras. A foliage patch's node holds one unnamed child node per instance.
//! The same mesh and material always encode to the same bytes, so placing
//! the same thing twice writes one file.

use bevy::mesh::{Indices, VertexAttributeValues};
use bevy::prelude::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The name of the file's root node: what a recolour override names.
pub const NODE: &str = "mesh";

/// The generator string every file carries, with no version, so a new
/// build writes the same bytes for the same mesh.
const GENERATOR: &str = "LocalGPT Gen";

const GLB_MAGIC: &[u8; 4] = b"glTF";
const CHUNK_JSON: u32 = 0x4E4F_534A;
const CHUNK_BIN: u32 = 0x004E_4942;

/// How the file's node draws its mesh.
#[derive(Clone, Debug, PartialEq)]
pub enum Layout {
    /// The node draws the mesh itself.
    Single,
    /// The node draws nothing; each child node draws the mesh at its
    /// translation from the node (a foliage patch's instances).
    Instances(Vec<Vec3>),
}

/// How a material lets light through, as glTF can say it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FileAlpha {
    Opaque,
    Blend,
    Mask(f32),
}

/// The part of a material a glTF file can carry.
#[derive(Clone, Debug, PartialEq)]
pub struct FileMaterial {
    /// Linear RGBA, as glTF's `baseColorFactor` holds it.
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    /// Linear RGB, before the strength.
    pub emissive: [f32; 3],
    /// `KHR_materials_emissive_strength`: written when above 1.
    pub emissive_strength: f32,
    pub alpha: FileAlpha,
    pub double_sided: bool,
    pub unlit: bool,
    /// Bevy's reflectance, written as `KHR_materials_specular` (factor
    /// `2r`) when below the default 0.5.
    pub reflectance: f32,
}

/// What a material asked for that its file cannot say.
#[derive(Clone, Debug, PartialEq)]
pub enum Dropped {
    /// Additive blending, written as blend.
    AlphaAdd,
    /// Multiplicative blending, written as blend.
    AlphaMultiply,
    /// A reflectance above 0.5, written as 0.5.
    Reflectance(f32),
    /// A colour with a component outside 0..1, as the caller gave it in
    /// sRGB, written clamped.
    Colour([f32; 4]),
    /// A metallic, roughness or reflectance outside 0..1, written at the
    /// nearest end.
    Clamped(&'static str, f32),
}

impl std::fmt::Display for Dropped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Dropped::AlphaAdd => write!(f, "alpha mode 'add' is kept as 'blend'"),
            Dropped::AlphaMultiply => write!(f, "alpha mode 'multiply' is kept as 'blend'"),
            Dropped::Reflectance(r) => write!(f, "reflectance {r} is kept as 0.5"),
            Dropped::Colour(c) => {
                write!(f, "colour {c:?} is outside 0..1 and is kept clamped to it")
            }
            Dropped::Clamped(field, v) => {
                write!(f, "{field} {v} is kept as {}", v.clamp(0.0, 1.0))
            }
        }
    }
}

/// `v` within 0..1, noting it in `dropped` when it was not.
fn unit(field: &'static str, v: f32, dropped: &mut Vec<Dropped>) -> f32 {
    if (0.0..=1.0).contains(&v) {
        v
    } else {
        dropped.push(Dropped::Clamped(field, v));
        v.clamp(0.0, 1.0)
    }
}

impl FileMaterial {
    /// The file's material for a Bevy material, and what of it the file
    /// cannot say.
    pub fn from_standard(mat: &StandardMaterial) -> (Self, Vec<Dropped>) {
        let mut dropped = Vec::new();
        let c = mat.base_color.to_linear();
        let mut base_color = [c.red, c.green, c.blue, c.alpha];
        if base_color.iter().any(|v| !(0.0..=1.0).contains(v)) {
            // sRGB and linear leave 0..1 together, and the caller spoke sRGB.
            let s = mat.base_color.to_srgba();
            dropped.push(Dropped::Colour([s.red, s.green, s.blue, s.alpha]));
            base_color = base_color.map(|v| v.clamp(0.0, 1.0));
        }
        let alpha = match mat.alpha_mode {
            AlphaMode::Opaque => FileAlpha::Opaque,
            AlphaMode::Mask(cutoff) => FileAlpha::Mask(cutoff),
            AlphaMode::Add => {
                dropped.push(Dropped::AlphaAdd);
                FileAlpha::Blend
            }
            AlphaMode::Multiply => {
                dropped.push(Dropped::AlphaMultiply);
                FileAlpha::Blend
            }
            _ => FileAlpha::Blend,
        };
        let e = mat.emissive;
        let peak = e.red.max(e.green).max(e.blue);
        let (emissive, emissive_strength) = if peak > 1.0 {
            ([e.red / peak, e.green / peak, e.blue / peak], peak)
        } else {
            ([e.red, e.green, e.blue], 1.0)
        };
        let reflectance = if mat.reflectance > 0.5 {
            dropped.push(Dropped::Reflectance(mat.reflectance));
            0.5
        } else {
            unit("reflectance", mat.reflectance, &mut dropped)
        };
        let metallic = unit("metallic", mat.metallic, &mut dropped);
        let roughness = unit("roughness", mat.perceptual_roughness, &mut dropped);
        (
            Self {
                base_color,
                metallic,
                roughness,
                emissive,
                emissive_strength,
                alpha,
                double_sided: mat.double_sided,
                unlit: mat.unlit,
                reflectance,
            },
            dropped,
        )
    }

    /// The Bevy material the glTF loader makes of this file's material, so
    /// what a placement draws before the file is read looks the same as
    /// what a respawn draws from it.
    pub fn to_standard(&self) -> StandardMaterial {
        let [r, g, b, a] = self.base_color;
        let [er, eg, eb] = self.emissive;
        StandardMaterial {
            base_color: Color::linear_rgba(r, g, b, a),
            metallic: self.metallic,
            perceptual_roughness: self.roughness,
            emissive: LinearRgba::rgb(er, eg, eb) * self.emissive_strength,
            alpha_mode: match self.alpha {
                FileAlpha::Opaque => AlphaMode::Opaque,
                FileAlpha::Blend => AlphaMode::Blend,
                FileAlpha::Mask(cutoff) => AlphaMode::Mask(cutoff),
            },
            double_sided: self.double_sided,
            cull_mode: if self.double_sided {
                None
            } else {
                Some(bevy::render::render_resource::Face::Back)
            },
            unlit: self.unlit,
            reflectance: self.reflectance,
            ..default()
        }
    }

    /// The glTF material object.
    fn to_json(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert(
            "pbrMetallicRoughness".into(),
            json!({
                "baseColorFactor": self.base_color,
                "metallicFactor": self.metallic,
                "roughnessFactor": self.roughness,
            }),
        );
        if self.emissive != [0.0; 3] {
            m.insert("emissiveFactor".into(), json!(self.emissive));
        }
        match self.alpha {
            FileAlpha::Opaque => {}
            FileAlpha::Blend => {
                m.insert("alphaMode".into(), json!("BLEND"));
            }
            FileAlpha::Mask(cutoff) => {
                m.insert("alphaMode".into(), json!("MASK"));
                m.insert("alphaCutoff".into(), json!(cutoff));
            }
        }
        if self.double_sided {
            m.insert("doubleSided".into(), json!(true));
        }
        let mut ext = serde_json::Map::new();
        if self.unlit {
            ext.insert("KHR_materials_unlit".into(), json!({}));
        }
        if self.emissive_strength > 1.0 {
            ext.insert(
                "KHR_materials_emissive_strength".into(),
                json!({ "emissiveStrength": self.emissive_strength }),
            );
        }
        if self.reflectance < 0.5 {
            ext.insert(
                "KHR_materials_specular".into(),
                json!({ "specularFactor": self.reflectance * 2.0 }),
            );
        }
        if !ext.is_empty() {
            m.insert("extensions".into(), Value::Object(ext));
        }
        Value::Object(m)
    }
}

/// The extensions a material object uses, for `extensionsUsed`.
fn extensions_of(material: &Value) -> Vec<String> {
    material
        .get("extensions")
        .and_then(Value::as_object)
        .map(|e| e.keys().cloned().collect())
        .unwrap_or_default()
}

/// Append `bytes` to `bin`, 4-byte aligned, and return its offset.
fn push_aligned(bin: &mut Vec<u8>, bytes: &[u8]) -> usize {
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let at = bin.len();
    bin.extend_from_slice(bytes);
    at
}

fn f32_bytes<const N: usize>(values: &[[f32; N]]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|v| v.iter().flat_map(|x| x.to_le_bytes()))
        .collect()
}

/// A mesh and its material as the bytes of a binary glTF.
pub fn encode_glb(
    mesh: &Mesh,
    layout: &Layout,
    material: &FileMaterial,
) -> Result<Vec<u8>, String> {
    let positions = match mesh.attribute(Mesh::ATTRIBUTE_POSITION) {
        Some(VertexAttributeValues::Float32x3(v)) if !v.is_empty() => v,
        _ => return Err("the mesh has no positions".into()),
    };
    let normals = match mesh.attribute(Mesh::ATTRIBUTE_NORMAL) {
        Some(VertexAttributeValues::Float32x3(v)) if v.len() == positions.len() => Some(v),
        _ => None,
    };
    let uvs = match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
        Some(VertexAttributeValues::Float32x2(v)) if v.len() == positions.len() => Some(v),
        _ => None,
    };

    let mut bin = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut attributes = serde_json::Map::new();

    // POSITION, with the bounds glTF requires of it.
    let (lo, hi) = positions
        .iter()
        .fold(([f32::MAX; 3], [f32::MIN; 3]), |(mut lo, mut hi), p| {
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
            (lo, hi)
        });
    let mut vertex_attribute = |bin: &mut Vec<u8>, bytes: Vec<u8>, ty: &str, extra: Value| {
        let at = push_aligned(bin, &bytes);
        views.push(json!({
            "buffer": 0, "byteOffset": at, "byteLength": bytes.len(), "target": 34962,
        }));
        let mut acc = json!({
            "bufferView": views.len() - 1,
            "componentType": 5126,
            "count": positions.len(),
            "type": ty,
        });
        if let (Some(a), Some(e)) = (acc.as_object_mut(), extra.as_object()) {
            a.extend(e.clone());
        }
        accessors.push(acc);
        accessors.len() - 1
    };
    let p = vertex_attribute(
        &mut bin,
        f32_bytes(positions),
        "VEC3",
        json!({ "min": lo, "max": hi }),
    );
    attributes.insert("POSITION".into(), json!(p));
    if let Some(n) = normals {
        let i = vertex_attribute(&mut bin, f32_bytes(n), "VEC3", json!({}));
        attributes.insert("NORMAL".into(), json!(i));
    }
    if let Some(uv) = uvs {
        let i = vertex_attribute(&mut bin, f32_bytes(uv), "VEC2", json!({}));
        attributes.insert("TEXCOORD_0".into(), json!(i));
    }

    // Indices: u16 while every vertex fits, else u32; none for a mesh drawn
    // without them (a raw mesh with flat normals).
    let indices: Option<Vec<u32>> = mesh.indices().map(|i| match i {
        Indices::U16(v) => v.iter().map(|&x| x as u32).collect(),
        Indices::U32(v) => v.clone(),
    });
    let mut primitive = json!({ "attributes": attributes, "material": 0, "mode": 4 });
    if let Some(indices) = indices {
        if indices.iter().any(|&i| i as usize >= positions.len()) {
            return Err("an index is past the last vertex".into());
        }
        let (bytes, component) = if positions.len() <= u16::MAX as usize {
            let b: Vec<u8> = indices
                .iter()
                .flat_map(|&i| (i as u16).to_le_bytes())
                .collect();
            (b, 5123)
        } else {
            let b: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
            (b, 5125)
        };
        let at = push_aligned(&mut bin, &bytes);
        views.push(json!({
            "buffer": 0, "byteOffset": at, "byteLength": bytes.len(), "target": 34963,
        }));
        accessors.push(json!({
            "bufferView": views.len() - 1,
            "componentType": component,
            "count": indices.len(),
            "type": "SCALAR",
        }));
        primitive["indices"] = json!(accessors.len() - 1);
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let nodes = match layout {
        Layout::Single => vec![json!({ "name": NODE, "mesh": 0 })],
        Layout::Instances(at) => {
            // glTF allows no empty `children`: a patch with no instances
            // is a node that draws nothing.
            let mut nodes = vec![if at.is_empty() {
                json!({ "name": NODE })
            } else {
                json!({
                    "name": NODE,
                    "children": (1..=at.len()).collect::<Vec<_>>(),
                })
            }];
            nodes.extend(at.iter().map(|t| {
                if *t == Vec3::ZERO {
                    json!({ "mesh": 0 })
                } else {
                    json!({ "mesh": 0, "translation": t.to_array() })
                }
            }));
            nodes
        }
    };
    let material_json = material.to_json();
    let mut root = json!({
        "asset": { "generator": GENERATOR, "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": nodes,
        "meshes": [{ "primitives": [primitive] }],
        "materials": [material_json],
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [{ "byteLength": bin.len() }],
    });
    let used = extensions_of(&root["materials"][0]);
    if !used.is_empty() {
        root["extensionsUsed"] = json!(used);
    }
    let json = serde_json::to_vec(&root).map_err(|e| e.to_string())?;
    Ok(frame_glb(json, bin))
}

/// A GLB from its JSON and binary chunks: the JSON padded with spaces, the
/// binary with zeros, each to four bytes.
pub fn frame_glb(mut json: Vec<u8>, mut bin: Vec<u8>) -> Vec<u8> {
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let bin_chunk = if bin.is_empty() { 0 } else { 8 + bin.len() };
    let total = 12 + 8 + json.len() + bin_chunk;
    let mut glb = Vec::with_capacity(total);
    glb.extend_from_slice(GLB_MAGIC);
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&(total as u32).to_le_bytes());
    glb.extend_from_slice(&(json.len() as u32).to_le_bytes());
    glb.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    glb.extend_from_slice(&json);
    if !bin.is_empty() {
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&CHUNK_BIN.to_le_bytes());
        glb.extend_from_slice(&bin);
    }
    glb
}

/// A GLB's JSON and binary chunks, if it is one.
pub fn split_glb(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let word = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    };
    if bytes.get(0..4)? != GLB_MAGIC || word(4)? != 2 {
        return None;
    }
    let json_len = word(12)? as usize;
    if word(16)? != CHUNK_JSON {
        return None;
    }
    let json = bytes.get(20..20 + json_len)?;
    let at = 20 + json_len;
    let bin = if at < bytes.len() {
        let bin_len = word(at)? as usize;
        if word(at + 4)? != CHUNK_BIN {
            return None;
        }
        bytes.get(at + 8..at + 8 + bin_len)?
    } else {
        &[]
    };
    Some((json, bin))
}

/// Whether `bytes` are a binary glTF, the only kind a material edit can
/// rewrite.
pub fn is_glb(bytes: &[u8]) -> bool {
    split_glb(bytes).is_some()
}

/// A GLB's JSON chunk, parsed.
pub fn glb_json(bytes: &[u8]) -> Option<Value> {
    let (json, _) = split_glb(bytes)?;
    serde_json::from_slice(json).ok()
}

/// A glTF's JSON, binary or text.
fn gltf_json(bytes: &[u8]) -> Option<Value> {
    glb_json(bytes).or_else(|| serde_json::from_slice(bytes).ok())
}

/// The same file with its one material changed by `f`: the JSON chunk
/// is rewritten, the binary chunk kept byte for byte. Only the keys of the
/// material object whose values `f` changed are set or removed, so its
/// textures, name, extras and other extensions stay, and so does every
/// `extensionsUsed` and `extensionsRequired` entry but one the edit took
/// off the material and nothing else in the file uses.
pub fn rematerial(bytes: &[u8], f: impl FnOnce(&mut FileMaterial)) -> Result<Vec<u8>, String> {
    let (json, bin) = split_glb(bytes).ok_or("not a binary glTF")?;
    let mut root: Value = serde_json::from_slice(json).map_err(|e| e.to_string())?;
    let materials = root
        .get("materials")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    if materials != 1 {
        return Err(format!(
            "the mesh file has {materials} materials; only a file with one can be changed"
        ));
    }
    let before = material_from_json(&root["materials"][0]);
    let mut after = before.clone();
    f(&mut after);
    let had = extensions_of(&root["materials"][0]);
    patch_material(&mut root["materials"][0], &before, &after)?;
    let has = extensions_of(&root["materials"][0]);
    // What the edit took off the material, and nothing else in the file
    // names: an entry no `extensions` object shows (mesh quantization)
    // is not the edit's to drop.
    let mut in_use = std::collections::BTreeSet::new();
    extensions_in(&root, true, &mut in_use);
    let gone =
        |e: &str| had.iter().any(|h| h == e) && !has.iter().any(|h| h == e) && !in_use.contains(e);
    let listed: Vec<String> = root["extensionsUsed"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut used: Vec<String> = listed.iter().filter(|e| !gone(e)).cloned().collect();
    used.extend(has.iter().filter(|e| !listed.contains(e)).cloned());
    let required: Option<Vec<String>> = root["extensionsRequired"].as_array().map(|a| {
        a.iter()
            .filter_map(Value::as_str)
            .filter(|e| !gone(e))
            .map(str::to_string)
            .collect()
    });
    let Some(obj) = root.as_object_mut() else {
        return Err("the glTF JSON is not an object".into());
    };
    for (key, list) in [
        ("extensionsUsed", Some(used)),
        ("extensionsRequired", required),
    ] {
        match list {
            Some(l) if !l.is_empty() => {
                obj.insert(key.into(), json!(l));
            }
            _ => {
                obj.remove(key);
            }
        }
    }
    let json = serde_json::to_vec(&root).map_err(|e| e.to_string())?;
    Ok(frame_glb(json, bin.to_vec()))
}

/// Set in the material object `m` what differs from `before` in `after`,
/// and nothing else.
fn patch_material(
    m: &mut Value,
    before: &FileMaterial,
    after: &FileMaterial,
) -> Result<(), String> {
    let m = m
        .as_object_mut()
        .ok_or("the file's material is not an object")?;
    let set_pbr = |m: &mut serde_json::Map<String, Value>, key: &str, v: Value| {
        m.entry("pbrMetallicRoughness")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .map(|p| p.insert(key.into(), v))
            .map(drop)
            .ok_or_else(|| "the file's pbrMetallicRoughness is not an object".to_string())
    };
    if after.base_color != before.base_color {
        set_pbr(m, "baseColorFactor", json!(after.base_color))?;
    }
    if after.metallic != before.metallic {
        set_pbr(m, "metallicFactor", json!(after.metallic))?;
    }
    if after.roughness != before.roughness {
        set_pbr(m, "roughnessFactor", json!(after.roughness))?;
    }
    let mut ext = m
        .get("extensions")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if after.emissive != before.emissive {
        if after.emissive == [0.0; 3] {
            m.remove("emissiveFactor");
        } else {
            m.insert("emissiveFactor".into(), json!(after.emissive));
        }
    }
    if after.emissive_strength != before.emissive_strength {
        if after.emissive_strength > 1.0 {
            ext.insert(
                "KHR_materials_emissive_strength".into(),
                json!({ "emissiveStrength": after.emissive_strength }),
            );
        } else {
            ext.remove("KHR_materials_emissive_strength");
        }
    }
    if after.alpha != before.alpha {
        m.remove("alphaCutoff");
        match after.alpha {
            FileAlpha::Opaque => {
                m.remove("alphaMode");
            }
            FileAlpha::Blend => {
                m.insert("alphaMode".into(), json!("BLEND"));
            }
            FileAlpha::Mask(cutoff) => {
                m.insert("alphaMode".into(), json!("MASK"));
                m.insert("alphaCutoff".into(), json!(cutoff));
            }
        }
    }
    if after.double_sided != before.double_sided {
        if after.double_sided {
            m.insert("doubleSided".into(), json!(true));
        } else {
            m.remove("doubleSided");
        }
    }
    if after.unlit != before.unlit {
        if after.unlit {
            ext.insert("KHR_materials_unlit".into(), json!({}));
        } else {
            ext.remove("KHR_materials_unlit");
        }
    }
    if after.reflectance != before.reflectance {
        let mut spec = ext
            .get("KHR_materials_specular")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if after.reflectance < 0.5 {
            spec.insert("specularFactor".into(), json!(after.reflectance * 2.0));
        } else {
            spec.remove("specularFactor");
        }
        if spec.is_empty() {
            ext.remove("KHR_materials_specular");
        } else {
            ext.insert("KHR_materials_specular".into(), Value::Object(spec));
        }
    }
    if ext.is_empty() {
        m.remove("extensions");
    } else {
        m.insert("extensions".into(), Value::Object(ext));
    }
    Ok(())
}

/// Every extension named under an `extensions` key anywhere in `v`; the
/// root's own `extensionsUsed` and `extensionsRequired` are not uses.
fn extensions_in(v: &Value, root: bool, out: &mut std::collections::BTreeSet<String>) {
    match v {
        Value::Object(o) => {
            for (k, child) in o {
                if root && (k == "extensionsUsed" || k == "extensionsRequired") {
                    continue;
                }
                if k == "extensions"
                    && let Some(e) = child.as_object()
                {
                    out.extend(e.keys().cloned());
                }
                extensions_in(child, false, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|c| extensions_in(c, false, out)),
        _ => {}
    }
}

/// A glTF material object as a [`FileMaterial`], with glTF's defaults for
/// what it leaves out.
pub fn material_from_json(m: &Value) -> FileMaterial {
    let f = |v: &Value, d: f32| v.as_f64().map(|x| x as f32).unwrap_or(d);
    let pbr = &m["pbrMetallicRoughness"];
    let mut base_color = [1.0; 4];
    if let Some(a) = pbr["baseColorFactor"].as_array() {
        for (i, v) in a.iter().take(4).enumerate() {
            base_color[i] = f(v, 1.0);
        }
    }
    let mut emissive = [0.0; 3];
    if let Some(a) = m["emissiveFactor"].as_array() {
        for (i, v) in a.iter().take(3).enumerate() {
            emissive[i] = f(v, 0.0);
        }
    }
    let ext = &m["extensions"];
    FileMaterial {
        base_color,
        metallic: f(&pbr["metallicFactor"], 1.0),
        roughness: f(&pbr["roughnessFactor"], 1.0),
        emissive,
        emissive_strength: f(
            &ext["KHR_materials_emissive_strength"]["emissiveStrength"],
            1.0,
        ),
        alpha: match m["alphaMode"].as_str() {
            Some("BLEND") => FileAlpha::Blend,
            Some("MASK") => FileAlpha::Mask(f(&m["alphaCutoff"], 0.5)),
            _ => FileAlpha::Opaque,
        },
        double_sided: m["doubleSided"].as_bool().unwrap_or(false),
        unlit: ext.get("KHR_materials_unlit").is_some(),
        reflectance: if ext.get("KHR_materials_specular").is_some() {
            f(&ext["KHR_materials_specular"]["specularFactor"], 1.0) * 0.5
        } else {
            0.5
        },
    }
}

/// The names of the nodes the file's scene puts at its root: what a
/// recolour overrides. A binary or a text glTF.
pub fn top_node_names(bytes: &[u8]) -> Vec<String> {
    let Some(root) = gltf_json(bytes) else {
        return Vec::new();
    };
    let scene = root["scene"].as_u64().unwrap_or(0) as usize;
    root["scenes"][scene]["nodes"]
        .as_array()
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|n| root["nodes"][n.as_u64()? as usize]["name"].as_str())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The buffer and image URIs a glTF file reads from beside itself.
/// A copy of such a file elsewhere (the store) would lose them.
pub fn external_uris(bytes: &[u8]) -> Vec<String> {
    let Some(root) = gltf_json(bytes) else {
        return Vec::new();
    };
    ["buffers", "images"]
        .iter()
        .flat_map(|k| root[*k].as_array().cloned().unwrap_or_default())
        .filter_map(|o| o["uri"].as_str().map(str::to_string))
        .filter(|u| !u.starts_with("data:"))
        .collect()
}

/// How many materials a glTF file holds, binary or text.
pub fn material_count(bytes: &[u8]) -> usize {
    gltf_json(bytes)
        .and_then(|r| r["materials"].as_array().map(Vec::len))
        .unwrap_or(0)
}

/// The lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The name a mesh file with this digest is stored under.
pub fn stored_name(digest: &str) -> String {
    format!("{digest}.glb")
}

/// Whether a reference is hash-named: no folder, and the part before the
/// first `.` is 64 lowercase hex digits. Only such a name may be looked up
/// in more than one folder, since only it promises its bytes.
pub fn is_hash_named(reference: &str) -> bool {
    if reference.contains('/') || reference.contains('\\') {
        return false;
    }
    let stem = reference.split('.').next().unwrap_or_default();
    stem.len() == 64
        && stem
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The digest a hash-named reference promises.
pub fn digest_of(reference: &str) -> Option<&str> {
    is_hash_named(reference).then(|| reference.split('.').next().unwrap_or_default())
}

/// A file stored under its digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeshFile {
    /// `<sha256>.glb`: the reference a record holds.
    pub name: String,
    pub sha256: String,
}

/// Store `bytes` in `dir` under their digest, once: a file already there
/// with the right bytes is kept (and touched, so the startup sweep sees it
/// used); one whose bytes are wrong is replaced. Written to a temporary
/// name and renamed, so a reader never sees half a file.
pub fn store(bytes: &[u8], dir: &Path) -> std::io::Result<MeshFile> {
    let sha256 = sha256_hex(bytes);
    let name = stored_name(&sha256);
    let path = dir.join(&name);
    if path.is_file() && std::fs::read(&path).is_ok_and(|b| sha256_hex(&b) == sha256) {
        touch(&path);
        return Ok(MeshFile { name, sha256 });
    }
    write_atomic(&path, bytes)?;
    Ok(MeshFile { name, sha256 })
}

/// Store `bytes` in `dir` under `expected` only when they hash to it:
/// hashed here, once, and refused with why otherwise, so nothing reaches
/// the store under a name its bytes do not prove. Written atomically,
/// replacing whatever was under the name.
pub(crate) fn store_if_digest(bytes: &[u8], dir: &Path, expected: &str) -> Result<PathBuf, String> {
    let got = sha256_hex(bytes);
    if got != expected {
        return Err(format!("its bytes hash to {got}, not its digest"));
    }
    let path = dir.join(stored_name(&got));
    write_atomic(&path, bytes).map_err(|e| format!("could not be stored ({e})"))?;
    Ok(path)
}

/// Copy the file at `from` to `to` unless `to` already holds bytes with
/// `digest`: a temporary name, then a rename.
pub fn copy_verified(from: &Path, to: &Path, digest: &str) -> std::io::Result<()> {
    if to.is_file() && std::fs::read(to).is_ok_and(|b| sha256_hex(&b) == digest) {
        return Ok(());
    }
    let bytes = std::fs::read(from)?;
    if sha256_hex(&bytes) != digest {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{} is not the file its name promises", from.display()),
        ));
    }
    write_atomic(to, &bytes)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Mark a stored file as used now.
pub fn touch(path: &Path) {
    if let Ok(f) = std::fs::File::options().append(true).open(path) {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
}

/// Remove the hash-named files in the store that nothing has used for
/// `max_age`, and nothing else. Run once at startup, never while Gen runs.
/// Returns how many went.
pub fn sweep(dir: &Path, max_age: std::time::Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = std::time::SystemTime::now();
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = is_hash_named(&name);
        if !ours {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > max_age);
        if old && entry.path().is_file() && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::PrimitiveTopology;

    fn triangle(n: usize) -> Mesh {
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        );
        let positions: Vec<[f32; 3]> = (0..n).map(|i| [i as f32, (i % 7) as f32, 0.5]).collect();
        let normals: Vec<[f32; 3]> = (0..n).map(|_| [0.0, 1.0, 0.0]).collect();
        let uvs: Vec<[f32; 2]> = (0..n).map(|i| [i as f32 / n as f32, 0.0]).collect();
        let indices: Vec<u32> = (0..n as u32 - 2).flat_map(|i| [0, i + 1, i + 2]).collect();
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
        mesh.insert_indices(Indices::U32(indices));
        mesh
    }

    fn green() -> FileMaterial {
        FileMaterial::from_standard(&StandardMaterial {
            base_color: Color::srgb(0.3, 0.6, 0.2),
            perceptual_roughness: 0.9,
            ..default()
        })
        .0
    }

    /// An accessor's data, as raw bytes.
    fn accessor_bytes<'a>(root: &Value, bin: &'a [u8], index: usize) -> &'a [u8] {
        let acc = &root["accessors"][index];
        let view = &root["bufferViews"][acc["bufferView"].as_u64().unwrap() as usize];
        let at = view["byteOffset"].as_u64().unwrap() as usize;
        let len = view["byteLength"].as_u64().unwrap() as usize;
        &bin[at..at + len]
    }

    fn floats(bytes: &[u8]) -> Vec<f32> {
        bytes
            .chunks(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect()
    }

    #[test]
    fn the_same_mesh_encodes_to_the_same_bytes() {
        let a = encode_glb(&triangle(5), &Layout::Single, &green()).unwrap();
        let b = encode_glb(&triangle(5), &Layout::Single, &green()).unwrap();
        assert_eq!(a, b);
        assert_eq!(&a[0..4], b"glTF");
        assert_eq!(a.len() % 4, 0);
    }

    #[test]
    fn a_file_decodes_to_its_mesh_and_a_linear_colour() {
        let mesh = triangle(5);
        let bytes = encode_glb(&mesh, &Layout::Single, &green()).unwrap();
        let (json, bin) = split_glb(&bytes).unwrap();
        let root: Value = serde_json::from_slice(json).unwrap();
        assert_eq!(root["asset"]["generator"], GENERATOR);
        assert_eq!(root["nodes"][0]["name"], NODE);
        assert!(root["nodes"][0].get("translation").is_none());
        let prim = &root["meshes"][0]["primitives"][0];
        let pos = prim["attributes"]["POSITION"].as_u64().unwrap() as usize;
        let want: Vec<f32> = match mesh.attribute(Mesh::ATTRIBUTE_POSITION) {
            Some(VertexAttributeValues::Float32x3(v)) => v.iter().flatten().copied().collect(),
            _ => unreachable!(),
        };
        assert_eq!(floats(accessor_bytes(&root, bin, pos)), want);
        assert_eq!(root["accessors"][pos]["min"], json!([0.0, 0.0, 0.5]));
        let nrm = prim["attributes"]["NORMAL"].as_u64().unwrap() as usize;
        assert_eq!(floats(accessor_bytes(&root, bin, nrm)).len(), 15);
        let idx = prim["indices"].as_u64().unwrap() as usize;
        let got: Vec<u16> = accessor_bytes(&root, bin, idx)
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(got, vec![0, 1, 2, 0, 2, 3, 0, 3, 4]);
        let c = Color::srgb(0.3, 0.6, 0.2).to_linear();
        let factor: Vec<f32> = root["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap() as f32)
            .collect();
        assert_eq!(factor, vec![c.red, c.green, c.blue, 1.0]);
        assert_eq!(material_from_json(&root["materials"][0]), green());
    }

    #[test]
    fn indices_are_u16_while_every_vertex_fits() {
        for (n, component) in [(65_535usize, 5123), (65_536, 5125)] {
            let bytes = encode_glb(&triangle(n), &Layout::Single, &green()).unwrap();
            let root = glb_json(&bytes).unwrap();
            let idx = root["meshes"][0]["primitives"][0]["indices"]
                .as_u64()
                .unwrap() as usize;
            assert_eq!(
                root["accessors"][idx]["componentType"], component,
                "{n} vertices"
            );
        }
    }

    #[test]
    fn a_mesh_without_indices_is_written_without_them() {
        let mut mesh = triangle(3);
        mesh.remove_indices();
        let bytes = encode_glb(&mesh, &Layout::Single, &green()).unwrap();
        let root = glb_json(&bytes).unwrap();
        assert!(root["meshes"][0]["primitives"][0].get("indices").is_none());
    }

    #[test]
    fn instances_are_child_nodes_of_the_mesh_node() {
        let at = vec![
            Vec3::ZERO,
            Vec3::new(1.0, 0.0, 2.0),
            Vec3::new(-3.0, 0.5, 0.0),
        ];
        let bytes = encode_glb(&triangle(3), &Layout::Instances(at), &green()).unwrap();
        let root = glb_json(&bytes).unwrap();
        assert_eq!(root["nodes"][0]["name"], NODE);
        assert!(root["nodes"][0].get("mesh").is_none());
        assert_eq!(root["nodes"][0]["children"], json!([1, 2, 3]));
        assert_eq!(root["nodes"][2]["translation"], json!([1.0, 0.0, 2.0]));
        assert!(root["nodes"][2].get("name").is_none());
        assert_eq!(top_node_names(&bytes), vec![NODE.to_string()]);
    }

    #[test]
    fn a_new_material_keeps_the_binary_chunk() {
        let bytes = encode_glb(&triangle(5), &Layout::Single, &green()).unwrap();
        let changed = rematerial(&bytes, |m| m.roughness = 0.2).unwrap();
        assert_ne!(sha256_hex(&changed), sha256_hex(&bytes));
        assert_eq!(split_glb(&changed).unwrap().1, split_glb(&bytes).unwrap().1);
        let root = glb_json(&changed).unwrap();
        assert_eq!(material_from_json(&root["materials"][0]).roughness, 0.2);
        // The same change again gives the same bytes.
        assert_eq!(rematerial(&bytes, |m| m.roughness = 0.2).unwrap(), changed);
    }

    /// A file whose one material has more than Gen writes: textures, a
    /// name, extras and an extension Gen never writes.
    fn textured_file() -> Vec<u8> {
        let bytes = encode_glb(&triangle(4), &Layout::Single, &green()).unwrap();
        let (_, bin) = split_glb(&bytes).unwrap();
        let mut root = glb_json(&bytes).unwrap();
        let m = &mut root["materials"][0];
        m["name"] = json!("atlas");
        m["extras"] = json!({ "kind": "painted" });
        m["pbrMetallicRoughness"]["baseColorTexture"] = json!({
            "index": 0,
            "extensions": { "KHR_texture_transform": { "scale": [2.0, 2.0] } },
        });
        m["normalTexture"] = json!({ "index": 0 });
        m["extensions"] = json!({ "KHR_materials_clearcoat": { "clearcoatFactor": 1.0 } });
        root["extensionsUsed"] = json!(["KHR_materials_clearcoat", "KHR_texture_transform"]);
        root["images"] = json!([{ "uri": "data:image/png;base64,AA==" }]);
        root["textures"] = json!([{ "source": 0 }]);
        frame_glb(serde_json::to_vec(&root).unwrap(), bin.to_vec())
    }

    /// A non-colour edit sets only what it changes in the material object:
    /// its textures, name, extras and other extensions stay, and so does
    /// every `extensionsUsed` entry still used.
    #[test]
    fn a_new_material_keeps_what_the_edit_does_not_change() {
        let bytes = textured_file();
        let changed = rematerial(&bytes, |m| {
            m.roughness = 0.3;
            m.unlit = true;
        })
        .unwrap();
        let root = glb_json(&changed).unwrap();
        let m = &root["materials"][0];
        assert_eq!(m["name"], "atlas");
        assert_eq!(m["extras"], json!({ "kind": "painted" }));
        assert_eq!(m["pbrMetallicRoughness"]["baseColorTexture"]["index"], 0);
        assert_eq!(m["normalTexture"], json!({ "index": 0 }));
        assert_eq!(m["pbrMetallicRoughness"]["roughnessFactor"], json!(0.3_f32));
        assert!(m["extensions"]["KHR_materials_clearcoat"].is_object());
        assert!(m["extensions"]["KHR_materials_unlit"].is_object());
        let used: Vec<&str> = root["extensionsUsed"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for e in [
            "KHR_materials_clearcoat",
            "KHR_texture_transform",
            "KHR_materials_unlit",
        ] {
            assert!(used.contains(&e), "{e} left extensionsUsed: {used:?}");
        }
        // Taking unlit off again removes it, and its entry, alone.
        let back = rematerial(&changed, |m| m.unlit = false).unwrap();
        let root = glb_json(&back).unwrap();
        assert!(root["materials"][0]["extensions"]["KHR_materials_unlit"].is_null());
        let used = root["extensionsUsed"].to_string();
        assert!(
            !used.contains("unlit") && used.contains("clearcoat"),
            "{used}"
        );
    }

    /// A file that reads a buffer or an image from beside itself names it.
    #[test]
    fn a_file_names_what_it_reads_from_outside_itself() {
        let bytes = textured_file();
        assert!(external_uris(&bytes).is_empty(), "a data: URI is inside");
        let (_, bin) = split_glb(&bytes).unwrap();
        let mut root = glb_json(&bytes).unwrap();
        root["images"] = json!([{ "uri": "atlas.png" }]);
        let outside = frame_glb(serde_json::to_vec(&root).unwrap(), bin.to_vec());
        assert_eq!(external_uris(&outside), vec!["atlas.png".to_string()]);
    }

    /// A patch with no instances has a `mesh` node with no `children`,
    /// which glTF does not allow empty.
    #[test]
    fn no_instances_write_no_children() {
        let bytes = encode_glb(&triangle(3), &Layout::Instances(Vec::new()), &green()).unwrap();
        let root = glb_json(&bytes).unwrap();
        assert!(
            root["nodes"][0].get("children").is_none(),
            "{}",
            root["nodes"]
        );
        assert_eq!(root["nodes"].as_array().unwrap().len(), 1);
    }

    /// Colour, metallic, roughness and reflectance outside 0..1 are written
    /// at the nearest end, and each is reported.
    #[test]
    fn values_out_of_range_are_clamped_and_reported() {
        let (file, dropped) = FileMaterial::from_standard(&StandardMaterial {
            base_color: Color::linear_rgba(2.0, 0.5, -1.0, 1.0),
            metallic: 1.5,
            perceptual_roughness: -0.2,
            reflectance: -0.1,
            ..default()
        });
        assert_eq!(file.base_color, [1.0, 0.5, 0.0, 1.0]);
        assert_eq!(
            (file.metallic, file.roughness, file.reflectance),
            (1.0, 0.0, 0.0)
        );
        let notes: Vec<String> = dropped.iter().map(ToString::to_string).collect();
        for want in [
            "colour",
            "metallic 1.5",
            "roughness -0.2",
            "reflectance -0.1",
        ] {
            assert!(
                notes.iter().any(|n| n.contains(want)),
                "no note for {want}: {notes:?}"
            );
        }
    }

    /// A colour out of range is reported in the sRGB the caller gave, not
    /// in the linear values the file holds.
    #[test]
    fn a_clamped_colour_is_reported_as_given() {
        let (_, dropped) = FileMaterial::from_standard(&StandardMaterial {
            base_color: Color::srgba(1.0, 0.5, 0.0, 1.5),
            ..default()
        });
        let notes: Vec<String> = dropped.iter().map(ToString::to_string).collect();
        assert!(
            notes
                .iter()
                .any(|n| n.contains("[1.0, 0.5, 0.0, 1.5]") && !n.contains("linear")),
            "{notes:?}"
        );
    }

    /// An extension listed at the root that names no `extensions` object,
    /// such as mesh quantization, stays listed through a material edit:
    /// only what the edit itself took off the material goes.
    #[test]
    fn a_material_edit_keeps_extensions_it_does_not_see() {
        let bytes = textured_file();
        let (_, bin) = split_glb(&bytes).unwrap();
        let mut root = glb_json(&bytes).unwrap();
        for key in ["extensionsUsed", "extensionsRequired"] {
            let mut list = root[key].as_array().cloned().unwrap_or_default();
            list.push(json!("KHR_mesh_quantization"));
            root[key] = json!(list);
        }
        let quantized = frame_glb(serde_json::to_vec(&root).unwrap(), bin.to_vec());
        let changed = rematerial(&quantized, |m| m.roughness = 0.3).unwrap();
        let root = glb_json(&changed).unwrap();
        for key in ["extensionsUsed", "extensionsRequired"] {
            assert!(
                root[key].to_string().contains("KHR_mesh_quantization"),
                "{key}: {}",
                root[key]
            );
        }
    }

    /// A text glTF is read for what an edit needs to know: the names of
    /// its top-level nodes and its materials.
    #[test]
    fn a_text_gltf_is_read_for_its_nodes_and_materials() {
        let text = serde_json::to_vec(&json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0, 1] }],
            "nodes": [{ "name": "hull" }, { "name": "mast" }],
            "materials": [{}, {}],
        }))
        .unwrap();
        assert_eq!(top_node_names(&text), vec!["hull", "mast"]);
        assert_eq!(material_count(&text), 2);
        assert!(!is_glb(&text));
        assert!(is_glb(&textured_file()));
    }

    /// The bytes of a fixed mesh, built from literal values only, so a
    /// change of key order or float format in the encoder is caught.
    #[test]
    fn a_fixed_mesh_encodes_to_known_bytes() {
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        );
        mesh.insert_attribute(
            Mesh::ATTRIBUTE_POSITION,
            vec![[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.5, 0.25]],
        );
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0f32, 0.0, 1.0]; 3]);
        mesh.insert_attribute(
            Mesh::ATTRIBUTE_UV_0,
            vec![[0.0f32, 0.0], [1.0, 0.0], [0.0, 1.0]],
        );
        mesh.insert_indices(Indices::U16(vec![0, 1, 2]));
        let material = FileMaterial {
            base_color: [0.5, 0.25, 0.125, 1.0],
            metallic: 0.0,
            roughness: 0.75,
            emissive: [0.0; 3],
            emissive_strength: 1.0,
            alpha: FileAlpha::Opaque,
            double_sided: false,
            unlit: false,
            reflectance: 0.5,
        };
        let bytes = encode_glb(&mesh, &Layout::Single, &material).unwrap();
        assert_eq!(
            sha256_hex(&bytes),
            GOLDEN,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
    }

    const GOLDEN: &str = "c29c1731358f0f66af2c19840db5af8b7dbe531226fa236cce35dae0deba2641";

    #[test]
    fn a_material_round_trips_through_its_file() {
        let mat = StandardMaterial {
            base_color: Color::srgba(0.8, 0.1, 0.4, 0.5),
            metallic: 0.3,
            perceptual_roughness: 0.4,
            emissive: LinearRgba::rgb(4.0, 2.0, 0.0),
            alpha_mode: AlphaMode::Mask(0.25),
            double_sided: true,
            unlit: true,
            reflectance: 0.2,
            ..default()
        };
        let (file, dropped) = FileMaterial::from_standard(&mat);
        assert!(dropped.is_empty());
        let bytes = encode_glb(&triangle(3), &Layout::Single, &file).unwrap();
        let root = glb_json(&bytes).unwrap();
        let back = material_from_json(&root["materials"][0]);
        assert_eq!(back, file);
        let used = root["extensionsUsed"].as_array().unwrap().len();
        assert_eq!(used, 3);
        let std = back.to_standard();
        // As Bevy's loader has it: the strength scales the alpha too.
        assert_eq!(std.emissive, LinearRgba::rgb(1.0, 0.5, 0.0) * 4.0);
        assert_eq!(std.cull_mode, None);
        assert!((std.reflectance - 0.2).abs() < 1e-6);
        let c = std.base_color.to_srgba();
        assert!((c.red - 0.8).abs() < 1e-4 && (c.alpha - 0.5).abs() < 1e-6);
    }

    #[test]
    fn what_a_file_cannot_say_is_reported() {
        let (file, dropped) = FileMaterial::from_standard(&StandardMaterial {
            alpha_mode: AlphaMode::Add,
            reflectance: 0.9,
            ..default()
        });
        assert_eq!(dropped, vec![Dropped::AlphaAdd, Dropped::Reflectance(0.9)]);
        assert_eq!(file.alpha, FileAlpha::Blend);
        assert_eq!(file.reflectance, 0.5);
        let (_, dropped) = FileMaterial::from_standard(&StandardMaterial {
            alpha_mode: AlphaMode::Multiply,
            ..default()
        });
        assert_eq!(dropped, vec![Dropped::AlphaMultiply]);
    }

    #[test]
    fn hash_names_are_64_lowercase_hex_and_flat() {
        let d = sha256_hex(b"x");
        assert!(is_hash_named(&stored_name(&d)));
        assert_eq!(digest_of(&stored_name(&d)), Some(d.as_str()));
        assert!(!is_hash_named(&format!("meshes/{d}.glb")));
        assert!(!is_hash_named(&stored_name(&d.to_uppercase())));
        assert!(!is_hash_named("rock.glb"));
        assert!(!is_hash_named(&format!("{}.glb", &d[..63])));
    }

    #[test]
    fn storing_twice_writes_once_and_repairs_a_bad_copy() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = encode_glb(&triangle(4), &Layout::Single, &green()).unwrap();
        let a = store(&bytes, dir.path()).unwrap();
        assert_eq!(a.name, stored_name(&a.sha256));
        assert_eq!(a.sha256, sha256_hex(&bytes));
        let path = dir.path().join(&a.name);
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .append(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let b = store(&bytes, dir.path()).unwrap();
        assert_eq!(a, b);
        let touched = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert!(touched > old, "a reused file is touched");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        std::fs::write(&path, b"broken").unwrap();
        store(&bytes, dir.path()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn the_sweep_removes_only_old_stored_files() {
        let dir = tempfile::tempdir().unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(40 * 86_400);
        let stale = store(b"stale", dir.path()).unwrap();
        let fresh = store(b"fresh", dir.path()).unwrap();
        let other = dir.path().join("notes.txt");
        std::fs::write(&other, b"keep").unwrap();
        for p in [dir.path().join(&stale.name), other.clone()] {
            std::fs::File::options()
                .append(true)
                .open(&p)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        let removed = sweep(dir.path(), std::time::Duration::from_secs(30 * 86_400));
        assert_eq!(removed, 1);
        assert!(!dir.path().join(&stale.name).exists());
        assert!(dir.path().join(&fresh.name).exists());
        assert!(other.exists());
    }
}
