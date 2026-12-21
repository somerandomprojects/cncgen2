//! Physics materials and the level's material grid, which together pick impact and movement
//! effects: the material of what hits (a projectile, a tread bone) against the material of what is
//! hit (a unit's armour, a structure, the ground).
//!
//! Every `MaterialPair` field imports a `MaterialContainerPair` of `materials/materialcontainer`;
//! its `PhysicsMaterialIndex` is the material. A level's `MaterialGridData` maps a material to a
//! grid row through `MaterialIndexMap`, and `InteractionGrid[row].Items[column]` holds the relation
//! properties of two materials (`MaterialRelationEffectData.ImpactEffects`,
//! `MaterialRelationVehicleData.TrackEffect`, ...). A material the map doesn't list, and a surface
//! without one, use row 0, the grid's `DefaultMaterial`.
//!
//! Units carry their material on the entity (`RtsAntVehicleEntityData`, `RtsInfantryEntityData`);
//! structures only in their Havok physics resource, whose header lists the materials of its
//! shapes. The terrain's physics names none (its `TerrainPhysicsComponentData` is empty), so the
//! ground is the default material, the row the grid fills for what happens on the ground: a
//! helicopter's downwash, debris landing.

use std::collections::HashMap;
use std::sync::OnceLock;

use anyhow::{Context, Result};

use crate::blueprint::NameIndex;
use crate::ebx::{Ebx, Ref, Value};
use crate::fb::{Archive, Guid};

/// A physics material (`PhysicsMaterialIndex`).
pub type Material = u32;

const CONTAINER: &str = "materials/materialcontainer";

/// The physics material of every `MaterialContainerPair`, by instance GUID.
#[derive(Default)]
pub struct PhysicsMaterials {
    by_pair: HashMap<Guid, Material>,
}

static SHARED: OnceLock<PhysicsMaterials> = OnceLock::new();

impl PhysicsMaterials {
    /// The material container, read once per process (there is one game data set per process).
    pub fn shared(archive: &Archive) -> &'static PhysicsMaterials {
        SHARED.get_or_init(|| PhysicsMaterials::load(archive).unwrap_or_default())
    }

    fn load(archive: &Archive) -> Result<PhysicsMaterials> {
        let ebx = Ebx::parse(&archive.read_ebx(CONTAINER)?)?;
        let by_pair = ebx
            .instances_of("MaterialContainerPair")
            .filter_map(|i| Some((i.guid, i.value.field("PhysicsMaterialIndex")?.as_i64()? as Material)))
            .collect();
        Ok(PhysicsMaterials { by_pair })
    }

    /// The material a `MaterialPair` reference names.
    pub fn of(&self, pair: &Ref) -> Option<Material> {
        match pair {
            Ref::Import { instance, .. } => self.by_pair.get(instance).copied(),
            _ => None,
        }
    }
}

/// `FlagsAndIndex` of the default material pair (index 0 with the pair flag set).
const DEFAULT_PAIR: u32 = 0x0100_0000;

/// The first material a Havok physics resource's header lists other than the default: its table
/// of `FlagsAndIndex` values sits at the offset the header keeps at 44, counted at 40. The pair
/// index (low 24 bits) is the pair's position in the material container.
pub fn physics_resource_pair(res: &[u8]) -> Option<u32> {
    let u32_at = |at: usize| res.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")));
    let count = u32_at(40)? as usize;
    let table = u32_at(44)? as usize;
    (0..count.min(64)).filter_map(|i| u32_at(table + i * 4)).find(|&f| f >> 24 == 1 && f != DEFAULT_PAIR)
}

impl PhysicsMaterials {
    /// The material of the container's pair at `FlagsAndIndex` (pairs are stored in index order).
    pub fn of_flags(&self, archive: &Archive, flags: u32) -> Option<Material> {
        static ORDER: OnceLock<Vec<Material>> = OnceLock::new();
        let order = ORDER.get_or_init(|| {
            let Ok(ebx) = archive.read_ebx(CONTAINER).and_then(|d| Ebx::parse(&d)) else { return Vec::new() };
            let mut pairs: Vec<(u32, Material)> = ebx
                .instances_of("MaterialContainerPair")
                .filter_map(|i| {
                    let f = |n: &str| i.value.field(n).and_then(Value::as_i64);
                    Some(((f("FlagsAndIndex")? as u32) & 0x00FF_FFFF, f("PhysicsMaterialIndex")? as Material))
                })
                .collect();
            pairs.sort();
            pairs.into_iter().map(|(_, m)| m).collect()
        });
        order.get((flags & 0x00FF_FFFF) as usize).copied()
    }
}

/// What two materials do when they meet.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Relation {
    /// Effects played where one hits the other.
    pub impacts: Vec<String>,
    /// A vehicle's movement effect on the surface (`TrackEffect`).
    pub track: Option<String>,
}

/// A level's `MaterialGridData`.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct MaterialGrid {
    /// Grid row of each material (`MaterialIndexMap`).
    pub rows: Vec<u8>,
    /// Relations by (row, column).
    pub cells: HashMap<(u8, u8), Relation>,
}

impl MaterialGrid {
    /// The grid of the level `level` (`levels/.../<name>/<name>`).
    pub fn load(archive: &Archive, names: &NameIndex, level: &str) -> Result<MaterialGrid> {
        let name = format!("{level}/materialgrid_win32/grid");
        let ebx = Ebx::parse(&archive.read_ebx(&name)?).with_context(|| format!("parsing {name}"))?;
        let root = &ebx.instances.first().context("empty material grid")?.value;
        let rows = root.field("MaterialIndexMap").map_or(&[][..], Value::items).iter().map(|v| v.as_i64().unwrap_or(0) as u8).collect();
        let effect_names = |v: &Value| -> Vec<String> {
            v.items()
                .iter()
                .filter_map(|e| match e {
                    Value::Import(i) => names.get(&ebx.imports.get(*i)?.0).map(str::to_owned),
                    _ => None,
                })
                .collect()
        };
        let mut cells = HashMap::new();
        for (r, row) in root.field("InteractionGrid").map_or(&[][..], Value::items).iter().enumerate() {
            for (c, item) in row.field("Items").map_or(&[][..], Value::items).iter().enumerate() {
                let mut relation = Relation::default();
                let properties =
                    ["PhysicsMaterialProperties", "PhysicsPropertyProperties"].into_iter().flat_map(|f| item.field(f).map_or(&[][..], Value::items));
                for property in properties.filter_map(|p| ebx.instance(p)) {
                    match property.type_name.as_str() {
                        "MaterialRelationEffectData" => {
                            relation.impacts.extend(property.value.field("ImpactEffects").map(effect_names).unwrap_or_default())
                        }
                        "MaterialRelationVehicleData" => {
                            relation.track = property.value.field("TrackEffect").and_then(|e| effect_names(&Value::Array(vec![e.clone()])).pop());
                        }
                        _ => {}
                    }
                }
                if relation != Relation::default() {
                    cells.insert((r as u8, c as u8), relation);
                }
            }
        }
        Ok(MaterialGrid { rows, cells })
    }

    fn row(&self, material: Option<Material>) -> u8 {
        material.and_then(|m| self.rows.get(m as usize)).copied().unwrap_or(0)
    }

    /// How `a` and `b` meet (`None`: the default material), in either order.
    pub fn relation(&self, a: Option<Material>, b: Option<Material>) -> Option<&Relation> {
        let (a, b) = (self.row(a), self.row(b));
        self.cells.get(&(a, b)).or_else(|| self.cells.get(&(b, a)))
    }

    /// The effect played where something of material `projectile` hits `surface`.
    pub fn impact(&self, projectile: Option<Material>, surface: Option<Material>) -> Option<&str> {
        self.relation(projectile, surface)?.impacts.first().map(String::as_str)
    }

    /// Every effect the grid can play, to load ahead.
    pub fn effects(&self) -> impl Iterator<Item = &str> {
        self.cells.values().flat_map(|r| r.impacts.iter().chain(&r.track)).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slice of `dm_kapukai_1v1_jks`'s grid: materials 17 (a cannon shell), 35 (a medium tank's
    /// armour), 4 (the supply center's walls) and 72 (a tank's treads) on rows 10, 19, 2 and 39.
    fn kapukai() -> MaterialGrid {
        let mut rows = vec![0u8; 142];
        rows[4] = 2;
        rows[17] = 10;
        rows[35] = 19;
        rows[72] = 39;
        let mut cells = HashMap::new();
        let impact = |e: &str| Relation { impacts: vec![e.to_owned()], track: None };
        cells.insert((19, 10), impact("metal/fx_cannonhit_thickmetal"));
        cells.insert((2, 10), impact("concrete/fx_cannonhit_concrete"));
        cells.insert((0, 44), Relation { impacts: Vec::new(), track: Some("helo/fx_helo_movement".into()) });
        cells.insert((2, 39), Relation { impacts: Vec::new(), track: Some("vehicles/fx_vehicle_wheel_concrete_m".into()) });
        MaterialGrid { rows, cells }
    }

    #[test]
    fn a_hit_plays_the_projectiles_and_the_surfaces_relation_in_either_order() {
        let grid = kapukai();
        assert_eq!(grid.impact(Some(17), Some(35)), Some("metal/fx_cannonhit_thickmetal"));
        assert_eq!(grid.impact(Some(17), Some(4)), Some("concrete/fx_cannonhit_concrete"));
    }

    #[test]
    fn unlisted_materials_and_the_ground_are_the_default_row() {
        let grid = kapukai();
        // The default row has no impact for a cannon shell (only decals and penetration rules).
        assert_eq!(grid.impact(Some(17), None), None);
        // A material missing from the index map is the default material too.
        let mut helo = grid.clone();
        helo.rows[90] = 44;
        assert_eq!(helo.relation(Some(90), Some(141)).and_then(|r| r.track.as_deref()), Some("helo/fx_helo_movement"));
        assert_eq!(helo.relation(Some(90), None).and_then(|r| r.track.as_deref()), Some("helo/fx_helo_movement"));
        assert_eq!(grid.relation(Some(72), Some(4)).and_then(|r| r.track.as_deref()), Some("vehicles/fx_vehicle_wheel_concrete_m"));
    }

    #[test]
    fn a_physics_resource_names_its_first_non_default_material() {
        // es_supplycenter_physics_0_win32: three entries at 560, the first 0x01000014.
        let mut res = vec![0u8; 600];
        res[40..44].copy_from_slice(&3u32.to_le_bytes());
        res[44..48].copy_from_slice(&560u32.to_le_bytes());
        for (i, v) in [0x0100_0014u32, DEFAULT_PAIR, DEFAULT_PAIR].iter().enumerate() {
            res[560 + i * 4..564 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        assert_eq!(physics_resource_pair(&res), Some(0x0100_0014));
        // A resource listing only the default material names none.
        res[560..564].copy_from_slice(&DEFAULT_PAIR.to_le_bytes());
        assert_eq!(physics_resource_pair(&res), None);
    }
}
