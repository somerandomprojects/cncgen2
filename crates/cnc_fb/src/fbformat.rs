//! Binary layouts of Frostbite 2 resources (32-bit pointers are offsets from the resource start).

use binrw::{FilePtr32, NullString, binread};

use crate::fb::Guid;

/// MeshSet resource header (`RES_MESH_SET`).
#[binread]
#[br(little)]
pub struct MeshSetHeader {
    #[br(pad_before = 0x10)]
    pub aabb_min: [f32; 4],
    pub aabb_max: [f32; 4],
    /// Highest-detail LOD.
    #[br(parse_with = FilePtr32::parse)]
    pub lod0: MeshLod,
    #[br(pad_before = 0x24, parse_with = FilePtr32::parse)]
    pub name: NullString,
}

#[binread]
#[br(little)]
pub struct MeshLod {
    #[br(pad_before = 0x08, temp)]
    section_count: u32,
    #[br(parse_with = FilePtr32::parse, args { inner: binrw::args! { count: section_count as usize } })]
    pub sections: Vec<RawSection>,
    #[br(pad_before = 0x3C)]
    pub index_buffer_size: u32,
    pub vertex_buffer_size: u32,
    /// All-zero when the geometry is stored inline in the resource.
    #[br(pad_before = 0x04)]
    pub chunk_id: Guid,
}

/// One draw call: a material plus a vertex/index range within the LOD's geometry.
#[binread]
#[br(little)]
pub struct RawSection {
    #[br(pad_before = 0x08, parse_with = FilePtr32::parse)]
    pub material_name: NullString,
    #[br(pad_before = 0x04)]
    pub material_index: u32,
    pub primitive_count: u32,
    pub start_index: u32,
    /// Byte offset of the first vertex.
    pub vertex_offset: u32,
    pub vertex_count: u32,
    pub vertex_stride: u8,
    #[br(pad_before = 0x02, temp)]
    bone_count: u8,
    /// Skeleton bone index for each section-local blend index.
    #[br(parse_with = FilePtr32::parse, args { inner: binrw::args! { count: bone_count as usize } })]
    pub bones: Vec<u16>,
    #[br(pad_before = 0x04, pad_after = 0x24)]
    pub elements: [VertexElement; 16],
}

#[binread]
#[derive(Clone, Copy)]
pub struct VertexElement {
    pub usage: u8,
    pub format: u8,
    pub offset: u8,
    pub stream: u8,
}

impl VertexElement {
    /// Unused slots have format 0 or 0xFF.
    pub fn is_used(&self) -> bool {
        self.format != 0 && self.format != 0xFF
    }
}

impl RawSection {
    pub fn element(&self, usage: u8) -> Option<VertexElement> {
        self.elements.iter().copied().find(|e| e.usage == usage && e.is_used())
    }
}

/// Inline-geometry location, from the MeshSet's bundle `resMeta`.
#[binread]
#[br(little)]
pub struct MeshResMeta {
    pub geometry_offset: u32,
    pub geometry_size: u32,
}

/// Texture resource header (`RES_TEXTURE`); pixel data lives in a chunk.
#[binread]
#[br(little)]
#[derive(Debug)]
pub struct TextureHeader {
    pub version: u32,
    /// 0 = 2D, 1 = cube, 2 = 3D.
    pub kind: u32,
    pub format: u32,
    pub flags: u32,
    pub width: u16,
    pub height: u16,
    pub depth: u16,
    pub slices: u16,
    #[br(pad_before = 0x02)]
    pub mip_count: u8,
    pub first_mip: u8,
    pub chunk_id: Guid,
    pub mip_sizes: [u32; 15],
}
