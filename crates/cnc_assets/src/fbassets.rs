//! Converts Frostbite MeshSet and Texture resources into Bevy meshes and images.

#[cfg(feature = "render")]
use anyhow::bail;
use anyhow::{Context, Result, ensure};
#[cfg(feature = "render")]
use bevy::asset::RenderAssetUsages;
#[cfg(feature = "render")]
use bevy::image::Image;
use bevy::math::Vec3;
#[cfg(feature = "render")]
use bevy::mesh::{Indices, Mesh, PrimitiveTopology, VertexAttributeValues};
#[cfg(feature = "render")]
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureViewDescriptor, TextureViewDimension};
use half::f16;

use std::collections::HashMap;
use std::io::Cursor;

use binrw::BinRead;

use crate::ebx::{self, Ebx, Value};
use crate::fb::{Archive, Guid, RES_MESH_SET, RES_TEXTURE};
use crate::fbformat::{MeshResMeta, MeshSetHeader};
#[cfg(feature = "render")]
use crate::fbformat::{TextureHeader, VertexElement};
use crate::space;

pub const USAGE_POS: u8 = 0x01;
pub const USAGE_BLEND_INDICES: u8 = 0x02;
pub const USAGE_BLEND_WEIGHTS: u8 = 0x04;
pub const USAGE_NORMAL: u8 = 0x06;
pub const USAGE_TEXCOORD0: u8 = 0x21;

/// Reads up to four components; missing ones stay at the default.
fn read_vec(d: &[u8], format: u8) -> Option<[f32; 4]> {
    let mut v = [0.0, 0.0, 0.0, 1.0];
    match format {
        1..=4 => {
            for (i, c) in d.chunks_exact(4).take(format as usize).enumerate() {
                v[i] = f32::from_le_bytes(c.try_into().unwrap());
            }
        }
        5..=8 => {
            for (i, c) in d.chunks_exact(2).take(format as usize - 4).enumerate() {
                v[i] = f16::from_le_bytes(c.try_into().unwrap()).to_f32();
            }
        }
        _ => return None,
    }
    Some(v)
}

#[cfg(feature = "render")]
pub struct Section {
    pub material: String,
    /// Shader asset the section's material uses, e.g. `_rts/art/shaders/object/props_alphablend`;
    /// empty when the mesh doesn't name one.
    pub shader: String,
    /// Index into the owning MeshAsset's `Materials` array.
    pub material_index: usize,
    /// Position of this section in the LOD's raw section table (shadow proxies are skipped).
    pub source_index: usize,
    pub mesh: Mesh,
}

#[cfg(feature = "render")]
pub struct MeshSet {
    pub name: String,
    pub aabb_min: Vec3,
    pub aabb_max: Vec3,
    pub sections: Vec<Section>,
}

/// MeshSet header plus its LOD0 geometry buffer (vertices, then 16-bit indices).
pub struct RawMeshSet {
    pub header: MeshSetHeader,
    pub geometry: Vec<u8>,
}

pub fn read_mesh_set(archive: &Archive, name: &str) -> Result<RawMeshSet> {
    let (entry, d) = archive.read_res(name)?;
    ensure!(entry.res_type == RES_MESH_SET, "{name} is not a MeshSet");
    let header = MeshSetHeader::read(&mut Cursor::new(&d)).with_context(|| format!("parsing {name}"))?;
    // Geometry lives in a chunk, or inline between the header and the relocation table.
    let chunk_id = header.lod0.chunk_id;
    let geometry = if chunk_id.iter().any(|&b| b != 0) {
        archive.read_chunk(&chunk_id)?
    } else {
        let meta = MeshResMeta::read(&mut Cursor::new(&entry.meta))?;
        let (at, len) = (meta.geometry_offset as usize, meta.geometry_size as usize);
        d.get(at..at + len).context("inline geometry out of range")?.to_vec()
    };
    Ok(RawMeshSet { header, geometry })
}

/// LOD0 triangles of a MeshSet in Bevy space, every section including shadow-only
/// proxies: the solid shape, for collision footprints.
pub fn mesh_triangles(archive: &Archive, name: &str) -> Result<Vec<[Vec3; 3]>> {
    Ok(triangles(&read_mesh_set(archive, name)?))
}

/// A MeshSet's bounds and [`mesh_triangles`], read once.
pub fn mesh_shape(archive: &Archive, name: &str) -> Result<((Vec3, Vec3), Vec<[Vec3; 3]>)> {
    let raw = read_mesh_set(archive, name)?;
    Ok((bounds(&raw.header), triangles(&raw)))
}

fn triangles(RawMeshSet { header, geometry: geo }: &RawMeshSet) -> Vec<[Vec3; 3]> {
    let vb_size = header.lod0.vertex_buffer_size as usize;
    let mut out = Vec::new();
    for s in &header.lod0.sections {
        let Some(pos) = s.element(USAGE_POS) else { continue };
        let stride = s.vertex_stride as usize;
        let vertex = |i: usize| {
            let at = s.vertex_offset as usize + i * stride + pos.offset as usize;
            let p = read_vec(geo.get(at..(at + 16).min(geo.len()))?, pos.format)?;
            Some(space::array([p[0], p[1], p[2]]))
        };
        let ib = vb_size + s.start_index as usize * 2;
        let Some(indices) = geo.get(ib..ib + s.primitive_count as usize * 6) else { continue };
        for tri in indices.chunks_exact(6) {
            let i = |k: usize| u16::from_le_bytes([tri[k], tri[k + 1]]) as usize;
            if let (Some(a), Some(b), Some(c)) = (vertex(i(0)), vertex(i(2)), vertex(i(4))) {
                out.push([a, b, c]);
            }
        }
    }
    out
}

#[cfg(feature = "render")]
/// A decoded section's vertex streams, ready to become a [`Mesh`]; what the cache stores.
#[derive(serde::Serialize, serde::Deserialize)]
struct SectionData {
    material: String,
    shader: String,
    material_index: usize,
    source_index: usize,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    tangents: Vec<[f32; 4]>,
    indices: Vec<u16>,
}

#[cfg(feature = "render")]
#[derive(serde::Serialize, serde::Deserialize)]
struct MeshSetData {
    name: String,
    aabb_min: Vec3,
    aabb_max: Vec3,
    sections: Vec<SectionData>,
}

#[cfg(feature = "render")]
/// Parses LOD0 of a MeshSet into Bevy space ([`space`]).
/// Decoded meshes are kept in the on-disk cache when one is active.
pub fn load_mesh_set(archive: &Archive, name: &str) -> Result<MeshSet> {
    let data = crate::cache::cached(crate::cache::global(), &format!("mesh/{name}"), || decode_mesh_set(archive, name))?;
    let sections = data
        .sections
        .into_iter()
        .map(|s| {
            let mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
                .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, s.positions)
                .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, s.normals)
                .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, s.uvs)
                .with_inserted_attribute(Mesh::ATTRIBUTE_TANGENT, s.tangents)
                .with_inserted_indices(Indices::U16(s.indices));
            Section { material: s.material, shader: s.shader, material_index: s.material_index, source_index: s.source_index, mesh }
        })
        .collect();
    Ok(MeshSet { name: data.name, aabb_min: data.aabb_min, aabb_max: data.aabb_max, sections })
}

/// A MeshSet's bounds (Bevy space), from its header: what gameplay needs of a model.
pub fn mesh_bounds(archive: &Archive, name: &str) -> Result<(Vec3, Vec3)> {
    Ok(bounds(&read_mesh_set(archive, name)?.header))
}

fn bounds(header: &MeshSetHeader) -> (Vec3, Vec3) {
    let corner = |v: [f32; 4]| space::array([v[0], v[1], v[2]]);
    let (a, b) = (corner(header.aabb_min), corner(header.aabb_max));
    (a.min(b), a.max(b))
}

#[cfg(feature = "render")]
/// Shader asset names of a mesh's `Materials`, in order (the sections' `material_index`).
fn mesh_shaders(archive: &Archive, name: &str) -> Result<Vec<String>> {
    static SHADERS: std::sync::OnceLock<HashMap<Guid, String>> = std::sync::OnceLock::new();
    let by_guid = SHADERS.get_or_init(|| {
        archive
            .ebx
            .keys()
            .filter(|n| n.starts_with("_rts/art/shaders/"))
            .filter_map(|n| Some((ebx::file_guid(&archive.read_ebx(n).ok()?).ok()?, n.clone())))
            .collect()
    });
    let doc = Ebx::parse(&archive.read_ebx(name)?)?;
    let Some(asset) = doc.instances.iter().find(|i| i.value.field("Materials").is_some()) else { return Ok(Vec::new()) };
    let materials = asset.value.field("Materials").map(Value::items).unwrap_or_default();
    Ok(materials
        .iter()
        .map(|m| {
            let shader = doc.instance(m).and_then(|m| m.value.field("Shader")).and_then(|s| s.field("Shader"));
            match shader {
                Some(Value::Import(k)) => doc.imports.get(*k).and_then(|(file, _)| by_guid.get(file)).cloned().unwrap_or_default(),
                _ => String::new(),
            }
        })
        .collect())
}

#[cfg(feature = "render")]
fn decode_mesh_set(archive: &Archive, name: &str) -> Result<MeshSetData> {
    let RawMeshSet { header, geometry: geo } = read_mesh_set(archive, name)?;
    let corner = |v: [f32; 4]| space::array([v[0], v[1], v[2]]);
    let (a, b) = (corner(header.aabb_min), corner(header.aabb_max));
    let vb_size = header.lod0.vertex_buffer_size as usize;

    let shaders = mesh_shaders(archive, name).unwrap_or_default();
    let mut sections = Vec::new();
    for (i, s) in header.lod0.sections.iter().enumerate() {
        let material = s.material_name.to_string();
        // Material-less sections are shadow-only proxies.
        let (Some(pos), Some(uv)) = (s.element(USAGE_POS), s.element(USAGE_TEXCOORD0)) else { continue };
        if material.is_empty() {
            continue;
        }
        let normal = s.element(USAGE_NORMAL);
        let (vertex_count, stride) = (s.vertex_count as usize, s.vertex_stride as usize);

        let vertex = |i: usize, e: VertexElement| {
            let at = s.vertex_offset as usize + i * stride + e.offset as usize;
            read_vec(&geo[at..at + 16.min(geo.len() - at)], e.format)
        };
        let mut positions = Vec::with_capacity(vertex_count);
        let mut normals = Vec::with_capacity(vertex_count);
        let mut uvs = Vec::with_capacity(vertex_count);
        for v in 0..vertex_count {
            let p = vertex(v, pos).context("position format")?;
            positions.push(space::array([p[0], p[1], p[2]]).to_array());
            if let Some(n) = normal.and_then(|n| vertex(v, n)) {
                normals.push(space::array([n[0], n[1], n[2]]).to_array());
            }
            let t = vertex(v, uv).context("uv format")?;
            uvs.push([t[0], t[1]]);
        }

        let ib = vb_size + s.start_index as usize * 2;
        // The conversion is a rotation, so the game's counter-clockwise winding stays.
        let indices: Vec<u16> = geo
            .get(ib..ib + s.primitive_count as usize * 6)
            .context("index buffer out of range")?
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();

        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions.clone())
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs.clone())
            .with_inserted_indices(Indices::U16(indices.clone()));
        if normals.len() == vertex_count {
            mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
        } else {
            mesh.compute_smooth_normals();
        }
        // Regenerated rather than decoded from the game's packed tangent frames.
        mesh.generate_tangents().context("generating tangents")?;
        let normals = match mesh.attribute(Mesh::ATTRIBUTE_NORMAL) {
            Some(VertexAttributeValues::Float32x3(n)) => n.clone(),
            _ => bail!("{name}: normals missing"),
        };
        let tangents = match mesh.attribute(Mesh::ATTRIBUTE_TANGENT) {
            Some(VertexAttributeValues::Float32x4(t)) => t.clone(),
            _ => bail!("{name}: tangents missing"),
        };
        sections.push(SectionData {
            material,
            shader: shaders.get(s.material_index as usize).cloned().unwrap_or_default(),
            material_index: s.material_index as usize,
            source_index: i,
            positions,
            normals,
            uvs,
            tangents,
            indices,
        });
    }

    Ok(MeshSetData { name: header.name.to_string(), aabb_min: a.min(b), aabb_max: a.max(b), sections })
}

#[cfg(feature = "render")]
pub fn load_texture(archive: &Archive, name: &str, srgb: bool) -> Result<Image> {
    decode_texture(archive, name, Some(srgb))
}

#[cfg(feature = "render")]
/// A 2D or cube texture, sampled as sRGB when its header says so (as the game samples it).
pub fn load_texture_as_stored(archive: &Archive, name: &str) -> Result<Image> {
    decode_texture(archive, name, None)
}

#[cfg(feature = "render")]
/// Header flag of textures the game samples with sRGB decoding (diffuse, age masks; not
/// normal or specular maps).
const TEXTURE_FLAG_SRGB: u32 = 2;

#[cfg(feature = "render")]
fn decode_texture(archive: &Archive, name: &str, srgb: Option<bool>) -> Result<Image> {
    let (entry, d) = archive.read_res(name)?;
    ensure!(entry.res_type == RES_TEXTURE, "{name} is not a texture");
    let h = TextureHeader::read(&mut Cursor::new(&d)).with_context(|| format!("parsing {name}"))?;
    let layers = match h.kind {
        0 => 1,
        1 => 6,
        other => bail!("{name}: unsupported texture kind {other}"),
    };
    let srgb = srgb.unwrap_or(h.flags & TEXTURE_FLAG_SRGB != 0);
    let format = match (h.format, srgb) {
        (0 | 4, true) => TextureFormat::Bc1RgbaUnormSrgb,
        (0 | 4 | 19, _) => TextureFormat::Bc1RgbaUnorm,
        (3, true) => TextureFormat::Bc3RgbaUnormSrgb,
        (3, false) => TextureFormat::Bc3RgbaUnorm,
        (18, _) => TextureFormat::Bc5RgUnorm,
        // One byte per texel (the film grain noise; captured as R8_UNORM).
        (11, _) => TextureFormat::R8Unorm,
        (other, _) => bail!("{name}: unsupported texture format {other}"),
    };
    let mips = h.mip_count as usize;
    // Faces are stored one after another, each with its full mip chain (wgpu's layer-major order).
    let total: usize = h.mip_sizes.iter().take(mips).map(|&s| s as usize).sum::<usize>() * layers;
    let mut data = archive.read_chunk(&h.chunk_id)?;
    ensure!(data.len() >= total, "{name}: texture chunk too small");
    data.truncate(total);

    let mut image = Image::new(
        Extent3d { width: h.width as u32, height: h.height as u32, depth_or_array_layers: layers as u32 },
        TextureDimension::D2,
        data,
        format,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.mip_level_count = mips as u32;
    if layers == 6 {
        image.texture_view_descriptor = Some(TextureViewDescriptor { dimension: Some(TextureViewDimension::Cube), ..Default::default() });
    }
    Ok(image)
}

/// Texture set bound to one MeshMaterial.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct MaterialTextures {
    pub diffuse: Option<String>,
    pub normal: Option<String>,
    /// R specular, G smoothness, B occlusion.
    pub sso: Option<String>,
    /// R dirt, G wear, B team-colour paint mask.
    pub age: Option<String>,
}

/// Texture sets per MeshMaterial, gathered from the levels' MeshVariationDatabases.
/// Meshes only name generic shaders; the per-unit texture bindings live there.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct MaterialDb {
    materials: HashMap<Guid, MaterialTextures>,
}

impl MaterialDb {
    pub fn build(archive: &Archive) -> Result<Self> {
        let mut texture_names = HashMap::new();
        for (name, entry) in &archive.res {
            if entry.res_type != RES_TEXTURE || !archive.ebx.contains_key(name) {
                continue;
            }
            texture_names.insert(ebx::file_guid(&archive.read_ebx(name)?)?, name.clone());
        }

        let mut materials = HashMap::new();
        for name in archive.ebx.keys().filter(|n| n.ends_with("/meshvariationdb_win32")) {
            let db = Ebx::parse(&archive.read_ebx(name)?).with_context(|| format!("parsing {name}"))?;
            let import = |v: Option<&Value>| match v {
                Some(Value::Import(i)) => db.imports.get(*i),
                _ => None,
            };
            for instance in &db.instances {
                for entry in instance.value.field("Entries").map_or(&[][..], Value::items) {
                    for material in entry.field("Materials").map_or(&[][..], Value::items) {
                        let Some((_, material_guid)) = import(material.field("Material")) else { continue };
                        let mut textures = MaterialTextures::default();
                        for param in material.field("TextureParameters").map_or(&[][..], Value::items) {
                            let Some(param_name) = param.field("ParameterName").and_then(Value::as_str) else { continue };
                            let Some(texture) = import(param.field("Value")).and_then(|(file, _)| texture_names.get(file)) else {
                                continue;
                            };
                            // Artists used several spellings for the same slot.
                            let slot = match param_name.trim_start_matches('_').to_ascii_lowercase().as_str() {
                                "diffuse" | "di" => &mut textures.diffuse,
                                "normal" | "nm" => &mut textures.normal,
                                "sso" | "sp" | "specular" => &mut textures.sso,
                                "agmesk" | "agemask" => &mut textures.age,
                                _ => continue,
                            };
                            slot.get_or_insert_with(|| texture.clone());
                        }
                        materials.entry(*material_guid).or_insert(textures);
                    }
                }
            }
        }
        Ok(MaterialDb { materials })
    }

    /// Texture sets indexed like the mesh's `Materials` array.
    pub fn mesh_textures(&self, archive: &Archive, mesh_name: &str) -> Result<Vec<MaterialTextures>> {
        let asset = Ebx::parse(&archive.read_ebx(mesh_name)?)?;
        let mesh = asset.instances.iter().find_map(|i| i.value.field("Materials")).with_context(|| format!("{mesh_name} has no Materials"))?;
        Ok(mesh.items().iter().map(|m| asset.instance(m).and_then(|i| self.materials.get(&i.guid)).cloned().unwrap_or_default()).collect())
    }

    /// Diffuse texture names indexed like the mesh's `Materials` array.
    pub fn mesh_diffuse(&self, archive: &Archive, mesh_name: &str) -> Result<Vec<Option<String>>> {
        Ok(self.mesh_textures(archive, mesh_name)?.into_iter().map(|t| t.diffuse).collect())
    }
}
