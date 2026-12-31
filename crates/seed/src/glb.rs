//! glTF 2.0 binary files, written from coloured triangles. The one format
//! every reader of a `.world` package takes a mesh in.
//!
//! The same content is the same bytes: members sorted, numbers written the
//! shortest way that reads back, nothing about the time or the machine.

use serde_json::{Value, json};

use crate::soup::{Soup, V3};

/// How a run of triangles takes light. Its colour is at its corners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Finish {
    pub roughness: f64,
    pub metallic: f64,
    /// Light it gives off, 1 as bright as a white wall in the sun.
    pub glow: V3,
    /// Its corners' alpha counts.
    pub clear: bool,
}

impl Default for Finish {
    fn default() -> Self {
        Self {
            roughness: 0.95,
            metallic: 0.0,
            glow: [0.0; 3],
            clear: false,
        }
    }
}

/// A place a mesh is drawn at.
#[derive(Clone, Debug)]
pub struct Node {
    pub mesh: usize,
    pub at: V3,
    /// x, y, z, w.
    pub turn: [f64; 4],
    pub scale: V3,
}

impl Node {
    pub fn of(mesh: usize) -> Self {
        Self {
            mesh,
            at: [0.0; 3],
            turn: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        }
    }
}

/// A number at the precision it is worth, so it is short to write.
pub fn short(v: f64, step: f64) -> f64 {
    let v = (v / step + 0.5).floor() * step;
    // Back to the nearest tidy decimal: 0.30000000000000004 is 0.3.
    let digits = (1.0 / step + 0.5).floor();
    (v * digits + 0.5).floor() / digits
}

/// A file of these meshes, each a list of coloured triangles and how they
/// take light, drawn at these places.
pub fn write(meshes: &[Vec<(Soup, Finish)>], nodes: &[Node]) -> Vec<u8> {
    let mut bytes: Vec<u8> = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut finishes: Vec<Finish> = Vec::new();
    let mut view = |bytes: &mut Vec<u8>, data: &[u8], target: u32| {
        views.push(json!({
            "buffer": 0,
            "byteOffset": bytes.len(),
            "byteLength": data.len(),
            "target": target,
        }));
        bytes.extend_from_slice(data);
        while !bytes.len().is_multiple_of(4) {
            bytes.push(0);
        }
        views.len() - 1
    };
    let mesh_list: Vec<Value> = meshes
        .iter()
        .map(|runs| {
            let primitives: Vec<Value> = runs
                .iter()
                .filter(|(soup, _)| !soup.is_empty())
                .map(|(soup, finish)| {
                    let material = finishes
                        .iter()
                        .position(|f| f == finish)
                        .unwrap_or_else(|| {
                            finishes.push(*finish);
                            finishes.len() - 1
                        });
                    let mut data = Vec::with_capacity(soup.at.len() * 12);
                    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
                    for p in &soup.at {
                        for i in 0..3 {
                            lo[i] = lo[i].min(p[i]);
                            hi[i] = hi[i].max(p[i]);
                            data.extend(p[i].to_le_bytes());
                        }
                    }
                    let at = view(&mut bytes, &data, 34962);
                    accessors.push(json!({
                        "bufferView": at,
                        "componentType": 5126,
                        "count": soup.at.len(),
                        "type": "VEC3",
                        "min": lo.map(f64::from),
                        "max": hi.map(f64::from),
                    }));
                    let position = accessors.len() - 1;
                    let data: Vec<u8> = soup
                        .color
                        .iter()
                        .flatten()
                        .flat_map(|c| c.to_le_bytes())
                        .collect();
                    let at = view(&mut bytes, &data, 34962);
                    accessors.push(json!({
                        "bufferView": at,
                        "componentType": 5123,
                        "normalized": true,
                        "count": soup.color.len(),
                        "type": "VEC4",
                    }));
                    let color = accessors.len() - 1;
                    let (data, kind): (Vec<u8>, u32) = if soup.at.len() < 65535 {
                        (
                            soup.index
                                .iter()
                                .flat_map(|&i| (i as u16).to_le_bytes())
                                .collect(),
                            5123,
                        )
                    } else {
                        (
                            soup.index.iter().flat_map(|i| i.to_le_bytes()).collect(),
                            5125,
                        )
                    };
                    let at = view(&mut bytes, &data, 34963);
                    accessors.push(json!({
                        "bufferView": at,
                        "componentType": kind,
                        "count": soup.index.len(),
                        "type": "SCALAR",
                    }));
                    json!({
                        "attributes": {"POSITION": position, "COLOR_0": color},
                        "indices": accessors.len() - 1,
                        "material": material,
                        "mode": 4,
                    })
                })
                .collect();
            json!({"primitives": primitives})
        })
        .collect();

    let mut bright = false;
    let materials: Vec<Value> = finishes
        .iter()
        .map(|f| {
            let mut m = json!({
                "doubleSided": true,
                "pbrMetallicRoughness": {
                    "metallicFactor": f.metallic,
                    "roughnessFactor": f.roughness,
                },
            });
            let most = f.glow.into_iter().fold(0.0, f64::max);
            if most > 0.0 {
                m["emissiveFactor"] = json!(f.glow.map(|v| short(v / most, 1e-4)));
                m["extensions"] = json!({
                    "KHR_materials_emissive_strength": {"emissiveStrength": short(most, 1e-3)},
                });
                bright = true;
            }
            if f.clear {
                m["alphaMode"] = json!("BLEND");
            }
            m
        })
        .collect();
    let node_list: Vec<Value> = nodes
        .iter()
        .map(|n| {
            let mut out = json!({"mesh": n.mesh});
            if n.at != [0.0; 3] {
                out["translation"] = json!(n.at.map(|v| short(v, 1e-3)));
            }
            if n.turn != [0.0, 0.0, 0.0, 1.0] {
                out["rotation"] = json!(n.turn.map(|v| short(v, 1e-5)));
            }
            if n.scale != [1.0; 3] {
                out["scale"] = json!(n.scale.map(|v| short(v, 1e-3)));
            }
            out
        })
        .collect();
    let mut doc = json!({
        "asset": {"version": "2.0", "generator": "localgpt-seed"},
        "scene": 0,
        "scenes": [{"nodes": (0..nodes.len()).collect::<Vec<_>>()}],
        "nodes": node_list,
        "meshes": mesh_list,
        "materials": materials,
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [{"byteLength": bytes.len()}],
    });
    if bright {
        doc["extensionsUsed"] = json!(["KHR_materials_emissive_strength"]);
    }
    let mut text = doc.to_string().into_bytes();
    while !text.len().is_multiple_of(4) {
        text.push(b' ');
    }

    let mut out = Vec::with_capacity(28 + text.len() + bytes.len());
    out.extend(b"glTF");
    out.extend(2u32.to_le_bytes());
    out.extend((28 + text.len() as u32 + bytes.len() as u32).to_le_bytes());
    out.extend((text.len() as u32).to_le_bytes());
    out.extend(b"JSON");
    out.extend(&text);
    out.extend((bytes.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(&bytes);
    out
}
