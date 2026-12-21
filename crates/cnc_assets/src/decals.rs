//! Terrain decals: the roads, tracks and ground markings a level's `.decals` resource bakes from
//! its `RoadData` splines, drawn the way the game draws them.
//!
//! Resource layout (little-endian, packed):
//! - header: `f32` (120), three `u32`, one `u8`, then the record count `u32`;
//! - per record: the surface shader's name (NUL-terminated), `u16` 0, `u32` first index,
//!   `u32` triangle count, the decal's bounds (6 × `f32`), its terrain tile's bounds (6 × `f32`),
//!   an `f32`, `u32` vertex byte offset, `u32` vertex byte size, `u8` tangent-space flag, the
//!   vertex byte offset again, `u8`, then three `u8` flags;
//! - the vertex buffer's byte size and the index buffer's byte size (`u32` each), the vertices,
//!   the `u32` indices (relative to their record's first vertex);
//! - the lakes: their record count `u32`, records and buffers laid out as the decals' are.
//!
//! A vertex is 28 bytes: game-space position (3 × `f32`), uv (2 × `f32`) and four halves the
//! surface shader weighs its layers with (equal on most decals, they fade it out at the ribbon's
//! ends and edges); with the tangent-space flag it is 44: position, two half4 tangent-frame
//! attributes, uv, then the four halves (the captured input layouts of `RoadData` decal draws). A lake
//! vertex is 36 bytes of halves: position, normal and tangent (half4 each), uv (half2) and a
//! colour (half4, white in every shipped level).
//!
//! The game draws them after its G-buffer pass into the normal (RT0) and gamma-2 albedo (RT1)
//! targets, premultiplied (`One`, `InvSrcAlpha`, colour channels only), depth tested against the
//! scene and nudged up 2 cm (`heightmapDecalOffsetY`). Each surface shader is a compiled shader
//! graph; [`shader`] has the ones the levels use, read from their disassembly (the level
//! `shaderdb`s) and their textures matched by content against captures of the game's frame.
//!
//! Before them the same pass draws the static model group meshes whose material is
//! `props_decal` ([`crate::level::MeshDecal`], e.g. KapuKai's oil stain quads): the mesh's own
//! normal, its diffuse's square root, opacity the diffuse alpha times the material's `Opacity`
//! (DXBC c34a19a3, instanced by be5c5488), neither raised nor depth biased.

use std::collections::HashMap;
use std::num::NonZero;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use bevy::asset::{RenderAssetUsages, embedded_asset};
use bevy::core_pipeline::{Core3d, Core3dSystems};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::mesh::{VertexAttributeValues, VertexBufferLayout};
use bevy::prelude::{
    App, AssetServer, Assets, Camera, Camera3d, Commands, Handle, Image, IntoScheduleConfigs, LinearRgba, Mesh, Plugin, PostUpdate, Query, Res,
    ResMut, Resource, Shader, Vec3, Vec4, With, default, warn,
};
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, uniform_buffer_sized};
use bevy::render::render_resource::{
    BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, BlendComponent, BlendFactor, BlendOperation, BlendState, Buffer,
    BufferInitDescriptor, BufferUsages, CachedRenderPipelineId, ColorTargetState, ColorWrites, CompareFunction, DepthStencilState, Extent3d,
    FragmentState, IndexFormat, LoadOp, MultisampleState, Operations, PipelineCache, RenderPassColorAttachment, RenderPassDescriptor,
    RenderPipelineDescriptor, SamplerBindingType, ShaderStages, StoreOp, TextureDimension, TextureFormat, TextureSampleType, VertexAttribute,
    VertexFormat, VertexState, VertexStepMode,
};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::texture::GpuImage;
use bevy::render::view::{ExtractedView, ViewDepthStencilTexture};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::ShaderRef;

use crate::fb::Archive;
use crate::fbassets::{self, MaterialDb};
use crate::level::MeshDecal;
use crate::space;
use crate::terrain::Heightfield;

/// Resource type of a terrain's `.decals`.
pub const RES_DECALS: u32 = 0x15E1_F32E;

/// One decal vertex, game space.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DecalVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    /// The four halves the surface shader weighs opacity and its masks with ([`DecalMode`]).
    pub fade: [f32; 4],
}

/// A run of triangles of one surface shader.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DecalRecord {
    /// The shader's name without its path, lowercase, e.g. `tr_sand_red_02`.
    pub shader: String,
    pub first_index: u32,
    pub index_count: u32,
    /// Where this record's vertices start in [`DecalSet::vertices`]; its indices count from here.
    pub base_vertex: u32,
    pub vertex_count: u32,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct DecalSet {
    /// In the game's draw order.
    pub records: Vec<DecalRecord>,
    pub vertices: Vec<DecalVertex>,
    pub indices: Vec<u32>,
    /// The terrain's water surfaces, drawn by [`crate::water`].
    pub lakes: Vec<Lake>,
}

/// One water surface, game space.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Lake {
    /// The water shader's name without its path, lowercase, e.g. `tw_kapukaiwater_mild`.
    pub shader: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub tangents: Vec<[f32; 3]>,
    /// Triangles over this lake's own vertices.
    pub indices: Vec<u32>,
}

struct Reader<'a> {
    d: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let s = self.d.get(self.at..self.at + n).with_context(|| format!("decals end at {} reading {n} bytes", self.at))?;
        self.at += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn cstr(&mut self) -> Result<String> {
        let len = self.d[self.at..].iter().position(|&b| b == 0).context("unterminated shader name")?;
        let s = String::from_utf8_lossy(&self.d[self.at..self.at + len]).into_owned();
        self.at += len + 1;
        Ok(s)
    }
}

fn f32_at(b: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// A record's raw fields, before its vertices are decoded.
struct RawRecord {
    shader: String,
    first_index: u32,
    triangles: u32,
    vertex_offset: u32,
    vertex_size: u32,
    tangent_space: bool,
}

impl RawRecord {
    /// This record's vertex bytes (in `stride`-byte vertices) and its own indices.
    fn slices<'a>(&self, vb: &'a [u8], indices: &'a [u32], stride: usize) -> Result<(&'a [u8], &'a [u32])> {
        let (start, size) = (self.vertex_offset as usize, self.vertex_size as usize);
        if size % stride != 0 || start + size > vb.len() {
            bail!("record of {} has {size} vertex bytes at {start}, not {stride}-byte vertices", self.shader);
        }
        let (first, n) = (self.first_index as usize, self.triangles as usize * 3);
        let Some(own) = indices.get(first..first + n) else {
            bail!("record of {} indexes past the index buffer", self.shader);
        };
        ensure!(own.iter().all(|&i| (i as usize) < size / stride), "record of {} indexes past its vertices", self.shader);
        Ok((&vb[start..start + size], own))
    }
}

/// `count` records, then the vertex and index buffers they share. An empty section has no
/// buffers: the front end's terrain is the header, a decal count of 0 and a lake count of 0.
fn read_section<'a>(r: &mut Reader<'a>, count: usize) -> Result<(Vec<RawRecord>, &'a [u8], Vec<u32>)> {
    if count == 0 {
        return Ok((Vec::new(), &[], Vec::new()));
    }
    let mut raw = Vec::with_capacity(count);
    for _ in 0..count {
        let shader = r.cstr()?;
        ensure!(r.u16()? == 0, "record at {} does not start with 0", r.at);
        let first_index = r.u32()?;
        let triangles = r.u32()?;
        for _ in 0..13 {
            r.f32()?;
        }
        let vertex_offset = r.u32()?;
        let vertex_size = r.u32()?;
        let tangent_space = r.u8()? != 0;
        ensure!(r.u32()? == vertex_offset, "record's two vertex offsets differ");
        r.take(4)?;
        let name = shader.rsplit('/').next().unwrap_or(&shader).to_ascii_lowercase();
        raw.push(RawRecord { shader: name, first_index, triangles, vertex_offset, vertex_size, tangent_space });
    }
    let vertex_bytes = r.u32()? as usize;
    let index_bytes = r.u32()? as usize;
    let vb = r.take(vertex_bytes)?;
    let ib = r.take(index_bytes)?;
    let indices = ib.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    Ok((raw, vb, indices))
}

/// Decodes a `.decals` resource.
pub fn parse(data: &[u8]) -> Result<DecalSet> {
    let mut r = Reader { d: data, at: 0 };
    r.take(17)?;
    let count = r.u32()? as usize;
    let (raw, vb, indices) = read_section(&mut r, count)?;
    let mut set = DecalSet { indices, ..default() };
    for rec in raw {
        let stride = if rec.tangent_space { 44 } else { 28 };
        let (uv_at, fade_at) = if rec.tangent_space { (28, 36) } else { (12, 20) };
        let (vertices, _) = rec.slices(vb, &set.indices, stride)?;
        let base_vertex = set.vertices.len() as u32;
        for v in vertices.chunks_exact(stride) {
            let fade = std::array::from_fn(|i| half::f16::from_le_bytes([v[fade_at + 2 * i], v[fade_at + 2 * i + 1]]).to_f32());
            set.vertices.push(DecalVertex {
                position: [f32_at(v, 0), f32_at(v, 4), f32_at(v, 8)],
                uv: [f32_at(v, uv_at), f32_at(v, uv_at + 4)],
                fade,
            });
        }
        let vertex_count = (vertices.len() / stride) as u32;
        set.records.push(DecalRecord { shader: rec.shader, first_index: rec.first_index, index_count: rec.triangles * 3, base_vertex, vertex_count });
    }
    let count = r.u32()? as usize;
    let (raw, vb, indices) = read_section(&mut r, count)?;
    for rec in raw {
        let (vertices, own) = rec.slices(vb, &indices, LAKE_STRIDE)?;
        let half3 = |v: &[u8], at: usize| std::array::from_fn(|i| half::f16::from_le_bytes([v[at + 2 * i], v[at + 2 * i + 1]]).to_f32());
        let mut lake = Lake { shader: rec.shader, indices: own.to_vec(), ..default() };
        for v in vertices.chunks_exact(LAKE_STRIDE) {
            lake.positions.push(half3(v, 0));
            lake.normals.push(half3(v, 8));
            lake.tangents.push(half3(v, 16));
        }
        set.lakes.push(lake);
    }
    Ok(set)
}

const LAKE_STRIDE: usize = 36;

/// How a surface shader colours its decal; texture names are under `_rts/art/shaders/`.
#[derive(Debug, Clone, PartialEq)]
pub struct DecalShader {
    /// Diffuse texture and its uv scale.
    pub albedo: (String, [f32; 2]),
    pub mode: DecalMode,
    /// Normal map (two channels) and its uv scale; without one the decal takes the terrain's normal.
    pub normal: Option<(String, [f32; 2])>,
}

/// `fade` is the vertex's four halves ([`DecalVertex::fade`]).
#[derive(Debug, Clone, PartialEq)]
pub enum DecalMode {
    /// Opacity the diffuse alpha × `fade.x`.
    Alpha,
    /// The same, then a Photoshop overlay of this colour mixed in at 90%.
    AlphaOverlay([f32; 3]),
    /// Opacity a mask's alpha (uv scale 1) × `fade.w`; the mask's blue × `fade.z` moves the
    /// colour towards a second diffuse texture at its own uv scale.
    MaskLerp { mask: String, second: (String, [f32; 2]) },
    /// Opacity a mask's alpha × `fade.w`; the mask's red × `fade.x` darkens the diffuse towards black.
    MaskDarken { mask: String },
    /// Opacity the diffuse's red, green and blue weighted by `fade.x`, `fade.y`, `fade.z` and
    /// summed; the colour black: three dirt masks in one texture.
    ChannelDarken,
    /// Opacity the diffuse alpha × a constant; `fade` unused.
    ConstantAlpha(f32),
}

/// The surface shaders of the KapuKai and Monsoon decals. Disassembly in the level shaderdbs
/// (DXBC checksums of the captured draws): `TR_Sand_Red_01` 6681c908 (Texture4, Texture5 at
/// uv × 2, Texture7 mask .z/.w, Texture6 normal), `TR_Sand_Red_06` 65719cfa (Texture4 and
/// Texture6 at uv × (1, 2), Texture2 mask .x/.w), `TR_Sand_Red_02` 535f546f and
/// `TR_Farmland_Red_01` e5859739 (diffuse alpha, normal), `TR_Sand_Red_05` 4f8ac425 and
/// `TR_Sand_Red_03` 2d211a2e (diffuse alpha only), `TR_Sand_Red_03_A` 60a4d41e (diffuse alpha,
/// overlay of (0.06, 0.023, 0.004)). Monsoon's base dressing reuses some of these graphs with its
/// own textures: `TD_DamagedFloor_09` e5859739, `TD_EU_Base_Decal_10`/`_22` 4f8ac425; and adds
/// `TD_DamagedFloor_11` c582b109 (diffuse alpha and normal at uv × (1, 2)), `TD_Branches_02`
/// 9af01c42 (clay diffuse and normal, an oil stain as the .x/.w mask), `TR_Tarmac_Dirt_02`
/// 0f55bbfd (channel-weighted dirt), and the oil stains `QuadDecal_OilStain_NN`,
/// `TD_Oilstain_09_50` a6d379a4 and `TD_EU_Base_Decal_07` 5de7df44 (diffuse alpha × 0.2).
pub fn shader(name: &str) -> Option<DecalShader> {
    const ONE: [f32; 2] = [1.0, 1.0];
    const TALL: [f32; 2] = [1.0, 2.0];
    let terrain = |t: &str| format!("terrain/textures/{t}");
    let base = |t: &str| format!("terrain/decals/{t}");
    let oil = |n: &str| format!("terraindecals/oilstains/td_oilstain_{n}_di");
    let alpha = |albedo: String, normal: Option<String>, scale: [f32; 2]| DecalShader {
        albedo: (albedo, scale),
        mode: DecalMode::Alpha,
        normal: normal.map(|n| (n, scale)),
    };
    let s = match name {
        "tr_sand_red_01" => DecalShader {
            albedo: (terrain("tr_sand_red_01_di"), ONE),
            mode: DecalMode::MaskLerp { mask: terrain("tr_sand_rgbm_01__di"), second: (terrain("tr_sand_03_d"), [2.0, 2.0]) },
            normal: Some((terrain("tr_sand_red_01_nm"), ONE)),
        },
        "tr_sand_red_06" => DecalShader {
            albedo: (terrain("tr_sand_red_06_di"), TALL),
            mode: DecalMode::MaskDarken { mask: terrain("tr_sand_rgbm_01__di") },
            normal: Some((terrain("tr_sand_red_06_nm"), TALL)),
        },
        "tr_sand_red_02" | "tr_farmland_red_01" | "td_damagedfloor_09" => {
            alpha(terrain(&format!("{name}_di")), Some(terrain(&format!("{name}_nm"))), ONE)
        }
        "td_damagedfloor_11" => alpha(terrain("td_damagedfloor_11_di"), Some(terrain("td_damagedfloor_11_nm")), TALL),
        "tr_sand_red_05" | "tr_sand_red_03" => alpha(terrain(&format!("{name}_di")), None, ONE),
        "td_eu_base_decal_10" | "td_eu_base_decal_22" => alpha(base(&format!("{name}_di")), None, ONE),
        "tr_sand_red_03_a" => {
            DecalShader { albedo: (terrain("tr_sand_red_03_di"), ONE), mode: DecalMode::AlphaOverlay([0.06, 0.023, 0.004]), normal: None }
        }
        "td_branches_02" => DecalShader {
            albedo: (terrain("tt_clay_red_09_di"), ONE),
            mode: DecalMode::MaskDarken { mask: oil("15") },
            normal: Some((terrain("tt_clay_red_09_nm"), ONE)),
        },
        "tr_tarmac_dirt_02" => DecalShader { albedo: (terrain("tr_tarmac_rgbm_dirt_02__di"), ONE), mode: DecalMode::ChannelDarken, normal: None },
        "td_eu_base_decal_07" => DecalShader { albedo: (base("td_eu_base_decal_07_di"), ONE), mode: DecalMode::ConstantAlpha(0.2), normal: None },
        "td_oilstain_09_50" => DecalShader { albedo: (oil("09"), ONE), mode: DecalMode::ConstantAlpha(0.2), normal: None },
        _ => {
            let n = name.strip_prefix("quaddecal_oilstain_")?;
            DecalShader { albedo: (oil(n), ONE), mode: DecalMode::ConstantAlpha(0.2), normal: None }
        }
    };
    Some(s)
}

/// Loads a level's decals, if its terrain has any.
pub fn load(archive: &Archive, terrain_tree: &str) -> Result<DecalSet> {
    let name = format!("{}.decals", terrain_tree.trim_end_matches(".streamingtree"));
    if !archive.res.get(&name).is_some_and(|e| e.res_type == RES_DECALS) {
        return Ok(DecalSet::default());
    }
    let (_, d) = archive.read_res(&name)?;
    parse(&d).with_context(|| format!("parsing {name}"))
}

/// Screen-sized targets the decal pass draws into and the terrain reads: premultiplied encoded
/// normal (`n · 0.5 + 0.5`, Bevy space) and gamma-2 albedo in rgb, and in alpha what is left of
/// the surface underneath (the product of `1 − opacity`).
#[derive(Resource, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub struct DecalTargets {
    pub normal: Handle<Image>,
    pub albedo: Handle<Image>,
}

/// What the decal pass draws: the vertex data, each shader's textures, the heightfield.
#[derive(Resource, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub struct TerrainDecals {
    vertices: Arc<Vec<u8>>,
    indices: Arc<Vec<u8>>,
    /// Per shader: textures (albedo, second, mask, normal) and its parameters.
    shaders: Vec<([Handle<Image>; 4], DecalParams)>,
    /// (shader, first index, index count, base vertex)
    draws: Arc<Vec<(usize, u32, u32, i32)>>,
    heights: Handle<Image>,
    /// Game-space x, z of sample (0, 0), cell size, samples per side.
    height_grid: Vec4,
}

/// Per-shader uniform: see `decal.wesl`.
#[derive(Clone, Copy, Debug, Default)]
struct DecalParams {
    /// xy albedo uv scale, zw second albedo uv scale.
    scales: Vec4,
    /// xy normal uv scale, z mode ([`DecalParams::mode_id`]), w normal map.
    mode: Vec4,
    /// rgb overlay colour, w constant opacity.
    overlay: Vec4,
}

impl DecalParams {
    fn bytes(&self) -> Vec<u8> {
        [self.scales, self.mode, self.overlay].iter().flat_map(|v| v.to_array()).flat_map(f32::to_le_bytes).collect()
    }

    /// `decal.wesl`'s mode numbers; 6 is a mesh decal.
    fn mode_id(mode: &DecalMode) -> f32 {
        match mode {
            DecalMode::Alpha => 0.0,
            DecalMode::AlphaOverlay(_) => 1.0,
            DecalMode::MaskLerp { .. } => 2.0,
            DecalMode::MaskDarken { .. } => 3.0,
            DecalMode::ChannelDarken => 4.0,
            DecalMode::ConstantAlpha(_) => 5.0,
        }
    }
}

const MESH_DECAL_MODE: f32 = 6.0;

/// Floats per GPU vertex: Bevy-space position, uv, the four fade halves, and a Bevy-space normal
/// (zero for terrain decals, which take the heightfield's).
const VERTEX_FLOATS: usize = 12;

fn target_image() -> Image {
    let mut image = Image::new_target_texture(1, 1, TextureFormat::Rgba8Unorm, None);
    image.data = Some(vec![0, 0, 0, 255]);
    image
}

/// Builds the decal pass's data for a level: the mesh decals, then every terrain decal whose
/// shader [`shader`] knows; the rest is left out (logged once per shader).
pub fn prepare(
    archive: &Archive,
    set: &DecalSet,
    mesh_decals: &[MeshDecal],
    material_db: &MaterialDb,
    hf: &Heightfield,
    images: &mut Assets<Image>,
) -> (TerrainDecals, DecalTargets) {
    let targets = DecalTargets { normal: images.add(target_image()), albedo: images.add(target_image()) };
    let dummy = images.add(crate::terrain::solid_image([255, 255, 255, 255]));
    let sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        anisotropy_clamp: 4,
        ..ImageSamplerDescriptor::linear()
    });
    let mut texture = |path: &str, srgb: bool| -> Handle<Image> {
        match fbassets::load_texture(archive, path, srgb) {
            Ok(mut image) => {
                image.sampler = sampler.clone();
                images.add(image)
            }
            Err(e) => {
                warn!("decal texture {path}: {e:#}");
                dummy.clone()
            }
        }
    };
    let mut shaders = Vec::new();
    let mut draws = Vec::new();
    let mut vertices: Vec<f32> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    let mut mesh_slots: HashMap<(String, u32), usize> = HashMap::new();
    let mut geometry: HashMap<String, Vec<MeshDecalPart>> = HashMap::new();
    for decal in mesh_decals {
        let parts = geometry.entry(decal.mesh.clone()).or_insert_with(|| mesh_decal_parts(archive, material_db, &decal.mesh));
        let world = decal.transform.to_matrix();
        for part in parts.iter() {
            let Some(diffuse) = &part.diffuse else { continue };
            let slot = *mesh_slots.entry((diffuse.clone(), decal.opacity.to_bits())).or_insert_with(|| {
                let params = DecalParams {
                    scales: Vec4::new(1.0, 1.0, 1.0, 1.0),
                    mode: Vec4::new(1.0, 1.0, MESH_DECAL_MODE, 0.0),
                    overlay: Vec4::W * decal.opacity,
                };
                shaders.push(([texture(diffuse, true), dummy.clone(), dummy.clone(), dummy.clone()], params));
                shaders.len() - 1
            });
            let base = (vertices.len() / VERTEX_FLOATS) as i32;
            for ((p, n), uv) in part.positions.iter().zip(&part.normals).zip(&part.uvs) {
                let p = world.transform_point3(Vec3::from(*p));
                let n = world.transform_vector3(Vec3::from(*n)).normalize_or_zero();
                vertices.extend([p.x, p.y, p.z, uv[0], uv[1], 1.0, 1.0, 1.0, 1.0, n.x, n.y, n.z]);
            }
            draws.push((slot, indices.len() as u32, part.indices.len() as u32, base));
            indices.extend(&part.indices);
        }
    }

    let mut slots: HashMap<String, Option<usize>> = HashMap::new();
    let first_index = indices.len() as u32;
    let base_vertex = (vertices.len() / VERTEX_FLOATS) as i32;
    for rec in &set.records {
        let slot = *slots.entry(rec.shader.clone()).or_insert_with(|| {
            let Some(s) = shader(&rec.shader) else {
                warn!("terrain decals: no port of surface shader {}; its decals are left out", rec.shader);
                return None;
            };
            let mut tex = |name: &str, srgb: bool| texture(&format!("_rts/art/shaders/{name}"), srgb);
            let albedo = tex(&s.albedo.0, true);
            let (second, mask, scale2, overlay) = match &s.mode {
                DecalMode::AlphaOverlay(c) => (dummy.clone(), dummy.clone(), [1.0; 2], Vec3::from(*c).extend(0.0)),
                DecalMode::MaskLerp { mask, second } => (tex(&second.0, true), tex(mask, true), second.1, Vec4::ZERO),
                DecalMode::MaskDarken { mask } => (dummy.clone(), tex(mask, true), [1.0; 2], Vec4::ZERO),
                DecalMode::ConstantAlpha(a) => (dummy.clone(), dummy.clone(), [1.0; 2], Vec4::W * *a),
                DecalMode::Alpha | DecalMode::ChannelDarken => (dummy.clone(), dummy.clone(), [1.0; 2], Vec4::ZERO),
            };
            let (normal, nscale, has_normal) = match &s.normal {
                Some((n, scale)) => (tex(n, false), *scale, 1.0),
                None => (dummy.clone(), [1.0; 2], 0.0),
            };
            let params = DecalParams {
                scales: Vec4::new(s.albedo.1[0], s.albedo.1[1], scale2[0], scale2[1]),
                mode: Vec4::new(nscale[0], nscale[1], DecalParams::mode_id(&s.mode), has_normal),
                overlay,
            };
            shaders.push(([albedo, second, mask, normal], params));
            Some(shaders.len() - 1)
        });
        if let Some(slot) = slot {
            draws.push((slot, first_index + rec.first_index, rec.index_count, base_vertex + rec.base_vertex as i32));
        }
    }
    for v in &set.vertices {
        // The game raises terrain decals 2 cm off the ground (`heightmapDecalOffsetY`).
        let p = space::array(v.position) + Vec3::Y * RAISE;
        vertices.extend([p.x, p.y, p.z, v.uv[0], v.uv[1]]);
        vertices.extend(v.fade);
        vertices.extend([0.0; 3]);
    }
    indices.extend(&set.indices);

    let mut heights = Image::new(
        Extent3d { width: hf.size as u32, height: hf.size as u32, depth_or_array_layers: 1 },
        TextureDimension::D2,
        hf.heights.iter().flat_map(|h| h.to_le_bytes()).collect(),
        TextureFormat::R32Float,
        RenderAssetUsages::RENDER_WORLD,
    );
    heights.sampler =
        ImageSampler::Descriptor(ImageSamplerDescriptor { mag_filter: ImageFilterMode::Nearest, min_filter: ImageFilterMode::Nearest, ..default() });
    let decals = TerrainDecals {
        vertices: Arc::new(vertices.iter().flat_map(|f| f.to_le_bytes()).collect()),
        indices: Arc::new(indices.iter().flat_map(|i| i.to_le_bytes()).collect()),
        shaders,
        draws: Arc::new(draws),
        heights: images.add(heights),
        height_grid: Vec4::new(hf.origin.x, hf.origin.y, hf.cell, hf.size as f32),
    };
    (decals, targets)
}

const RAISE: f32 = 0.02;

/// One section of a mesh decal, in the mesh's own (Bevy) space.
struct MeshDecalPart {
    diffuse: Option<String>,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    indices: Vec<u32>,
}

fn mesh_decal_parts(archive: &Archive, material_db: &MaterialDb, name: &str) -> Vec<MeshDecalPart> {
    let set = match fbassets::load_mesh_set(archive, name) {
        Ok(set) => set,
        Err(e) => {
            warn!("mesh decal {name}: {e:#}");
            return Vec::new();
        }
    };
    let textures = material_db.mesh_textures(archive, name).unwrap_or_default();
    set.sections
        .into_iter()
        .filter_map(|section| {
            let m = &section.mesh;
            let (
                Some(VertexAttributeValues::Float32x3(positions)),
                Some(VertexAttributeValues::Float32x3(normals)),
                Some(VertexAttributeValues::Float32x2(uvs)),
            ) = (m.attribute(Mesh::ATTRIBUTE_POSITION), m.attribute(Mesh::ATTRIBUTE_NORMAL), m.attribute(Mesh::ATTRIBUTE_UV_0))
            else {
                return None;
            };
            Some(MeshDecalPart {
                diffuse: textures.get(section.material_index).and_then(|t| t.diffuse.clone()),
                positions: positions.clone(),
                normals: normals.clone(),
                uvs: uvs.clone(),
                indices: m.indices()?.iter().map(|i| i as u32).collect(),
            })
        })
        .collect()
}

pub struct TerrainDecalsPlugin;

impl Plugin for TerrainDecalsPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "decal.wesl");
        app.add_plugins((ExtractResourcePlugin::<TerrainDecals>::default(), ExtractResourcePlugin::<DecalTargets>::default()))
            .add_systems(PostUpdate, fit_targets);
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .add_systems(RenderStartup, init_pipeline)
            .add_systems(Render, prepare_gpu.in_set(RenderSystems::PrepareBindGroups))
            .add_systems(Core3d, draw.after(Core3dSystems::Prepass).before(Core3dSystems::MainPass));
    }
}

/// Keeps the decal targets the size of the 3D camera's target.
fn fit_targets(targets: Option<Res<DecalTargets>>, cameras: Query<&Camera, With<Camera3d>>, mut images: ResMut<Assets<Image>>) {
    let Some(targets) = targets else { return };
    let Some(size) = cameras.iter().find_map(Camera::physical_target_size) else { return };
    for handle in [&targets.normal, &targets.albedo] {
        if images.get(handle).is_some_and(|i| i.size() != size)
            && let Some(mut image) = images.get_mut(handle)
        {
            image.resize(Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 });
        }
    }
}

#[derive(Resource)]
struct DecalPipeline {
    view_layout: BindGroupLayoutDescriptor,
    shader_layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    pipelines: HashMap<(TextureFormat, u32), CachedRenderPipelineId>,
}

/// GPU state: buffers uploaded once, a bind group per shader, the view uniform.
#[derive(Resource)]
struct DecalGpu {
    source: Arc<Vec<u8>>,
    vertices: Buffer,
    indices: Buffer,
    view: Buffer,
    view_group: Option<BindGroup>,
    shader_groups: Vec<Option<BindGroup>>,
}

const VIEW_BYTES: u64 = 64 + 16 + 16;
const PARAM_BYTES: u64 = 48;

fn init_pipeline(mut commands: Commands, assets: Res<AssetServer>) {
    let view_layout = BindGroupLayoutDescriptor::new(
        "decal_view_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::VERTEX_FRAGMENT,
            (uniform_buffer_sized(false, NonZero::new(VIEW_BYTES)), texture_2d(TextureSampleType::Float { filterable: false })),
        ),
    );
    let shader_layout = BindGroupLayoutDescriptor::new(
        "decal_shader_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer_sized(false, NonZero::new(PARAM_BYTES)),
                texture_2d(TextureSampleType::Float { filterable: true }),
                texture_2d(TextureSampleType::Float { filterable: true }),
                texture_2d(TextureSampleType::Float { filterable: true }),
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
            ),
        ),
    );
    let shader: Handle<Shader> = match ShaderRef::from("embedded://cnc_assets/decal.wesl") {
        ShaderRef::Path(path) => assets.load(path),
        _ => unreachable!("embedded shader path"),
    };
    commands.insert_resource(DecalPipeline { view_layout, shader_layout, shader, pipelines: HashMap::new() });
}

fn pipeline_descriptor(p: &DecalPipeline, depth: TextureFormat, samples: u32) -> RenderPipelineDescriptor {
    // Premultiplied colour (`One`, `InvSrcAlpha`); alpha keeps the product of `1 − opacity`.
    let blend = BlendState {
        color: BlendComponent { src_factor: BlendFactor::One, dst_factor: BlendFactor::OneMinusSrcAlpha, operation: BlendOperation::Add },
        alpha: BlendComponent { src_factor: BlendFactor::Zero, dst_factor: BlendFactor::OneMinusSrcAlpha, operation: BlendOperation::Add },
    };
    let target = Some(ColorTargetState { format: TextureFormat::Rgba8Unorm, blend: Some(blend), write_mask: ColorWrites::ALL });
    RenderPipelineDescriptor {
        label: Some("terrain_decals".into()),
        layout: vec![p.view_layout.clone(), p.shader_layout.clone()],
        vertex: VertexState {
            shader: p.shader.clone(),
            entry_point: Some("vertex".into()),
            buffers: vec![VertexBufferLayout {
                array_stride: (VERTEX_FLOATS * 4) as u64,
                step_mode: VertexStepMode::Vertex,
                attributes: vec![
                    VertexAttribute { format: VertexFormat::Float32x3, offset: 0, shader_location: 0 },
                    VertexAttribute { format: VertexFormat::Float32x2, offset: 12, shader_location: 1 },
                    VertexAttribute { format: VertexFormat::Float32x4, offset: 20, shader_location: 2 },
                    VertexAttribute { format: VertexFormat::Float32x3, offset: 36, shader_location: 3 },
                ],
            }],
            ..default()
        },
        fragment: Some(FragmentState {
            shader: p.shader.clone(),
            entry_point: Some("fragment".into()),
            targets: vec![target.clone(), target],
            ..default()
        }),
        // The game's decal state: back faces culled, depth tested (less-equal; Bevy's depth is
        // reversed), not written.
        primitive: bevy::render::render_resource::PrimitiveState { cull_mode: Some(bevy::render::render_resource::Face::Back), ..default() },
        depth_stencil: Some(DepthStencilState {
            format: depth,
            depth_write_enabled: Some(false),
            depth_compare: Some(CompareFunction::GreaterEqual),
            stencil: default(),
            bias: default(),
        }),
        multisample: MultisampleState { count: samples, ..default() },
        ..default()
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_gpu(
    mut commands: Commands,
    decals: Option<Res<TerrainDecals>>,
    gpu: Option<ResMut<DecalGpu>>,
    pipeline: Option<Res<DecalPipeline>>,
    images: Res<RenderAssets<GpuImage>>,
    cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    views: Query<&ExtractedView, With<ViewDepthStencilTexture>>,
) {
    let (Some(decals), Some(pipeline)) = (decals, pipeline) else { return };
    let mut gpu = match gpu {
        Some(g) if Arc::ptr_eq(&g.source, &decals.vertices) => g,
        _ => {
            let buffer =
                |label, contents: &[u8], usage| device.create_buffer_with_data(&BufferInitDescriptor { label: Some(label), contents, usage });
            commands.insert_resource(DecalGpu {
                source: decals.vertices.clone(),
                vertices: buffer("decal_vertices", &decals.vertices, BufferUsages::VERTEX),
                indices: buffer("decal_indices", &decals.indices, BufferUsages::INDEX),
                view: buffer("decal_view", &[0; VIEW_BYTES as usize], BufferUsages::UNIFORM | BufferUsages::COPY_DST),
                view_group: None,
                shader_groups: vec![None; decals.shaders.len()],
            });
            return;
        }
    };
    let Some(view) = views.iter().next() else { return };
    let clip_from_world = view.clip_from_view * view.world_from_view.to_matrix().inverse();
    let mut bytes: Vec<u8> = clip_from_world.to_cols_array().iter().flat_map(|f| f.to_le_bytes()).collect();
    bytes.extend(decals.height_grid.to_array().iter().flat_map(|f| f.to_le_bytes()));
    bytes.extend([0u8; 16]);
    queue.write_buffer(&gpu.view, 0, &bytes);

    let gpu = &mut *gpu;
    if gpu.view_group.is_none()
        && let Some(heights) = images.get(&decals.heights)
    {
        gpu.view_group = Some(device.create_bind_group(
            "decal_view",
            &cache.get_bind_group_layout(&pipeline.view_layout),
            &BindGroupEntries::sequential((gpu.view.as_entire_binding(), &heights.texture_view)),
        ));
    }
    for (group, (textures, params)) in gpu.shader_groups.iter_mut().zip(&decals.shaders) {
        if group.is_some() {
            continue;
        }
        let Some([a, b, m, n]) = textures.iter().map(|t| images.get(t)).collect::<Option<Vec<_>>>().and_then(|v| <[_; 4]>::try_from(v).ok()) else {
            continue;
        };
        let uniform = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("decal_params"),
            contents: &params.bytes(),
            usage: BufferUsages::UNIFORM,
        });
        *group = Some(device.create_bind_group(
            "decal_shader",
            &cache.get_bind_group_layout(&pipeline.shader_layout),
            &BindGroupEntries::sequential((
                uniform.as_entire_binding(),
                &a.texture_view,
                &b.texture_view,
                &m.texture_view,
                &n.texture_view,
                &a.sampler,
            )),
        ));
    }
}

fn draw(
    view: ViewQuery<&ViewDepthStencilTexture>,
    decals: Option<Res<TerrainDecals>>,
    targets: Option<Res<DecalTargets>>,
    gpu: Option<Res<DecalGpu>>,
    pipeline: Option<ResMut<DecalPipeline>>,
    images: Res<RenderAssets<GpuImage>>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let depth = view.into_inner();
    let (Some(decals), Some(targets), Some(gpu), Some(mut pipeline)) = (decals, targets, gpu, pipeline) else { return };
    let (Some(normal), Some(albedo)) = (images.get(&targets.normal), images.get(&targets.albedo)) else { return };
    let key = (depth.texture().format(), depth.texture().sample_count());
    let id = match pipeline.pipelines.get(&key) {
        Some(id) => *id,
        None => {
            let id = cache.queue_render_pipeline(pipeline_descriptor(&pipeline, key.0, key.1));
            pipeline.pipelines.insert(key, id);
            id
        }
    };
    // Clear even when nothing can be drawn yet, so the terrain sees no decals rather than stale ones.
    let clear = Operations { load: LoadOp::Clear(LinearRgba::new(0.0, 0.0, 0.0, 1.0).into()), store: StoreOp::Store };
    let attachment = |view| Some(RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: clear });
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("terrain_decals"),
        color_attachments: &[attachment(&normal.texture_view), attachment(&albedo.texture_view)],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let (Some(render_pipeline), Some(view_group)) = (cache.get_render_pipeline(id), &gpu.view_group) else { return };
    // The targets must match the depth buffer's size until `fit_targets` has caught up.
    let size = depth.texture().size();
    if normal.texture_descriptor.size != size || albedo.texture_descriptor.size != size {
        return;
    }
    pass.set_pipeline(render_pipeline);
    pass.set_bind_group(0, view_group, &[]);
    pass.set_vertex_buffer(0, (*gpu.vertices).slice(..));
    pass.set_index_buffer((*gpu.indices).slice(..), IndexFormat::Uint32);
    for &(shader, first, count, base) in decals.draws.iter() {
        let Some(group) = &gpu.shader_groups[shader] else { continue };
        pass.set_bind_group(1, group, &[]);
        pass.draw_indexed(first..first + count, base, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(out: &mut Vec<u8>, shader: &str, first_index: u32, triangles: u32, offset: u32, size: u32, tangent: bool) {
        out.extend(shader.as_bytes());
        out.push(0);
        out.extend(0u16.to_le_bytes());
        out.extend(first_index.to_le_bytes());
        out.extend(triangles.to_le_bytes());
        out.extend([0u8; 52]);
        out.extend(offset.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.push(tangent as u8);
        out.extend(offset.to_le_bytes());
        out.extend([0, 1, 1, 1]);
    }

    fn vertex(out: &mut Vec<u8>, p: [f32; 3], uv: [f32; 2], fade: f32, tangent: bool) {
        p.iter().for_each(|f| out.extend(f.to_le_bytes()));
        let h = half::f16::from_f32(fade).to_le_bytes();
        if tangent {
            out.extend([0xAA; 16]);
            uv.iter().for_each(|f| out.extend(f.to_le_bytes()));
            (0..4).for_each(|_| out.extend(h));
        } else {
            uv.iter().for_each(|f| out.extend(f.to_le_bytes()));
            (0..4).for_each(|_| out.extend(h));
        }
    }

    #[test]
    fn records_of_both_vertex_layouts_decode_with_their_own_indices() {
        // Two records as the format lays them out: a 28-byte-vertex triangle, then a 44-byte one
        // (tangent space) whose indices count from its own first vertex.
        let mut d = vec![0u8; 17];
        d.extend(2u32.to_le_bytes());
        record(&mut d, "_Rts/Art/Shaders/terrain/TR_Sand_Red_05", 0, 1, 0, 84, false);
        record(&mut d, "_Rts/Art/Shaders/terrain/TR_Farmland_Red_01", 3, 1, 84, 132, true);
        let mut vb = Vec::new();
        vertex(&mut vb, [-115.73689, 20.000305, -34.0], [0.544, 0.585], 0.2119, false);
        vertex(&mut vb, [-116.0, 20.000305, -34.0], [0.576, 0.582], 0.0, false);
        vertex(&mut vb, [-116.0, 20.000305, -33.95], [0.577, 0.585], 1.0, false);
        vertex(&mut vb, [1.0, 2.0, 3.0], [0.5, 2.0], 0.5, true);
        vertex(&mut vb, [4.0, 5.0, 6.0], [0.25, 4.0], 0.25, true);
        vertex(&mut vb, [7.0, 8.0, 9.0], [0.125, 8.0], 0.125, true);
        let ib: Vec<u8> = [0u32, 1, 2, 2, 1, 0].iter().flat_map(|i| i.to_le_bytes()).collect();
        d.extend((vb.len() as u32).to_le_bytes());
        d.extend((ib.len() as u32).to_le_bytes());
        d.extend(&vb);
        d.extend(&ib);
        d.extend(0u32.to_le_bytes());

        let set = parse(&d).unwrap();
        assert_eq!(set.records.len(), 2);
        assert_eq!(set.records[0].shader, "tr_sand_red_05");
        assert_eq!((set.records[0].first_index, set.records[0].index_count, set.records[0].base_vertex), (0, 3, 0));
        assert_eq!(set.records[1].shader, "tr_farmland_red_01");
        assert_eq!((set.records[1].first_index, set.records[1].index_count, set.records[1].base_vertex), (3, 3, 3));
        assert_eq!(set.vertices[0].position, [-115.73689, 20.000305, -34.0]);
        assert_eq!(set.vertices[0].uv, [0.544, 0.585]);
        assert!(set.vertices[0].fade.iter().all(|f| (f - 0.2119).abs() < 1e-3));
        assert_eq!(set.vertices[4].position, [4.0, 5.0, 6.0]);
        assert_eq!(set.vertices[4].uv, [0.25, 4.0]);
        assert_eq!(set.vertices[4].fade, [0.25; 4]);
    }

    #[test]
    fn each_of_the_four_fade_halves_decodes_on_its_own() {
        // A Monsoon `TR_Tarmac_Dirt_02` vertex weighs only the blue dirt channel: halves (0, 0, z, 0).
        let mut d = vec![0u8; 17];
        d.extend(1u32.to_le_bytes());
        record(&mut d, "_Rts/Art/Shaders/terrain/TR_Tarmac_Dirt_02", 0, 1, 0, 84, false);
        let mut vb = Vec::new();
        for (k, z) in [0.0f32, 0.5, 0.75].into_iter().enumerate() {
            [k as f32, 30.0, 0.0].iter().for_each(|f| vb.extend(f.to_le_bytes()));
            [0.0f32, 0.0].iter().for_each(|f| vb.extend(f.to_le_bytes()));
            [0.0, 0.0, z, 0.0].iter().for_each(|h| vb.extend(half::f16::from_f32(*h).to_le_bytes()));
        }
        let ib: Vec<u8> = [0u32, 1, 2].iter().flat_map(|i| i.to_le_bytes()).collect();
        d.extend((vb.len() as u32).to_le_bytes());
        d.extend((ib.len() as u32).to_le_bytes());
        d.extend(&vb);
        d.extend(&ib);
        d.extend(0u32.to_le_bytes());

        let set = parse(&d).unwrap();
        assert_eq!(set.vertices[1].fade, [0.0, 0.0, 0.5, 0.0]);
        assert_eq!(set.vertices[2].fade, [0.0, 0.0, 0.75, 0.0]);
    }

    #[test]
    fn monsoon_dressing_shaders_take_the_captured_textures() {
        // Textures matched by content against the captured draws of the Monsoon base, east and
        // branches poses.
        let oil = |n: &str| shader(&format!("quaddecal_oilstain_{n}")).unwrap();
        assert_eq!(oil("02").albedo.0, "terraindecals/oilstains/td_oilstain_02_di");
        assert_eq!(oil("05").albedo.0, "terraindecals/oilstains/td_oilstain_05_di");
        assert_eq!(oil("11").mode, DecalMode::ConstantAlpha(0.2));
        assert_eq!(shader("td_oilstain_09_50").unwrap().albedo.0, "terraindecals/oilstains/td_oilstain_09_di");
        let branches = shader("td_branches_02").unwrap();
        assert_eq!(branches.albedo.0, "terrain/textures/tt_clay_red_09_di");
        assert_eq!(branches.mode, DecalMode::MaskDarken { mask: "terraindecals/oilstains/td_oilstain_15_di".into() });
        assert_eq!(shader("tr_tarmac_dirt_02").unwrap().albedo.0, "terrain/textures/tr_tarmac_rgbm_dirt_02__di");
        assert_eq!(shader("td_damagedfloor_11").unwrap().normal, Some(("terrain/textures/td_damagedfloor_11_nm".into(), [1.0, 2.0])));
        assert_eq!(shader("td_eu_base_decal_22").unwrap().albedo.0, "terrain/decals/td_eu_base_decal_22_di");
        assert!(shader("td_unknown").is_none());
    }

    #[test]
    fn a_terrain_without_decals_decodes_empty() {
        // levels/frontendtest/feterrain.decals, whole.
        let d = [0, 0, 0xF0, 0x42, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let set = parse(&d).unwrap();
        assert!(set.records.is_empty() && set.vertices.is_empty() && set.indices.is_empty());
    }

    #[test]
    fn lakes_after_the_decals_decode_with_their_halves() {
        // No decals, then KapuKai's first lake triangle: its record and the first
        // three vertices of jks_1v1_kapukai_terrain01.decals' lake section, verbatim.
        let mut d = vec![0u8; 17];
        d.extend(0u32.to_le_bytes());
        d.extend(1u32.to_le_bytes());
        record(&mut d, "_Rts/Art/Shaders/terrain/TW_KapuKaiWater_Mild", 0, 1, 0, 108, true);
        let vb: [u8; 108] = [
            0x07, 0x51, 0x38, 0x4C, 0x00, 0xD8, 0x00, 0x3C, 0x00, 0x00, 0x00, 0x3C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3C, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x07, 0x2D, 0x00, 0xB4, 0x00, 0x3C, 0x00, 0x3C, 0x00, 0x3C, 0x00, 0x3C, //
            0x58, 0x54, 0x38, 0x4C, 0x00, 0xD8, 0x00, 0x3C, 0x00, 0x00, 0x00, 0x3C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3C, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x58, 0x30, 0x00, 0xB4, 0x00, 0x3C, 0x00, 0x3C, 0x00, 0x3C, 0x00, 0x3C, //
            0x72, 0x52, 0x38, 0x4C, 0x62, 0xD8, 0x00, 0x3C, 0x01, 0x00, 0x00, 0x3C, 0x01, 0x00, 0x00, 0x00, 0x00, 0x3C, 0x01, 0x80, 0x06, 0x80, 0x00,
            0x00, 0x72, 0x2E, 0x62, 0xB4, 0x00, 0x3C, 0x00, 0x3C, 0x00, 0x3C, 0x00, 0x3C,
        ];
        let ib: Vec<u8> = [0u32, 1, 2].iter().flat_map(|i| i.to_le_bytes()).collect();
        d.extend((vb.len() as u32).to_le_bytes());
        d.extend((ib.len() as u32).to_le_bytes());
        d.extend(vb);
        d.extend(&ib);

        let set = parse(&d).unwrap();
        assert!(set.records.is_empty());
        assert_eq!(set.lakes.len(), 1);
        let lake = &set.lakes[0];
        assert_eq!(lake.shader, "tw_kapukaiwater_mild");
        assert_eq!(lake.indices, [0, 1, 2]);
        assert_eq!(lake.positions, [[40.21875, 16.875, -128.0], [69.5, 16.875, -128.0], [51.5625, 16.875, -140.25]]);
        for (n, t) in lake.normals.iter().zip(&lake.tangents) {
            assert!(Vec3::from(*n).abs_diff_eq(Vec3::Y, 1e-4), "{n:?}");
            assert!(Vec3::from(*t).abs_diff_eq(Vec3::X, 1e-4), "{t:?}");
        }
    }

    #[test]
    fn a_record_indexing_past_its_vertices_is_rejected() {
        let mut d = vec![0u8; 17];
        d.extend(1u32.to_le_bytes());
        record(&mut d, "x", 0, 1, 0, 28, false);
        let mut vb = Vec::new();
        vertex(&mut vb, [0.0; 3], [0.0; 2], 1.0, false);
        let ib: Vec<u8> = [0u32, 0, 1].iter().flat_map(|i| i.to_le_bytes()).collect();
        d.extend((vb.len() as u32).to_le_bytes());
        d.extend((ib.len() as u32).to_le_bytes());
        d.extend(&vb);
        d.extend(&ib);
        assert!(parse(&d).is_err());
    }
}
