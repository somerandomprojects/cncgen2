//! Frostbite 2 terrain: the streaming quadtree of height/colour nodes, and its Bevy rendering.
//!
//! The `.streamingtree` resource holds the root node inline and, at its end, one record per
//! descendant node pointing at a chunk. Nodes are stored depth-first in pre-order, children in
//! clockwise order (0,0), (0,1), (1,1), (1,0); a record's `first_child` flag marks the first child
//! of the preceding node. Every node covers its square with 129×129 height samples (plus a
//! 2-sample apron), so the deepest level sets the map resolution (1 m on the shipped maps).
//!
//! A record may also point at a second chunk holding its four children (heights and metadata
//! each, reverse clockwise order, then their paint masks); some maps use this for the finest level.
//! Coarse nodes on some maps carry no colour map.
//!
//! Node payload (decoded part):
//! - heights: 133×133 `u16`, metres = value / 65535 × height scale;
//! - 2381 bytes of per-node metadata: 17×17 (min, max) height pairs and a 35×35 grid (not decoded);
//! - `n` layer paint masks of 66×66 bytes;
//! - a 260×260 BC1 colour-modulation map (neutral grey = no change).
//!
//! Which layer each mask paints, and where, is in a list of coverage blocks inside the tree: one
//! block per node in depth-first order below the root, where an empty block's subtree is left
//! out (packed children take their shared chunk's masks in turn). A block lists
//! (layer, game-space rect) pairs; full-coverage pairs carry no mask, the others take the node's
//! masks in order. Mask texel `i` sits at `rect.min + i × rect.size / 64`. Layers are painted over
//! each other in id order, each mask being that layer's opacity. Layer ids index the terrain
//! shader's layers; ids past the textured ones are mesh-scatter density masks.

use std::collections::HashMap;
use std::io::{Cursor, Seek, SeekFrom};

use anyhow::{Context, Result, ensure};

pub use crate::heightfield::Heightfield;
use bevy::asset::{RenderAssetUsages, embedded_asset};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::{ExtendedMaterial, MaterialExtension};
use bevy::prelude::{App, Asset, Handle, Image, Mesh, Plugin, Reflect, Vec2, Vec3, Vec4};
use bevy::render::render_resource::{AsBindGroup, Extent3d, TextureDimension, TextureFormat};
use bevy::shader::ShaderRef;
use binrw::{BinRead, BinReaderExt, binread};

use crate::fb::{Archive, Guid};
use crate::space;

/// Resource type of a terrain `.streamingtree`.
pub const RES_STREAMING_TREE: u32 = 0x22FE_8AC8;

/// Samples per node side, including the 2-sample apron on each side.
const NODE_GRID: usize = 133;
const NODE_APRON: usize = 2;
/// Cells per node side.
const NODE_CELLS: usize = 128;
const NODE_INFO_BYTES: usize = 2381;
const MASK_SIDE: usize = 66;
/// Mask texels spanning a coverage rect (the 66th is overlap with the next rect).
const MASK_SPAN: f32 = 64.0;
/// Most textured layers a terrain uses (Overpass).
pub const MAX_LAYERS: usize = 6;
/// Colour map: 65×65 BC1 blocks = 260×260 pixels, 2-pixel apron.
const COLOR_BLOCKS: usize = 65;
const COLOR_SIDE: usize = COLOR_BLOCKS * 4;
const COLOR_APRON: usize = 2;
/// The inline root node's heights start here; the header before it is packed.
const ROOT_GRID_AT: u64 = 0x81;

fn u24(b: [u8; 3]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], 0])
}

/// Packed header of a terrain `.streamingtree` resource; offsets hold for every shipped map.
#[binread]
#[br(little)]
struct TreeHeader {
    /// Nodes in the height tree, root included.
    #[br(pad_before = 0x11, map = u24)]
    node_count: u32,
    #[br(pad_before = 0x2B - 0x14)]
    height_scale: f32,
    /// Game-space bounds (x, y, z).
    #[br(pad_before = 0x64 - 0x2F)]
    aabb_min: [f32; 3],
    aabb_max: [f32; 3],
}

/// A payload in a chunk.
#[binread]
#[br(little)]
struct ChunkRef {
    size: u32,
    chunk: Guid,
}

/// One descendant node, optionally followed by its four children packed into one extra chunk
/// (used where the tree is deeper than its node records, e.g. the Horde and tutorial maps).
#[binread]
#[br(little)]
struct NodeRecord {
    #[br(temp, assert(unknown == 0))]
    unknown: u8,
    #[br(assert(first_child <= 1))]
    first_child: u8,
    node: ChunkRef,
    #[br(temp, assert(has_extra <= 1))]
    has_extra: u8,
    #[br(if(has_extra == 1))]
    children: Option<ChunkRef>,
}

/// Records are 23 or 43 bytes; the table ends with a 2-byte trailer.
const RECORD_MIN: usize = 23;
const RECORD_MAX: usize = 43;
const TABLE_TRAILER: usize = 2;

/// One (layer, rect) a node paints.
#[binread]
#[br(little)]
struct CoverageEntry {
    #[br(assert(usize::from(layer) < 16))]
    layer: u8,
    /// Game-space min x, min z, max x, max z.
    #[br(assert(rect[2] > rect[0] && rect[3] > rect[1] && rect.iter().all(|v| v.abs() < 1e6)))]
    rect: [f32; 4],
    #[br(temp, assert(flag <= 1))]
    flag: u8,
    /// 1 = the layer covers the whole rect and has no mask.
    #[br(assert(full <= 1))]
    full: u8,
    #[br(temp, assert(bits_len <= 64))]
    bits_len: u16,
    /// Coarse quadtree of covered cells; the masks carry the same information in full.
    #[br(temp, count = bits_len)]
    _bits: Vec<u8>,
}

/// The coverage of one node.
#[binread]
#[br(little)]
struct CoverageBlock {
    #[br(temp, assert(flag <= 1))]
    flag: u8,
    #[br(temp)]
    total: u16,
    /// Entries with a mask; equals the node's mask count.
    partial: u16,
    #[br(temp, assert(zero == 0))]
    zero: u16,
    #[br(count = total, assert(entries.iter().filter(|e| e.full == 0).count() == usize::from(partial)))]
    entries: Vec<CoverageEntry>,
    #[br(temp, if(total > 0))]
    _trailer: Option<u16>,
}

/// Heights and per-node metadata; every node starts with these.
#[binread]
#[br(little)]
struct NodeGrid {
    #[br(count = NODE_GRID * NODE_GRID)]
    heights: Vec<u16>,
    #[br(temp, count = NODE_INFO_BYTES)]
    _info: Vec<u8>,
}

const GRID_BYTES: usize = NODE_GRID * NODE_GRID * 2 + NODE_INFO_BYTES;
const MASK_BYTES: usize = MASK_SIDE * MASK_SIDE;
const COLOR_BYTES: usize = COLOR_BLOCKS * COLOR_BLOCKS * 8;

/// A node's own chunk: its grid, paint masks, and (except on some maps' coarse nodes) a colour map.
#[binread]
#[br(little, import(masks: usize, has_color: bool))]
struct NodePayload {
    grid: NodeGrid,
    #[br(count = masks * MASK_BYTES)]
    masks: Vec<u8>,
    #[br(if(has_color), count = COLOR_BYTES)]
    color_bc1: Option<Vec<u8>>,
}

/// Mask count and colour presence from a node chunk's size.
fn node_layout(len: usize) -> Option<(usize, bool)> {
    let rest = len.checked_sub(GRID_BYTES)?;
    if rest >= COLOR_BYTES && (rest - COLOR_BYTES).is_multiple_of(MASK_BYTES) {
        Some(((rest - COLOR_BYTES) / MASK_BYTES, true))
    } else if rest.is_multiple_of(MASK_BYTES) {
        Some((rest / MASK_BYTES, false))
    } else {
        None
    }
}

/// Where a tree node's data lives.
enum NodeSource {
    Own(usize),
    /// Child `index` of a record's packed children.
    Packed {
        record: usize,
        index: usize,
    },
}

/// A node's square in the quadtree: depth 0 is the root.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct NodeKey {
    depth: u32,
    row: u32,
    col: u32,
}

/// How a level's terrain surface looks; heights live in [`Heightfield`].
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct TerrainSurface {
    /// RGBA8 colour-modulation map covering the heightfield, row-major by game Z, `color_size` square.
    #[serde(with = "serde_bytes")]
    pub color: Vec<u8>,
    pub color_size: usize,
    /// Texture sets of the terrain's textured layers, in layer order.
    pub layers: Vec<LayerTextures>,
    /// Per-sample opacity of layers 0-3 and 4-7 (RGBA8 each; layer 0 opaque), on the heightfield's
    /// grid; [`cascade`] turns them into blend weights.
    #[serde(with = "byte_pair")]
    pub opacity: [Vec<u8>; 2],
    /// Whether `opacity` comes from the level's paint masks (false: slope-based stand-in).
    pub painted: bool,
}

/// Serializes two byte buffers as byte blocks rather than sequences of single bytes.
mod byte_pair {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_bytes::{ByteBuf, Bytes};

    pub fn serialize<S: Serializer>(v: &[Vec<u8>; 2], s: S) -> Result<S::Ok, S::Error> {
        (Bytes::new(&v[0]), Bytes::new(&v[1])).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[Vec<u8>; 2], D::Error> {
        let (a, b) = <(ByteBuf, ByteBuf)>::deserialize(d)?;
        Ok([a.into_vec(), b.into_vec()])
    }
}

/// One terrain layer: two tiling diffuse textures mixed by a channel-packed detail mask
/// (`TM_*`, `*_Mask*` and `*_RGBM*` textures are masks, not colours), with their normal maps.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct LayerTextures {
    pub diffuse_a: String,
    /// Missing: the layer has one diffuse texture.
    pub diffuse_b: Option<String>,
    /// Mixes `diffuse_a` (black) and `diffuse_b` (white).
    pub mask: Option<String>,
    pub normal_a: Option<String>,
    pub normal_b: Option<String>,
    /// Repeats per metre of diffuse A (and its normal), diffuse B (and its normal) and the mask.
    pub tiling: [f32; 3],
    /// The mask's channel that mixes A and B (0 red .. 3 alpha), see [`mask_channel`].
    pub mask_channel: u32,
}

/// The channel of a channel-packed mask texture the shipped terrains' shaders mix their layers'
/// two diffuse textures by (`tools/terrain_tiling.py` over the level shaderdbs: the component a
/// single-channel sample of the mask reads).
fn mask_channel(mask: &str) -> u32 {
    match mask {
        "tm_concrete_01_" | "tt_sand_mask_02_di" => 0,
        "tt_mud_brown_rgbm__di" => 2,
        _ => 1,
    }
}

/// Texture sets per terrain layer as bound by each level's compiled terrain shader permutations
/// (level shader database, slots 5..: each layer's diffuse A, diffuse B and mask, then normals),
/// with the repeats per metre those shaders sample them at (A, B, mask; normals follow their
/// diffuse), from `tools/terrain_tiling.py`. Where a texture is sampled at two rates in a level
/// (one rate per layer that uses it), the layer whose other textures fix the pair gets each.
/// Keyed by the streaming tree's name. A few layers bind a third diffuse that is left out here.
const LEVEL_LAYERS: &[(&str, &[Layer])] = &[
    ("smalltownterrain", &[CONCRETE, CLAY_BROWN, (["tt_gravel_01_di", "", "", "tt_gravel_01_nm", ""], [0.08, 0.08, 0.08]), GRASS_ROCK]),
    ("terrain_mp_horde_2p", &[CONCRETE, CLAY_BROWN, GRASS_ROCK, SAND_YELLOW]),
    (
        "jks_1v1_kapukai_terrain01",
        &[
            CLAY_RED,
            (["tt_clay_red_08_di", "tt_clay_red_06_di", "tt_clay_brown_masks_01", "tt_clay_red_08_nm", "tt_clay_red_06_nm"], [0.09, 0.09, 0.08]),
            GRASS_GREEN,
            CLAY_RED_SAND,
            (["tt_clay_red_09_di", "tr_cliff_01_d", "tm_concrete_01_", "tt_clay_red_09_nm", DEFAULT_NM], [0.06, 0.05, 0.05]),
        ],
    ),
    (
        "mo_mp_3v3_01_terrain",
        &[
            CLAY_RED,
            CLAY_RED_SAND,
            GRASS_GREEN,
            (["tt_concrete_08_di", "tr_sand_02_d", "test_concrete_rgbm", "tt_concrete_08_nm", "tr_sand_02_n"], [0.05, 0.1, 0.02]),
        ],
    ),
    (
        "dm_actual_terrain_02",
        &[
            (["tt_sand_orange_01__di", "", "", "tt_sand_orange_01__nm", ""], [0.05, 0.05, 0.05]),
            CONCRETE,
            (["tt_sand_orange_10_di", "tt_grass_green_02_di", "tt_sand_mask_01", "", ""], [0.08, 0.08, 0.05]),
            (
                ["tt_grass_green_02_di", "tt_grass_yellow_02_di", "tm_concrete_01_", "tt_grass_green_02a_nm", "tt_grass_yellow_02_nm"],
                [0.08, 0.08, 0.2],
            ),
        ],
    ),
    (
        "jks_3v3_firstdraft_terrain",
        &[
            SAND_YELLOW,
            CONCRETE,
            CLAY_BROWN,
            (["tt_rock_face_03__di", "", "", "tt_rock_face_03__nm", ""], [0.05, 0.05, 0.05]),
            (
                ["tt_mud_brown_01__di", "tt_mud_brown_02__di", "tt_mud_brown_rgbm__di", "tt_mud_brown_01__nm", "tt_mud_brown_02__nm"],
                [0.05, 0.05, 0.02],
            ),
            GRASS_ROCK,
        ],
    ),
    (
        "map_mp_2_ombao_africa_1_final_terrain",
        &[
            (["tt_rock_02_di", "tt_sand_yellow_03_di", "tt_sand_mask_01", "tt_rock_02_nm", "tt_sand_yellow_03_nm"], [0.15, 0.1, 0.02]),
            CONCRETE,
            (["tt_clay_brown_05_di", "tt_rock_01_di", "tt_sand_rgbm_01__di", "tt_clay_red_05_nm", "tt_rock_01_nm"], [0.08, 0.08, 0.09]),
            (
                ["tt_sand_yellow_01_di", "tt_sand_yellow_04__di", "tt_sand_mask_02_di", "tt_sand_yellow_01_nm", "tt_sand_yellow_04__nm"],
                [0.15, 0.15, 0.06],
            ),
        ],
    ),
];

/// Diffuse A, diffuse B, mask, normal A, normal B; repeats per metre of A, B and mask.
type Layer = ([&'static str; 5], [f32; 3]);
const CONCRETE: Layer = (["tt_concrete_01_di", "tt_concrete_03_di", "tt_mud_brown_rgbm__di", "", ""], [0.2, 0.09, 0.05]);
const CLAY_BROWN: Layer =
    (["tt_clay_brown_05_di", "tt_grass_brown_01_di", "tt_sand_mask_01", "tt_clay_red_05_nm", "tt_grass_brown_01_nm"], [0.1, 0.1, 0.05]);
const GRASS_ROCK: Layer = (["tr_grass_03_d", "tt_rock_02_di", "tt_sand_rgbm_01__di", "tr_grass_03_n", "tt_rock_02_nm"], [0.1, 0.1, 0.09]);
const SAND_YELLOW: Layer =
    (["tt_sand_yellow_04__di", "tt_sand_yellow_03_di", "tt_sand_mask_01", "tt_sand_yellow_04__nm", "tt_sand_yellow_03_nm"], [0.15, 0.1, 0.02]);
const CLAY_RED: Layer = (["tt_clay_red_04_di", "tt_clay_red_02_di", "tt_sand_mask_01", "tt_clay_red_04_nm", "tt_clay_red_02_nm"], [0.09, 0.09, 0.05]);
const CLAY_RED_SAND: Layer =
    (["tt_clay_red_05_di", "tt_clay_red_03_di", "tt_sand_rgbm_01__di", "tt_clay_red_05_nm", "tt_clay_red_03_nm"], [0.08, 0.08, 0.09]);
const GRASS_GREEN: Layer =
    (["tt_grass_green_02_di", "tt_clay_red_03_di", "tm_concrete_01_", "tt_grass_green_02_nm", "tt_clay_red_03_nm"], [0.1, 0.1, 0.2]);
const DEFAULT_NM: &str = "_rts/art/share/objecttextures/default_terrain_nm";

/// The layer texture sets of a terrain; terrains without layer data (the front end's) get Kapukai's.
fn level_layers(tree_res: &str) -> Vec<LayerTextures> {
    let name = tree_res.rsplit('/').next().unwrap_or(tree_res).trim_end_matches(".streamingtree");
    let table = LEVEL_LAYERS.iter().find(|(n, _)| *n == name).unwrap_or(&LEVEL_LAYERS[2]).1;
    let path = |n: &str| match n {
        "" => None,
        n if n.starts_with('_') => Some(n.to_owned()),
        n => Some(format!("_rts/art/shaders/terrain/textures/{n}")),
    };
    table
        .iter()
        .map(|([a, b, mask, na, nb], tiling)| LayerTextures {
            diffuse_a: path(a).expect("every layer has a diffuse texture"),
            diffuse_b: path(b),
            mask: path(mask),
            mask_channel: mask_channel(mask),
            normal_a: path(na),
            normal_b: path(nb),
            tiling: *tiling,
        })
        .collect()
}

/// Decodes one BC1 (DXT1) image into RGBA8.
fn decode_bc1(blocks: &[u8], blocks_per_side: usize) -> Vec<u8> {
    let side = blocks_per_side * 4;
    let mut out = vec![0u8; side * side * 4];
    let rgb565 = |c: u16| {
        let r = ((c >> 11) & 31) as u32;
        let g = ((c >> 5) & 63) as u32;
        let b = (c & 31) as u32;
        [(r * 255 / 31) as u8, (g * 255 / 63) as u8, (b * 255 / 31) as u8]
    };
    for (i, block) in blocks.chunks_exact(8).enumerate() {
        let (bx, by) = (i % blocks_per_side, i / blocks_per_side);
        let c0 = u16::from_le_bytes([block[0], block[1]]);
        let c1 = u16::from_le_bytes([block[2], block[3]]);
        let (a, b) = (rgb565(c0), rgb565(c1));
        let mix = |wa: u32, wb: u32| -> [u8; 3] {
            let t = wa + wb;
            [0, 1, 2].map(|k| ((a[k] as u32 * wa + b[k] as u32 * wb) / t) as u8)
        };
        let palette = if c0 > c1 { [a, b, mix(2, 1), mix(1, 2)] } else { [a, b, mix(1, 1), [0, 0, 0]] };
        let bits = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
        for p in 0..16 {
            let c = palette[((bits >> (2 * p)) & 3) as usize];
            let (x, y) = (bx * 4 + p % 4, by * 4 + p / 4);
            let o = (y * side + x) * 4;
            out[o..o + 3].copy_from_slice(&c);
            out[o + 3] = 255;
        }
    }
    out
}

/// Child quadrants of a node, in record (clockwise) order.
const CLOCKWISE: [(u32, u32); 4] = [(0, 0), (0, 1), (1, 1), (1, 0)];

/// Rebuilds node positions from the depth-first record order.
fn layout_nodes(records: &[NodeRecord]) -> Vec<NodeKey> {
    fn walk(records: &[NodeRecord], next: &mut usize, parent: NodeKey, out: &mut Vec<NodeKey>) {
        for (dr, dc) in CLOCKWISE {
            if *next >= records.len() {
                return;
            }
            let key = NodeKey { depth: parent.depth + 1, row: parent.row * 2 + dr, col: parent.col * 2 + dc };
            out.push(key);
            *next += 1;
            if records.get(*next).is_some_and(|r| r.first_child == 1) {
                walk(records, next, key, out);
            }
        }
    }
    let mut out = Vec::with_capacity(records.len());
    let mut next = 0;
    walk(records, &mut next, NodeKey { depth: 0, row: 0, col: 0 }, &mut out);
    out
}

/// Writes a node's samples into a finer full-map grid by bilinear interpolation.
/// `grid` is the node's NODE_GRID² samples; `value` maps one sample to the output type.
fn paint_node<T: Copy>(out: &mut [T], out_size: usize, key: NodeKey, max_depth: u32, cells: usize, sample: impl Fn(f32, f32) -> T) {
    let scale = 1usize << (max_depth - key.depth);
    let span = cells * scale;
    let (r0, c0) = (key.row as usize * span, key.col as usize * span);
    for r in 0..=span {
        let row = r0 + r;
        if row >= out_size {
            break;
        }
        for c in 0..=span {
            let col = c0 + c;
            if col >= out_size {
                break;
            }
            out[row * out_size + col] = sample(r as f32 / scale as f32, c as f32 / scale as f32);
        }
    }
}

fn bilinear(grid: &[f32], side: usize, offset: usize, r: f32, c: f32) -> f32 {
    let (r, c) = (r + offset as f32, c + offset as f32);
    let (r0, c0) = (r.floor() as usize, c.floor() as usize);
    let (r1, c1) = ((r0 + 1).min(side - 1), (c0 + 1).min(side - 1));
    let (fr, fc) = (r - r0 as f32, c - c0 as f32);
    let at = |r: usize, c: usize| grid[r * side + c];
    let top = at(r0, c0) * (1.0 - fc) + at(r0, c1) * fc;
    let bottom = at(r1, c0) * (1.0 - fc) + at(r1, c1) * fc;
    top * (1.0 - fr) + bottom * fr
}

/// The node record table sits at the end of the tree, but records vary in size, so its start is
/// found by parsing candidates that end exactly at the trailer and only name shipped chunks.
fn read_records(archive: &Archive, d: &[u8], count: usize) -> Result<Vec<NodeRecord>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let end = d.len().checked_sub(TABLE_TRAILER).context("terrain tree too small")?;
    let earliest = end.saturating_sub(count * RECORD_MAX);
    let latest = end.checked_sub(count * RECORD_MIN).context("terrain record table larger than the tree")?;
    for start in (earliest..=latest).rev() {
        let mut r = Cursor::new(d);
        r.set_position(start as u64);
        let Ok(records) = r.read_le_args::<Vec<NodeRecord>>(binrw::VecArgs { count, inner: () }) else { continue };
        if r.position() as usize != end {
            continue;
        }
        let shipped = |c: &ChunkRef| archive.has_chunk(&c.chunk);
        if records.iter().all(|rec| shipped(&rec.node) && rec.children.as_ref().is_none_or(shipped)) {
            return Ok(records);
        }
    }
    anyhow::bail!("terrain node record table not found")
}

/// Loads a terrain `.streamingtree` resource: full-resolution heights, the surface and the
/// mesh-scattering masks.
pub fn load_terrain(archive: &Archive, tree_res: &str) -> Result<(Heightfield, TerrainSurface, ScatterMasks)> {
    let (_, d) = archive.read_res(tree_res)?;
    let mut r = Cursor::new(&d);
    let header = TreeHeader::read(&mut r).context("terrain streaming tree header")?;
    let scale = header.height_scale / 65535.0;
    let to_metres = |grid: &[u16]| grid.iter().map(|&h| h as f32 * scale).collect::<Vec<f32>>();

    r.seek(SeekFrom::Start(ROOT_GRID_AT))?;
    let root: Vec<u16> = r.read_le_args(binrw::VecArgs { count: NODE_GRID * NODE_GRID, inner: () })?;

    let records = read_records(archive, &d, header.node_count.saturating_sub(1) as usize)?;
    let keys = layout_nodes(&records);
    ensure!(keys.len() == records.len(), "terrain tree layout consumed {} of {} nodes", keys.len(), records.len());

    // Every node, including children packed into a record's extra chunk (reverse clockwise order).
    let mut nodes: Vec<(NodeKey, NodeSource)> = keys.iter().enumerate().map(|(i, k)| (*k, NodeSource::Own(i))).collect();
    for (i, _) in records.iter().enumerate().filter(|(_, r)| r.children.is_some()) {
        for (index, (dr, dc)) in CLOCKWISE.iter().rev().enumerate() {
            let k = keys[i];
            nodes.push((NodeKey { depth: k.depth + 1, row: k.row * 2 + dr, col: k.col * 2 + dc }, NodeSource::Packed { record: i, index }));
        }
    }
    let max_depth = nodes.iter().map(|(k, _)| k.depth).max().unwrap_or(0);

    // Heights at the deepest level's spacing; the root seeds areas without finer nodes.
    let size = NODE_CELLS * (1 << max_depth) + 1;
    let mut heights = vec![0.0f32; size * size];
    let root_m = to_metres(&root);
    let root_key = NodeKey { depth: 0, row: 0, col: 0 };
    paint_node(&mut heights, size, root_key, max_depth, NODE_CELLS, |r, c| bilinear(&root_m, NODE_GRID, NODE_APRON, r, c));

    // Colour at 1 px per height cell; coarse nodes paint first and finer ones refine.
    let color_size = size;
    let mut color = vec![[128u8, 128, 128]; color_size * color_size];

    nodes.sort_by_key(|(k, _)| k.depth);
    let mut packed: HashMap<usize, Vec<u8>> = HashMap::new();
    let mut own_masks: Vec<Vec<u8>> = vec![Vec::new(); records.len()];
    for (key, source) in &nodes {
        let (grid, color_bc1) = match source {
            NodeSource::Own(i) => {
                let rec = &records[*i].node;
                let payload = archive.read_chunk(&rec.chunk).with_context(|| format!("terrain node {key:?}"))?;
                ensure!(payload.len() as u32 == rec.size, "terrain node {key:?}: size mismatch");
                let (masks, has_color) =
                    node_layout(payload.len()).with_context(|| format!("terrain node {key:?}: unexpected size {}", payload.len()))?;
                let node = NodePayload::read_le_args(&mut Cursor::new(&payload), (masks, has_color))?;
                own_masks[*i] = node.masks;
                (node.grid, node.color_bc1)
            }
            NodeSource::Packed { record, index } => {
                let extra = records[*record].children.as_ref().expect("packed nodes come from records with children");
                if !packed.contains_key(record) {
                    let data = archive.read_chunk(&extra.chunk).with_context(|| format!("terrain children of node {key:?}"))?;
                    ensure!(data.len() >= 4 * GRID_BYTES, "terrain children of node {key:?}: chunk too small");
                    packed.insert(*record, data);
                }
                let mut r = Cursor::new(&packed[record]);
                r.seek(SeekFrom::Start((index * GRID_BYTES) as u64))?;
                (NodeGrid::read(&mut r)?, None)
            }
        };
        let h = to_metres(&grid.heights);
        paint_node(&mut heights, size, *key, max_depth, NODE_CELLS, |r, c| bilinear(&h, NODE_GRID, NODE_APRON, r, c));

        let Some(color_bc1) = color_bc1 else { continue };
        let rgba = decode_bc1(&color_bc1, COLOR_BLOCKS);
        let channel = |k: usize| rgba.iter().skip(k).step_by(4).map(|&v| v as f32).collect::<Vec<f32>>();
        let (cr, cg, cb) = (channel(0), channel(1), channel(2));
        // The colour map has 2 px per height cell inside its apron.
        let px = (COLOR_SIDE - 2 * COLOR_APRON) as f32 / NODE_CELLS as f32;
        let sample = |g: &[f32], r: f32, c: f32| bilinear(g, COLOR_SIDE, COLOR_APRON, r * px, c * px).clamp(0.0, 255.0) as u8;
        paint_node(&mut color, color_size, *key, max_depth, NODE_CELLS, |r, c| [sample(&cr, r, c), sample(&cg, r, c), sample(&cb, r, c)]);
    }

    let (min, max) = (header.aabb_min, header.aabb_max);
    let heightfield = Heightfield { origin: Vec2::new(min[0], min[2]), cell: (max[0] - min[0]) / (size - 1) as f32, size, heights };
    let color = color.into_iter().flat_map(|[r, g, b]| [r, g, b, 255]).collect();

    let layers = level_layers(tree_res);
    // Where each node's masks are: its own chunk, or (packed children) shared after the four grids.
    let mut sources: HashMap<NodeKey, MaskSource> = HashMap::new();
    for (key, source) in &nodes {
        sources.insert(
            *key,
            match source {
                NodeSource::Own(i) => MaskSource::Own(&own_masks[*i]),
                NodeSource::Packed { record, .. } => MaskSource::Packed(*record),
            },
        );
    }
    let shared: HashMap<usize, &[u8]> = packed.iter().map(|(r, data)| (*r, &data[4 * GRID_BYTES..])).collect();
    let painted = find_coverage(&d, max_depth, &sources, &shared).map(|coverage| paint_layers(&heightfield, layers.len(), &coverage));
    let (opacity, scatter) = match painted {
        Some((alpha, scatter)) => (Some(layer_opacity(&alpha, layers.len())), scatter),
        None => (None, ScatterMasks::default()),
    };
    let painted = opacity.is_some();
    let opacity = opacity.unwrap_or_else(|| slope_opacity(&heightfield, layers.len()));
    Ok((heightfield, TerrainSurface { color, color_size, layers, opacity, painted }, scatter))
}

/// Where a node's paint masks are.
enum MaskSource<'a> {
    Own(&'a [u8]),
    /// Shared by a record's four packed children, taken in block order.
    Packed(usize),
}

/// Reads the coverage blocks of `key`'s subtree, depth first; an empty block has no subtree.
fn read_coverage(r: &mut Cursor<&[u8]>, key: NodeKey, max_depth: u32, out: &mut Vec<(NodeKey, CoverageBlock)>) -> Option<()> {
    let block = CoverageBlock::read(r).ok()?;
    let descend = !block.entries.is_empty() && key.depth < max_depth;
    out.push((key, block));
    if descend {
        for (dr, dc) in CLOCKWISE {
            read_coverage(r, NodeKey { depth: key.depth + 1, row: key.row * 2 + dr, col: key.col * 2 + dc }, max_depth, out)?;
        }
    }
    Some(())
}

/// Finds the coverage blocks and pairs each with its masks. The list's offset is not recorded, so
/// it is the one place where blocks parse with exactly every node's mask count.
fn find_coverage<'a>(
    d: &[u8],
    max_depth: u32,
    sources: &HashMap<NodeKey, MaskSource<'a>>,
    shared: &HashMap<usize, &'a [u8]>,
) -> Option<Vec<(CoverageBlock, &'a [u8])>> {
    let first_key = NodeKey { depth: 1, row: 0, col: 0 };
    let first_masks = match sources.get(&first_key)? {
        MaskSource::Own(m) => Some(m.len() / MASK_BYTES),
        MaskSource::Packed(_) => None,
    };
    (0..d.len().saturating_sub(7)).find_map(|o| {
        // Cheap prefilter on the first block's header: flag, total >= partial, zero word.
        let total = u16::from_le_bytes([d[o + 1], d[o + 2]]);
        let partial = u16::from_le_bytes([d[o + 3], d[o + 4]]);
        if d[o] > 1 || first_masks.is_some_and(|n| n != usize::from(partial)) || total < partial || d[o + 5] != 0 || d[o + 6] != 0 {
            return None;
        }
        let mut r = Cursor::new(d);
        r.set_position(o as u64);
        let mut blocks = Vec::new();
        for (dr, dc) in CLOCKWISE {
            read_coverage(&mut r, NodeKey { depth: 1, row: dr, col: dc }, max_depth, &mut blocks)?;
        }
        // Pair blocks with masks; every mask must be used exactly once. Packed children store
        // their masks like their grids, in reverse clockwise order, so they are laid out last first.
        let mut offsets: HashMap<usize, usize> = HashMap::new();
        let mut packed_at: Vec<Option<usize>> = vec![None; blocks.len()];
        for (i, (key, block)) in blocks.iter().enumerate().rev() {
            if let Some(MaskSource::Packed(record)) = sources.get(key) {
                let at = offsets.entry(*record).or_default();
                packed_at[i] = Some(*at);
                *at += usize::from(block.partial) * MASK_BYTES;
            }
        }
        let mut out = Vec::with_capacity(blocks.len());
        for ((key, block), at) in blocks.into_iter().zip(packed_at) {
            let n = usize::from(block.partial) * MASK_BYTES;
            let masks: &[u8] = match (sources.get(&key), at) {
                (Some(MaskSource::Own(m)), _) if m.len() == n => m,
                (Some(MaskSource::Packed(record)), Some(at)) => shared[record].get(at..at + n)?,
                (None, _) if n == 0 => &[],
                _ => return None,
            };
            out.push((block, masks));
        }
        let taken = offsets;
        let own_used: usize = out.iter().map(|(_, m)| m.len()).sum::<usize>() - taken.values().sum::<usize>();
        let own_total: usize = sources.values().map(|s| if let MaskSource::Own(m) = s { m.len() } else { 0 }).sum();
        let shared_used = shared.iter().all(|(r, m)| taken.get(r).copied().unwrap_or(0) == m.len());
        (own_used == own_total && shared_used).then_some(out)
    })
}

/// Density masks of the mesh-scattering layers (ids past the textured ones), on the heightfield's
/// grid, row-major by game Z.
#[derive(Default)]
pub struct ScatterMasks(pub Vec<(usize, Vec<u8>)>);

/// Per-sample opacity of every textured layer (`MAX_LAYERS` bytes per heightfield sample) and the
/// scattering layers' masks: coverage rects paint coarse to fine, each replacing what coarser
/// nodes painted under it.
fn paint_layers(hf: &Heightfield, layer_count: usize, coverage: &[(CoverageBlock, &[u8])]) -> (Vec<[u8; MAX_LAYERS]>, ScatterMasks) {
    // (rect, [(layer, mask or full)]) for every rect any node paints.
    type Paint<'a> = ([f32; 4], Vec<(usize, Option<&'a [u8]>)>);
    let mut rects: Vec<Paint> = Vec::new();
    for (block, masks) in coverage {
        let mut used = 0;
        for e in &block.entries {
            let mask = if e.full == 1 {
                None
            } else {
                used += 1;
                Some(&masks[(used - 1) * MASK_BYTES..used * MASK_BYTES])
            };
            let paints = match rects.iter().rposition(|(r, _)| *r == e.rect) {
                Some(i) => &mut rects[i].1,
                None => {
                    rects.push((e.rect, Vec::new()));
                    &mut rects.last_mut().expect("just pushed").1
                }
            };
            paints.push((usize::from(e.layer), mask));
        }
    }
    rects.sort_by(|a, b| (b.0[2] - b.0[0]).total_cmp(&(a.0[2] - a.0[0])));

    let n = hf.size;
    let mut base = [0u8; MAX_LAYERS];
    base[0] = 255;
    let mut alpha = vec![base; n * n];
    let mut scatter_ids: Vec<usize> = rects.iter().flat_map(|(_, p)| p.iter().map(|(l, _)| *l)).filter(|&l| l >= layer_count).collect();
    scatter_ids.sort_unstable();
    scatter_ids.dedup();
    let mut scatter: Vec<(usize, Vec<u8>)> = scatter_ids.into_iter().map(|l| (l, vec![0u8; n * n])).collect();
    for (rect, paints) in &rects {
        let to_col = |x: f32| (x - hf.origin.x) / hf.cell;
        let to_row = |z: f32| (z - hf.origin.y) / hf.cell;
        let (c0, c1) = (to_col(rect[0]).ceil().max(0.0) as usize, (to_col(rect[2]).floor() as usize).min(n - 1));
        let (r0, r1) = (to_row(rect[1]).ceil().max(0.0) as usize, (to_row(rect[3]).floor() as usize).min(n - 1));
        let (sx, sz) = (MASK_SPAN / (rect[2] - rect[0]), MASK_SPAN / (rect[3] - rect[1]));
        for row in r0..=r1 {
            let v = ((hf.origin.y + row as f32 * hf.cell) - rect[1]) * sz;
            for col in c0..=c1 {
                let u = ((hf.origin.x + col as f32 * hf.cell) - rect[0]) * sx;
                let mut a = [0u8; MAX_LAYERS];
                for (_, grid) in &mut scatter {
                    grid[row * n + col] = 0;
                }
                for &(layer, mask) in paints {
                    let value = match mask {
                        None => 255,
                        Some(m) => bilinear_u8(m, MASK_SIDE, v, u),
                    };
                    if layer < layer_count {
                        a[layer] = value;
                    } else if let Some((_, grid)) = scatter.iter_mut().find(|(l, _)| *l == layer) {
                        grid[row * n + col] = value;
                    }
                }
                alpha[row * n + col] = a;
            }
        }
    }
    (alpha, ScatterMasks(scatter))
}

fn bilinear_u8(grid: &[u8], side: usize, r: f32, c: f32) -> u8 {
    let (r0, c0) = ((r.max(0.0) as usize).min(side - 2), (c.max(0.0) as usize).min(side - 2));
    let (fr, fc) = ((r - r0 as f32).clamp(0.0, 1.0), (c - c0 as f32).clamp(0.0, 1.0));
    let at = |r: usize, c: usize| f32::from(grid[r * side + c]);
    let top = at(r0, c0) * (1.0 - fc) + at(r0, c0 + 1) * fc;
    let bottom = at(r0 + 1, c0) * (1.0 - fc) + at(r0 + 1, c0 + 1) * fc;
    (top * (1.0 - fr) + bottom * fr).round() as u8
}

/// Layer opacities packed for the shader: layers 0-3 and 4-7, layer 0 opaque.
fn layer_opacity(alpha: &[[u8; MAX_LAYERS]], layer_count: usize) -> [Vec<u8>; 2] {
    let mut out = [vec![0u8; alpha.len() * 4], vec![0u8; alpha.len() * 4]];
    for (i, a) in alpha.iter().enumerate() {
        for layer in 0..layer_count.min(8) {
            out[layer / 4][i * 4 + layer % 4] = if layer == 0 { 255 } else { a[layer] };
        }
    }
    out
}

/// Below this weight the game's terrain shader leaves a layer out.
pub const LAYER_THRESHOLD: f32 = 0.01;

/// Blend weights from layer opacities, as the game's terrain G-buffer shaders weigh their layers
/// (DXBC d883cbbf): each layer covers those below it by its opacity, layer 0 is opaque, and a
/// layer whose weight is at most [`LAYER_THRESHOLD`] is left out without renormalising the rest.
/// `terrain.wesl` does the same per pixel, from bilinearly sampled opacities.
pub fn cascade(opacity: &[f32]) -> [f32; MAX_LAYERS] {
    let mut w = [0.0; MAX_LAYERS];
    let mut rest = 1.0;
    for layer in (0..opacity.len().min(MAX_LAYERS)).rev() {
        let o = if layer == 0 { 1.0 } else { opacity[layer] };
        let weight = o * rest;
        rest *= 1.0 - o;
        if weight > LAYER_THRESHOLD {
            w[layer] = weight;
        }
    }
    w
}

/// Stand-in opacities for terrains without paint data: the base layer, the last layer on slopes.
fn slope_opacity(hf: &Heightfield, layer_count: usize) -> [Vec<u8>; 2] {
    let n = hf.size;
    let steep = layer_count.saturating_sub(1);
    let mut out = [vec![0u8; n * n * 4], vec![0u8; n * n * 4]];
    for row in 0..n {
        for col in 0..n {
            let slope = 1.0 - hf.normal_at(col, row).y;
            let t = ((slope - 0.2) / 0.18).clamp(0.0, 1.0);
            let i = row * n + col;
            out[0][i * 4] = 255;
            if steep > 0 {
                out[steep / 4][i * 4 + steep % 4] = (t * 255.0).round() as u8;
            }
        }
    }
    out
}

/// Edge length of a render tile in heightfield cells.
pub const TILE_CELLS: usize = 128;
/// Flat tiles are meshed this many times coarser.
const FLAT_STEP: usize = 16;
/// Height range under which a tile counts as flat, metres.
const FLAT_TOLERANCE: f32 = 0.25;
/// Skirt depth hiding cracks between tiles of different resolution, metres.
const SKIRT: f32 = 3.0;

impl Heightfield {
    /// Render tiles in Bevy space, each with vertex positions already in world space.
    pub fn tile_meshes(&self) -> Vec<Mesh> {
        let hf = self;
        let tiles = (hf.size - 1).div_ceil(TILE_CELLS);
        let mut meshes = Vec::with_capacity(tiles * tiles);
        for tr in 0..tiles {
            for tc in 0..tiles {
                let (r0, c0) = (tr * TILE_CELLS, tc * TILE_CELLS);
                let (r1, c1) = ((r0 + TILE_CELLS).min(hf.size - 1), (c0 + TILE_CELLS).min(hf.size - 1));
                let (mut lo, mut hi) = (f32::MAX, f32::MIN);
                for r in r0..=r1 {
                    for c in c0..=c1 {
                        let h = hf.at(c, r);
                        lo = lo.min(h);
                        hi = hi.max(h);
                    }
                }
                let step = if hi - lo < FLAT_TOLERANCE { FLAT_STEP } else { 1 };
                meshes.push(self.tile_mesh(r0, c0, r1, c1, step));
            }
        }
        meshes
    }

    fn tile_mesh(&self, r0: usize, c0: usize, r1: usize, c1: usize, step: usize) -> Mesh {
        let hf = self;
        let rows: Vec<usize> = (r0..=r1).step_by(step).chain((!(r1 - r0).is_multiple_of(step)).then_some(r1)).collect();
        let cols: Vec<usize> = (c0..=c1).step_by(step).chain((!(c1 - c0).is_multiple_of(step)).then_some(c1)).collect();
        let (nr, nc) = (rows.len(), cols.len());
        let mut positions = Vec::with_capacity(nr * nc + 2 * (nr + nc));
        let mut normals = Vec::with_capacity(positions.capacity());
        let pos = |r: usize, c: usize, drop: f32| {
            let x = hf.origin.x + c as f32 * hf.cell;
            let z = hf.origin.y + r as f32 * hf.cell;
            space::vec3(Vec3::new(x, hf.at(c, r) - drop, z)).to_array()
        };
        for &r in &rows {
            for &c in &cols {
                positions.push(pos(r, c, 0.0));
                normals.push(hf.normal_at(c, r).to_array());
            }
        }
        let mut indices: Vec<u32> = Vec::with_capacity((nr - 1) * (nc - 1) * 6);
        for i in 0..nr - 1 {
            for j in 0..nc - 1 {
                let a = (i * nc + j) as u32;
                let (right, down) = (a + 1, a + nc as u32);
                // Counter-clockwise seen from above: game +X runs along Bevy -X, game +Z along Bevy -Z.
                indices.extend_from_slice(&[a, down, right, right, down, down + 1]);
            }
        }
        // Skirts: each border edge gets a strip hanging below the surface.
        let mut skirt = |border: Vec<(usize, usize, u32)>| {
            let base = positions.len() as u32;
            for &(r, c, _) in &border {
                positions.push(pos(r, c, SKIRT));
                normals.push(hf.normal_at(c, r).to_array());
            }
            for k in 0..border.len() - 1 {
                let (top_a, top_b) = (border[k].2, border[k + 1].2);
                let (low_a, low_b) = (base + k as u32, base + k as u32 + 1);
                // Both windings: skirts are seen from either side.
                indices.extend_from_slice(&[top_a, top_b, low_a, top_b, low_b, low_a]);
                indices.extend_from_slice(&[top_a, low_a, top_b, top_b, low_a, low_b]);
            }
        };
        let idx = |i: usize, j: usize| (i * nc + j) as u32;
        skirt((0..nc).map(|j| (rows[0], cols[j], idx(0, j))).collect());
        skirt((0..nc).map(|j| (rows[nr - 1], cols[j], idx(nr - 1, j))).collect());
        skirt((0..nr).map(|i| (rows[i], cols[0], idx(i, 0))).collect());
        skirt((0..nr).map(|i| (rows[i], cols[nc - 1], idx(i, nc - 1))).collect());

        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
            .with_inserted_indices(Indices::U32(indices))
    }
}

impl TerrainSurface {
    /// The colour-modulation map as a Bevy image. Kept linear so neutral grey stays 0.5.
    pub fn color_image(&self) -> Image {
        let mut image = Image::new(
            Extent3d { width: self.color_size as u32, height: self.color_size as u32, depth_or_array_layers: 1 },
            TextureDimension::D2,
            self.color.clone(),
            TextureFormat::Rgba8Unorm,
            RenderAssetUsages::RENDER_WORLD,
        );
        image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            mag_filter: ImageFilterMode::Linear,
            min_filter: ImageFilterMode::Linear,
            ..ImageSamplerDescriptor::linear()
        });
        image
    }

    /// Layer opacity maps (layers 0-3, 4-7) as Bevy images, linear and clamped.
    pub fn opacity_images(&self) -> [Image; 2] {
        let side = (self.opacity[0].len() / 4).isqrt() as u32;
        self.opacity.clone().map(|data| {
            let mut image = Image::new(
                Extent3d { width: side, height: side, depth_or_array_layers: 1 },
                TextureDimension::D2,
                data,
                TextureFormat::Rgba8Unorm,
                RenderAssetUsages::RENDER_WORLD,
            );
            image.sampler = ImageSampler::linear();
            image
        })
    }

    /// Average linear albedo of each textured layer (its two diffuse textures mixed evenly).
    pub fn layer_albedos(&self, archive: &Archive) -> Vec<Vec3> {
        let average = |name: &str| crate::fbassets::load_texture(archive, name, true).ok().and_then(|img| texture_average(&img));
        self.layers
            .iter()
            .map(|l| match (average(&l.diffuse_a), l.diffuse_b.as_deref().and_then(average)) {
                (Some(a), Some(b)) => (a + b) * 0.5,
                (Some(c), None) | (None, Some(c)) => c,
                (None, None) => Vec3::splat(UNKNOWN_ALBEDO),
            })
            .collect()
    }

    /// Ground albedo the terrain shader produces at `uv` over the heightfield's extent (u along
    /// game X, v along game Z): layers blended by their painted weights, modulated twice by the
    /// colour map. Linear RGB.
    pub fn albedo_at(&self, layers: &[Vec3], uv: Vec2) -> Vec3 {
        let inside = (0.0..1.0).contains(&uv.x) && (0.0..1.0).contains(&uv.y);
        let mut albedo = Vec3::splat(UNKNOWN_ALBEDO);
        let side = (self.opacity[0].len() / 4).isqrt();
        if inside && side > 0 && !layers.is_empty() {
            let cell = |n: usize, t: f32| ((t * n as f32) as usize).min(n - 1);
            let i = (cell(side, uv.y) * side + cell(side, uv.x)) * 4;
            let opacity: Vec<f32> = (0..layers.len().min(8)).map(|l| self.opacity[l / 4][i + l % 4] as f32 / 255.0).collect();
            albedo = layers.iter().zip(cascade(&opacity)).map(|(c, w)| *c * w).sum();
        }
        let n = self.color_size;
        if inside && n > 0 {
            let i = (((uv.y * n as f32) as usize).min(n - 1) * n + ((uv.x * n as f32) as usize).min(n - 1)) * 4;
            if let Some(c) = self.color.get(i..i + 3) {
                // Applied twice around 0.5, as in terrain.wesl.
                let modulation = Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32) / 255.0 * 2.0;
                albedo *= modulation * modulation;
            }
        }
        albedo
    }

    /// Game-space rectangle `(min_x, min_z, size_x, size_z)` the colour map spans; rows run along game Z.
    pub fn color_bounds(hf: &Heightfield) -> Vec4 {
        Vec4::new(hf.origin.x, hf.origin.y, hf.extent(), hf.extent())
    }
}

/// Albedo assumed for ground without texture data.
const UNKNOWN_ALBEDO: f32 = 0.25;

/// A BC1/BC3 texture's average linear colour, from its last mip: the smallest mip's single 4×4
/// block already averages the whole texture.
pub fn texture_average(image: &Image) -> Option<Vec3> {
    use TextureFormat as F;
    let data = image.data.as_ref()?;
    let bc3 = match image.texture_descriptor.format {
        F::Bc1RgbaUnorm | F::Bc1RgbaUnormSrgb => false,
        F::Bc3RgbaUnorm | F::Bc3RgbaUnormSrgb => true,
        _ => return None,
    };
    // The colour block is the last 8 bytes either way (BC3 puts 8 bytes of alpha before it).
    let block = data.get(data.len().checked_sub(8)?..)?;
    let rgb565 = |v: u16| Vec3::new(((v >> 11) & 31) as f32 / 31.0, ((v >> 5) & 63) as f32 / 63.0, (v & 31) as f32 / 31.0);
    let (c0, c1) = (u16::from_le_bytes([block[0], block[1]]), u16::from_le_bytes([block[2], block[3]]));
    let (a, b) = (rgb565(c0), rgb565(c1));
    let palette = if bc3 || c0 > c1 { [a, b, (2.0 * a + b) / 3.0, (a + 2.0 * b) / 3.0] } else { [a, b, (a + b) * 0.5, Vec3::ZERO] };
    let indices = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
    let avg = (0..16).map(|i| palette[((indices >> (i * 2)) & 3) as usize]).sum::<Vec3>() / 16.0;
    let linear = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    Some(Vec3::new(linear(avg.x), linear(avg.y), linear(avg.z)))
}

/// A 1×1 linear RGBA8 texture that tiles.
pub fn solid_image(rgba: [u8; 4]) -> Image {
    let mut image = Image::new(
        Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        TextureDimension::D2,
        rgba.to_vec(),
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = tiling_sampler();
    image
}

/// Sampler settings for tiling layer textures.
pub fn tiling_sampler() -> ImageSampler {
    ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        // The game's layer sampler: anisotropic, at most 4 taps, no mip bias.
        anisotropy_clamp: 4,
        ..ImageSamplerDescriptor::linear()
    })
}

pub type TerrainMaterial = ExtendedMaterial<bevy::prelude::StandardMaterial, TerrainExtension>;

/// Layer blending for the terrain shader: per-sample layer opacities, each layer's textures
/// (diffuse A, diffuse B, detail mask, normals of A and B), and the colour map.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone)]
pub struct TerrainExtension {
    /// Colour and weight map placement in game space: min x, min z, size x, size z.
    #[uniform(100)]
    pub color_bounds: Vec4,
    /// Per layer, repeats per metre: x diffuse A (and its normal), y diffuse B (and its normal),
    /// z mask.
    #[uniform(100)]
    pub tiling: [Vec4; MAX_LAYERS],
    /// x: texels per side of the weight and colour maps.
    #[uniform(100)]
    pub map_texels: Vec4,
    #[texture(101)]
    #[sampler(102)]
    pub color_map: Handle<Image>,
    /// Opacity of layers 0-3.
    #[texture(103)]
    pub opacity0: Handle<Image>,
    /// Opacity of layers 4-7.
    #[texture(104)]
    pub opacity1: Handle<Image>,
    /// Its sampler (binding 105) tiles every layer texture.
    #[texture(106)]
    #[sampler(105)]
    pub layer0_a: Handle<Image>,
    #[texture(107)]
    pub layer0_b: Handle<Image>,
    #[texture(108)]
    pub layer0_mask: Handle<Image>,
    #[texture(109)]
    pub layer0_normal_a: Handle<Image>,
    #[texture(110)]
    pub layer0_normal_b: Handle<Image>,
    #[texture(111)]
    pub layer1_a: Handle<Image>,
    #[texture(112)]
    pub layer1_b: Handle<Image>,
    #[texture(113)]
    pub layer1_mask: Handle<Image>,
    #[texture(114)]
    pub layer1_normal_a: Handle<Image>,
    #[texture(115)]
    pub layer1_normal_b: Handle<Image>,
    #[texture(116)]
    pub layer2_a: Handle<Image>,
    #[texture(117)]
    pub layer2_b: Handle<Image>,
    #[texture(118)]
    pub layer2_mask: Handle<Image>,
    #[texture(119)]
    pub layer2_normal_a: Handle<Image>,
    #[texture(120)]
    pub layer2_normal_b: Handle<Image>,
    #[texture(121)]
    pub layer3_a: Handle<Image>,
    #[texture(122)]
    pub layer3_b: Handle<Image>,
    #[texture(123)]
    pub layer3_mask: Handle<Image>,
    #[texture(124)]
    pub layer3_normal_a: Handle<Image>,
    #[texture(125)]
    pub layer3_normal_b: Handle<Image>,
    #[texture(126)]
    pub layer4_a: Handle<Image>,
    #[texture(127)]
    pub layer4_b: Handle<Image>,
    #[texture(128)]
    pub layer4_mask: Handle<Image>,
    #[texture(129)]
    pub layer4_normal_a: Handle<Image>,
    #[texture(130)]
    pub layer4_normal_b: Handle<Image>,
    #[texture(131)]
    pub layer5_a: Handle<Image>,
    #[texture(132)]
    pub layer5_b: Handle<Image>,
    #[texture(133)]
    pub layer5_mask: Handle<Image>,
    #[texture(134)]
    pub layer5_normal_a: Handle<Image>,
    #[texture(135)]
    pub layer5_normal_b: Handle<Image>,
    #[uniform(136)]
    pub light: crate::lighting::FbLight,
    /// The decal pass's targets ([`crate::decals::DecalTargets`]), read per screen pixel.
    #[texture(143)]
    pub decal_normal: Handle<Image>,
    #[texture(144)]
    pub decal_albedo: Handle<Image>,
}

impl MaterialExtension for TerrainExtension {
    fn fragment_shader() -> ShaderRef {
        "embedded://cnc_assets/terrain.wesl".into()
    }
}

pub struct TerrainMaterialPlugin;

impl Plugin for TerrainMaterialPlugin {
    fn build(&self, app: &mut App) {
        bevy::shader::load_shader_library!(app, "fb_lighting.wesl");
        embedded_asset!(app, "terrain.wesl");
        app.add_plugins((bevy::pbr::MaterialPlugin::<TerrainMaterial>::default(), crate::decals::TerrainDecalsPlugin, crate::water::WaterPlugin));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_cascade_like_the_game_shader_and_faint_ones_drop_out() {
        // d883cbbf with masks m1 (layer 1) and m2 (layer 2): w2 = m2, w1 = (1 - m2) m1,
        // w0 = (1 - m2) - (1 - m2) m1; each layer is drawn only when its weight exceeds 0.01.
        // Layer 0 is opaque whatever its mask says.
        let w = cascade(&[0.0, 0.5, 0.25]);
        assert_eq!(&w[..3], &[0.375, 0.375, 0.25]);
        assert!(w[3..].iter().all(|&x| x == 0.0));
        // An almost opaque top layer leaves the base at 0.005: dropped, and the rest keeps its
        // weight rather than being renormalised to 1.
        let w = cascade(&[1.0, 0.0, 0.995]);
        assert_eq!(w[0], 0.0);
        assert!((w[2] - 0.995).abs() < 1e-6);
    }

    fn entry(layer: u8, rect: [f32; 4], full: bool) -> CoverageEntry {
        CoverageEntry { layer, rect, full: u8::from(full) }
    }

    fn block(entries: Vec<CoverageEntry>) -> CoverageBlock {
        let partial = entries.iter().filter(|e| e.full == 0).count() as u16;
        CoverageBlock { partial, entries }
    }

    #[test]
    fn scatter_ids_get_their_own_masks_and_finer_rects_replace_them() {
        // 11×11 samples at 1 m from (0, 0); two textured layers.
        let hf = Heightfield { origin: Vec2::ZERO, cell: 1.0, size: 11, heights: vec![0.0; 121] };
        let coarse = block(vec![entry(1, [0.0, 0.0, 10.0, 10.0], true), entry(4, [0.0, 0.0, 10.0, 10.0], true)]);
        // A finer node over x, z in [0, 4] paints layer 1 only: scatter layer 4 is cleared there.
        let fine = block(vec![entry(1, [0.0, 0.0, 4.0, 4.0], true)]);
        // Layer 6 paints a mask that is 0 on its first texel row and 255 elsewhere.
        let mut mask = vec![255u8; MASK_BYTES];
        mask[..MASK_SIDE].fill(0);
        let masked = block(vec![entry(6, [6.0, 6.0, 10.0, 10.0], false)]);
        let coverage = [(coarse, &[][..]), (fine, &[][..]), (masked, &mask[..])];
        let (alpha, ScatterMasks(scatter)) = paint_layers(&hf, 2, &coverage);

        let ids: Vec<usize> = scatter.iter().map(|(l, _)| *l).collect();
        assert_eq!(ids, [4, 6]);
        let at = |grid: &[u8], x: usize, z: usize| grid[z * 11 + x];
        let (four, six) = (&scatter[0].1, &scatter[1].1);
        assert_eq!(at(four, 8, 2), 255);
        assert_eq!(at(four, 2, 2), 0, "finer rect without layer 4");
        assert_eq!(at(six, 8, 9), 255);
        assert_eq!(at(six, 8, 6), 0, "mask row 0");
        assert_eq!(at(six, 2, 2), 0, "outside the rect");
        // Scatter ids never reach the textured layers' opacities.
        assert_eq!(alpha[2 * 11 + 8], [0, 255, 0, 0, 0, 0]);
    }
}
