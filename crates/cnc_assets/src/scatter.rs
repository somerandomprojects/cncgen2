//! Terrain mesh scattering: small meshes (grass, plants, small trees, rubble, branches) the engine
//! strews over painted terrain areas.
//!
//! What is scattered is in the terrain's `.visual` resource, a packed copy of its `TerrainData`
//! (the EBX instances of `TerrainMeshScatteringType` carry no fields in this build):
//! - a 0x40-byte header, then the default surface shader's name (NUL-terminated);
//! - a `u32` count of terrain layers, then per layer a flag byte and a `u32` mesh count followed
//!   by that many `(mesh name, 116-byte settings)` records. Textured layers have no meshes; a
//!   scattering layer's id is its index here, the same id its density masks carry in the
//!   streaming tree's coverage blocks (`terrain.rs`).
//!
//! The settings record, by offset (the rest is not decoded):
//! - 4: density per quality level, low to ultra (instances per m² where the mask is full);
//! - 53, 61: smallest and largest scale (57, 65 repeat them);
//! - 69: how far an instance tilts from upright towards the terrain normal (0..1);
//! - 104: fraction of the cull distance where the fade-out starts; 109: cull distance in metres.
//!
//! Where instances go inside the painted area is the engine's own random pattern, which is not
//! in the data; here it is a hash of the terrain cell, so it is stable from run to run. Instances
//! are strewn at the densest preset's density, each with a rank; a preset keeps the share of them
//! its own density asks for ([`ScatterMesh::keeps`]), so a lower preset's are a subset of a higher
//! one's.

use anyhow::{Context, Result, ensure};
use bevy::prelude::{Quat, Transform, Vec3};

use crate::quality::Quality;
use crate::space;
use crate::terrain::Heightfield;

/// Resource type of a terrain `.visual`.
pub const RES_TERRAIN_VISUAL: u32 = 0x1CA3_8E06;

const HEADER: usize = 0x40;
const RECORD: usize = 116;

/// One mesh a scattering layer strews.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ScatterMesh {
    /// MeshSet resource name.
    pub mesh: String,
    /// Instances per m² at full mask, per quality level (low to ultra).
    pub density: [f32; 4],
    pub scale_min: f32,
    pub scale_max: f32,
    /// 0: upright; 1: along the terrain normal.
    pub normal_align: f32,
    pub cull_distance: f32,
    /// Fraction of `cull_distance` where instances start fading out.
    pub fade_start: f32,
}

impl ScatterMesh {
    /// The density instances are strewn at: the densest preset's.
    fn max_density(&self) -> f32 {
        self.density.into_iter().fold(0.0, f32::max)
    }

    /// Whether `quality` draws an instance of this mesh with this rank.
    pub fn keeps(&self, instance: &ScatterInstance, quality: Quality) -> bool {
        instance.rank * self.max_density() < self.density[quality.index()]
    }
}

/// A terrain layer that scatters meshes.
#[derive(Debug, Clone, PartialEq)]
pub struct ScatterLayer {
    /// Layer id, as the streaming tree's coverage blocks name it.
    pub layer: usize,
    pub meshes: Vec<ScatterMesh>,
}

fn cstring(d: &[u8], at: &mut usize) -> Result<String> {
    let len = d.get(*at..).and_then(|rest| rest.iter().position(|&b| b == 0)).context("unterminated string")?;
    let s = std::str::from_utf8(&d[*at..*at + len])?.to_owned();
    *at += len + 1;
    Ok(s)
}

fn take<const N: usize>(d: &[u8], at: &mut usize) -> Result<[u8; N]> {
    let bytes = d.get(*at..*at + N).context("terrain visual truncated")?;
    *at += N;
    Ok(bytes.try_into().expect("slice has N bytes"))
}

/// Decodes the scattering layers of a terrain `.visual` resource (layers without meshes are left out).
pub fn parse_visual(d: &[u8]) -> Result<Vec<ScatterLayer>> {
    let mut at = HEADER;
    cstring(d, &mut at).context("surface shader name")?;
    let count = u32::from_le_bytes(take(d, &mut at)?) as usize;
    ensure!(count <= 64, "terrain visual: implausible layer count {count}");
    let mut layers = Vec::new();
    for layer in 0..count {
        let [_flag] = take::<1>(d, &mut at)?;
        let n = u32::from_le_bytes(take(d, &mut at)?) as usize;
        ensure!(n <= 64, "terrain visual: implausible mesh count {n}");
        let mut meshes = Vec::with_capacity(n);
        for _ in 0..n {
            let name = cstring(d, &mut at)?;
            let r: [u8; RECORD] = take(d, &mut at)?;
            let f = |o: usize| f32::from_le_bytes(r[o..o + 4].try_into().expect("4 bytes"));
            meshes.push(ScatterMesh {
                mesh: name.to_lowercase(),
                density: [f(4), f(8), f(12), f(16)],
                scale_min: f(53),
                scale_max: f(61),
                normal_align: f(69),
                fade_start: f(104),
                cull_distance: f(109),
            });
        }
        if !meshes.is_empty() {
            layers.push(ScatterLayer { layer, meshes });
        }
    }
    Ok(layers)
}

/// A scattering layer's density mask on the heightfield's grid (row-major by game Z, 0..255).
pub struct LayerMask<'a> {
    pub layer: usize,
    pub mask: &'a [u8],
}

/// One scattered instance: `mesh` indexes the meshes passed to [`scatter`].
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ScatterInstance {
    pub mesh: u16,
    /// Bevy-space transform.
    pub transform: Transform,
    /// Uniform in 0..1: which presets draw it ([`ScatterMesh::keeps`]).
    pub rank: f32,
}

/// Stateless 32-bit hash (lowbias32) of a cell, a mesh and a draw.
fn hash(cell: u32, salt: u32) -> u32 {
    let mut x = cell ^ salt.wrapping_mul(0x9E37_79B9);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    x
}

fn unit(h: u32) -> f32 {
    (h >> 8) as f32 / (1u32 << 24) as f32
}

/// How many instances of a mesh a cell gets: the whole part of its expected count, plus one with
/// the fractional part's probability (`u` uniform in 0..1).
fn cell_count(expected: f32, u: f32) -> u32 {
    let whole = expected.floor();
    whole as u32 + u32::from(u < expected - whole)
}

/// Strews every layer's meshes over its mask. `meshes[i]` is the global index of layer `i`'s
/// meshes in order; returned instances refer to those indices.
pub fn scatter(hf: &Heightfield, layers: &[ScatterLayer], masks: &[LayerMask], meshes: &[Vec<u16>]) -> Vec<ScatterInstance> {
    let mut out = Vec::new();
    let area = hf.cell * hf.cell;
    for (layer, ids) in layers.iter().zip(meshes) {
        let Some(mask) = masks.iter().find(|m| m.layer == layer.layer) else { continue };
        for (i, &value) in mask.mask.iter().enumerate().filter(|(_, v)| **v > 0) {
            let (row, col) = (i / hf.size, i % hf.size);
            let coverage = f32::from(value) / 255.0;
            for (m, (def, &id)) in layer.meshes.iter().zip(ids).enumerate() {
                let salt = ((layer.layer as u32) << 8) | m as u32;
                let count = cell_count(def.max_density() * coverage * area, unit(hash(i as u32, salt)));
                for k in 0..count {
                    let h = |n: u32| unit(hash(i as u32, salt ^ ((k + 1) << 12) ^ (n << 20)));
                    // Game-space position inside the cell.
                    let x = hf.origin.x + (col as f32 + h(1)) * hf.cell;
                    let z = hf.origin.y + (row as f32 + h(2)) * hf.cell;
                    let scale = def.scale_min + (def.scale_max - def.scale_min) * h(3);
                    let yaw = Quat::from_rotation_y(h(4) * std::f32::consts::TAU);
                    let tilt = Quat::from_rotation_arc(Vec3::Y, Vec3::Y.lerp(normal_bevy(hf, x, z), def.normal_align).normalize());
                    out.push(ScatterInstance {
                        mesh: id,
                        transform: Transform {
                            translation: space::vec3(Vec3::new(x, hf.height_at(x, z), z)),
                            rotation: tilt * yaw,
                            scale: Vec3::splat(scale),
                        },
                        rank: h(5),
                    });
                }
            }
        }
    }
    out
}

/// Terrain normal in Bevy space at a game-space XZ position.
fn normal_bevy(hf: &Heightfield, x: f32, z: f32) -> Vec3 {
    let d = hf.cell;
    let dx = (hf.height_at(x + d, z) - hf.height_at(x - d, z)) / (2.0 * d);
    let dz = (hf.height_at(x, z + d) - hf.height_at(x, z - d)) / (2.0 * d);
    space::vec3(Vec3::new(-dx, 1.0, -dz).normalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::Vec2;

    /// A `.visual` with the given layers, laid out as the format description says.
    fn visual(layers: &[&[(&str, [f32; 4], f32, f32, f32)]]) -> Vec<u8> {
        let mut d = vec![0u8; HEADER];
        d.extend_from_slice(b"Levels/X/DefaultTerrainSurfaceShader\0");
        d.extend_from_slice(&(layers.len() as u32).to_le_bytes());
        for meshes in layers {
            d.push(u8::from(meshes.is_empty()));
            d.extend_from_slice(&(meshes.len() as u32).to_le_bytes());
            for (name, density, scale_min, scale_max, cull) in meshes.iter() {
                d.extend_from_slice(name.as_bytes());
                d.push(0);
                let mut r = [0u8; RECORD];
                let mut put = |o: usize, v: f32| r[o..o + 4].copy_from_slice(&v.to_le_bytes());
                for (k, v) in density.iter().enumerate() {
                    put(4 + 4 * k, *v);
                }
                put(53, *scale_min);
                put(57, *scale_min);
                put(61, *scale_max);
                put(65, *scale_max);
                put(69, 0.5);
                put(104, 0.9);
                put(109, *cull);
                d.extend_from_slice(&r);
            }
        }
        d
    }

    #[test]
    fn layers_are_numbered_by_position_and_textured_ones_dropped() {
        let d = visual(&[
            &[],
            &[],
            &[("_rts/A_Mesh", [0.0, 0.01, 0.02, 0.04], 0.5, 1.5, 300.0), ("_rts/B_Mesh", [0.1; 4], 1.0, 1.0, 150.0)],
            &[("_rts/C_Mesh", [1.0; 4], 2.0, 3.0, 300.0)],
        ]);
        let layers = parse_visual(&d).unwrap();
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[0].layer, 2);
        assert_eq!(layers[1].layer, 3);
        let a = &layers[0].meshes[0];
        assert_eq!(a.mesh, "_rts/a_mesh");
        assert_eq!(a.density, [0.0, 0.01, 0.02, 0.04]);
        assert_eq!((a.scale_min, a.scale_max, a.normal_align, a.fade_start, a.cull_distance), (0.5, 1.5, 0.5, 0.9, 300.0));
        assert_eq!(layers[0].meshes[1].cull_distance, 150.0);
        assert_eq!(layers[1].meshes[0].mesh, "_rts/c_mesh");
    }

    #[test]
    fn truncated_visual_is_an_error() {
        let d = visual(&[&[("_rts/A_Mesh", [1.0; 4], 1.0, 1.0, 300.0)]]);
        assert!(parse_visual(&d[..d.len() - 1]).is_err());
    }

    #[test]
    fn cell_count_keeps_the_expected_value() {
        assert_eq!(cell_count(0.0, 0.0), 0);
        assert_eq!(cell_count(0.25, 0.2), 1);
        assert_eq!(cell_count(0.25, 0.3), 0);
        assert_eq!(cell_count(2.5, 0.9), 2);
        assert_eq!(cell_count(2.5, 0.1), 3);
    }

    fn flat(size: usize, height: f32) -> Heightfield {
        Heightfield { origin: Vec2::new(-100.0, -100.0), cell: 1.0, size, heights: vec![height; size * size] }
    }

    fn layer(density: f32, scale: (f32, f32)) -> ScatterLayer {
        let mesh = ScatterMesh {
            mesh: "m".into(),
            density: [0.0, 0.0, 0.0, density],
            scale_min: scale.0,
            scale_max: scale.1,
            normal_align: 0.0,
            cull_distance: 300.0,
            fade_start: 0.9,
        };
        ScatterLayer { layer: 5, meshes: vec![mesh] }
    }

    #[test]
    fn instance_count_follows_density_and_mask() {
        let hf = flat(201, 3.0);
        let full = vec![255u8; 201 * 201];
        let half = vec![128u8; 201 * 201];
        let count = |mask: &[u8], density: f32| scatter(&hf, &[layer(density, (1.0, 1.0))], &[LayerMask { layer: 5, mask }], &[vec![7]]).len() as f32;
        let cells = (201 * 201) as f32;
        // Binomial with p = 0.1: the relative error over 40k cells is well under 5%.
        assert!((count(&full, 0.1) / (cells * 0.1) - 1.0).abs() < 0.05);
        assert!((count(&half, 0.1) / (cells * 0.1 * 128.0 / 255.0) - 1.0).abs() < 0.05);
        assert!((count(&full, 2.0) / (cells * 2.0) - 1.0).abs() < 0.05);
        // Another layer id's mask scatters nothing.
        assert!(scatter(&hf, &[layer(1.0, (1.0, 1.0))], &[LayerMask { layer: 6, mask: &full }], &[vec![7]]).is_empty());
    }

    #[test]
    fn each_preset_keeps_its_own_density_and_lower_ones_a_subset() {
        // Monsoon's `afri_cf_tree_marulascatter_04` (0.1 per m² up to medium, 1.0 from high) and
        // `_01` (0.1 at every preset).
        let hf = flat(201, 3.0);
        let full = vec![255u8; 201 * 201];
        let mut monsoon = layer(0.0, (0.25, 0.5));
        monsoon.meshes[0].density = [0.1, 0.1, 1.0, 1.0];
        monsoon.meshes.push(ScatterMesh { density: [0.1; 4], ..monsoon.meshes[0].clone() });
        let defs = monsoon.meshes.clone();
        let all = scatter(&hf, &[monsoon], &[LayerMask { layer: 5, mask: &full }], &[vec![0, 1]]);
        let cells = (201 * 201) as f32;
        let kept = |mesh: u16, q: Quality| all.iter().filter(|i| i.mesh == mesh && defs[usize::from(mesh)].keeps(i, q)).collect::<Vec<_>>();
        for (q, density_04) in [(Quality::Low, 0.1), (Quality::Medium, 0.1), (Quality::High, 1.0), (Quality::Ultra, 1.0)] {
            for (mesh, density) in [(0, density_04), (1, 0.1)] {
                let n = kept(mesh, q).len() as f32;
                assert!((n / (cells * density) - 1.0).abs() < 0.05, "mesh {mesh} {q:?}: {n}");
            }
        }
        assert!(kept(0, Quality::Medium).iter().all(|i| defs[0].keeps(i, Quality::High)));
    }

    #[test]
    fn instances_sit_on_the_terrain_within_their_cell_and_scale_range() {
        let hf = flat(11, 3.0);
        let mut mask = vec![0u8; 11 * 11];
        // Game cell (col 4, row 2) only.
        mask[2 * 11 + 4] = 255;
        let found = scatter(&hf, &[layer(5.0, (0.5, 0.8))], &[LayerMask { layer: 5, mask: &mask }], &[vec![7]]);
        assert_eq!(found.len(), 5);
        for i in found {
            assert_eq!(i.mesh, 7);
            let t = i.transform.translation;
            // Game x in [-96, -95] and z in [-98, -97] are Bevy x in [95, 96] and z in [97, 98].
            assert!((95.0..=96.0).contains(&t.x), "x {}", t.x);
            assert!((97.0..=98.0).contains(&t.z), "z {}", t.z);
            assert!((t.y - 3.0).abs() < 1e-5);
            assert!((0.5..=0.8).contains(&i.transform.scale.x));
            // Upright: yaw only.
            assert!((i.transform.rotation * Vec3::Y - Vec3::Y).length() < 1e-5);
        }
    }
}
