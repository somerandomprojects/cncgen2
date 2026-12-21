//! Where a structure may be placed: the one rule both the place-structure command and the HUD's
//! ghost use ([`PlacementRules::check`]), so the preview and the outcome can't disagree.
//!
//! A structure goes on the 4 m build grid ([`snap_site`]), turned in quarter turns. Each build
//! cell it covers must be open ground: on the map, off cliffs and water, and clear of structures
//! and solid props. Props that structures crush (`AllowCrushOnStructurePlacement`: walls, crates,
//! trees) don't block; the new site clears them (`props::placement_crush`). The player's own and
//! allied units make way; an enemy standing on the footprint blocks it, as Generals'
//! `BuildAssistant::isLocationLegalToBuild` refuses enemy objects. A structure built on another
//! (a derrick on an oil well) needs a free well near the cursor and snaps onto it. The player must
//! afford it. The game data has no build radius or power requirement for placement.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::num::{Angle, Num, Vec2n};
use crate::pose::Pose;

use super::construction::{CELL, WELL_SNAP, footprint_cells, snap_site};
use super::economy::OilWell;
use super::players::Players;
use super::production::{Credits, cost};
use super::props::Prop;
use super::units::{Flying, PlayerId, Structure, Unit};
use super::{GameData, Nav, SimId, SimIds};
use crate::nav::{CellType, MAP_OBSTACLE};

/// Why a structure can't go where it was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlacementError {
    /// No such blueprint.
    Unknown,
    /// A derrick away from any free oil well.
    NoOilWell,
    /// Part of the footprint is off the map.
    OffMap,
    Cliff,
    Water,
    /// Another structure is in the way.
    Structure,
    /// A solid prop of the map is in the way.
    Obstacle,
    /// An enemy unit stands on the footprint.
    EnemyUnit,
    /// The player can't pay for it.
    Unaffordable,
}

impl PlacementError {
    /// What the player is told.
    pub fn message(self) -> &'static str {
        match self {
            PlacementError::Unknown => "Unknown structure",
            PlacementError::NoOilWell => "Must be built on a free oil derrick site",
            PlacementError::OffMap => "Can't build off the map",
            PlacementError::Cliff => "Can't build on cliffs",
            PlacementError::Water => "Can't build on water",
            PlacementError::Structure => "Another structure is in the way",
            PlacementError::Obstacle => "Something is in the way",
            PlacementError::EnemyUnit => "Enemy units are in the way",
            PlacementError::Unaffordable => "Insufficient funds",
        }
    }
}

/// The outcome of checking a placement.
#[derive(Debug, Clone, PartialEq)]
pub struct SiteCheck {
    /// Where the structure's origin goes (snapped to the grid, or onto the well).
    pub at: Vec2n,
    pub quarter_turns: i32,
    /// The oil well it is built on.
    pub well: Option<Entity>,
    /// Centres of the build-grid cells it covers, and whether each is open.
    pub cells: Vec<(Vec2n, bool)>,
    /// The first reason it can't go there, if any.
    pub error: Option<PlacementError>,
}

impl SiteCheck {
    pub fn valid(&self) -> bool {
        self.error.is_none()
    }

    /// The site's yaw about +Y.
    pub fn yaw(&self) -> Angle {
        Angle::wrap(Num::from_int(self.quarter_turns.rem_euclid(4) as i64) * Num::FRAC_PI_2)
    }
}

/// The quarter turns nearest to `yaw` (radians about +Y).
pub fn quarter_turns_of(yaw: Num) -> i32 {
    (yaw / Num::FRAC_PI_2).round_int() as i32
}

/// What a build cell's ground makes of a placement: `None` if a structure may go there.
fn cell_error(nav: &crate::nav::NavGrid, centre: Vec2n, obstacle: impl Fn(u64) -> Option<PlacementError>) -> Option<PlacementError> {
    // The cell's middle and a point in from each corner: the 4 m build grid and the navigation
    // grid's cells don't line up.
    let inset = CELL * Num::HALF - Num::HALF;
    [Vec2n::ZERO, Vec2n::new(inset, inset), Vec2n::new(-inset, inset), Vec2n::new(inset, -inset), Vec2n::new(-inset, -inset)].iter().find_map(|d| {
        let Some((ground, id)) = nav.ground_at(centre + *d) else { return Some(PlacementError::OffMap) };
        match ground {
            CellType::Clear | CellType::Obstacle => {}
            CellType::Water => return Some(PlacementError::Water),
            CellType::Cliff | CellType::Rubble | CellType::BridgeImpassable | CellType::Impassable => return Some(PlacementError::Cliff),
        }
        match id {
            0 => None,
            MAP_OBSTACLE => Some(PlacementError::Obstacle),
            id => obstacle(id),
        }
    })
}

/// Everything the placement rule reads.
#[derive(SystemParam)]
pub struct PlacementRules<'w, 's> {
    data: Res<'w, GameData>,
    nav: Res<'w, Nav>,
    credits: Res<'w, Credits>,
    players: Res<'w, Players>,
    ids: Res<'w, SimIds>,
    wells: Query<'w, 's, (Entity, &'static SimId, &'static Pose, &'static OilWell)>,
    units: Query<'w, 's, (&'static Pose, &'static Unit, &'static PlayerId, Has<Structure>, Has<Flying>, Has<super::air::Jet>), With<SimId>>,
    props: Query<'w, 's, &'static Prop>,
}

impl PlacementRules<'_, '_> {
    /// Whether `player` may place `structure` for the cursor at `cursor` (ground XZ), turned by
    /// `quarter_turns`; `spent` is what the player has already committed this tick, and `taken`
    /// wells already claimed by other placements this tick.
    pub fn check(&self, player: PlayerId, structure: &str, cursor: Vec2n, quarter_turns: i32, spent: i64, taken: &[Entity]) -> SiteCheck {
        let quarter_turns = quarter_turns.rem_euclid(4);
        let mut check = SiteCheck { at: cursor, quarter_turns, well: None, cells: Vec::new(), error: None };
        let Some(def) = self.data.catalog.unit(structure) else {
            check.error = Some(PlacementError::Unknown);
            return check;
        };
        if def.built_on_existing {
            check.well = self.free_well(cursor, taken);
            match check.well.and_then(|w| self.wells.get(w).ok()) {
                Some((.., tf, _)) => check.at = tf.pos.xz(),
                None => {
                    check.at = snap_site(&def.footprint, cursor, quarter_turns);
                    check.error = Some(PlacementError::NoOilWell);
                }
            }
            let open = check.well.is_some();
            check.cells = footprint_cells(&def.footprint, check.at, quarter_turns).into_iter().map(|c| (c, open)).collect();
        } else {
            check.at = snap_site(&def.footprint, cursor, quarter_turns);
            let mut first = None;
            for c in footprint_cells(&def.footprint, check.at, quarter_turns) {
                let error = cell_error(&self.nav.0, c, |id| self.obstacle_error(id)).or_else(|| self.enemy_on(player, c));
                first = first.or(error);
                check.cells.push((c, error.is_none()));
            }
            check.error = first;
        }
        if check.error.is_none() && self.credits.0[player.index()] - spent < cost(&self.data, structure) {
            check.error = Some(PlacementError::Unaffordable);
        }
        check
    }

    /// The free oil well (oil left, no living derrick) nearest to `p` within [`WELL_SNAP`].
    fn free_well(&self, p: Vec2n, taken: &[Entity]) -> Option<Entity> {
        self.wells
            .iter()
            .filter(|(e, _, _, w)| w.oil > 0 && w.derrick.is_none_or(|d| !self.units.contains(d)) && !taken.contains(e))
            .map(|(e, id, tf, _)| (e, id, tf.pos.xz().distance(p)))
            .filter(|(.., d)| *d <= WELL_SNAP)
            .min_by(|a, b| a.2.cmp(&b.2).then(a.1.cmp(b.1)))
            .map(|(e, ..)| e)
    }

    /// A runtime obstacle (a structure or a breakable prop, by `SimId`) in a build cell.
    fn obstacle_error(&self, id: u64) -> Option<PlacementError> {
        let Some(e) = self.ids.entity(SimId(id)) else { return Some(PlacementError::Obstacle) };
        if let Ok(prop) = self.props.get(e) {
            return (!prop.cleared_by_structures()).then_some(PlacementError::Obstacle);
        }
        Some(if self.units.get(e).is_ok_and(|u| u.3) { PlacementError::Structure } else { PlacementError::Obstacle })
    }

    /// An enemy ground unit standing on the build cell centred at `c`.
    fn enemy_on(&self, player: PlayerId, c: Vec2n) -> Option<PlacementError> {
        let half = CELL * Num::HALF;
        self.units
            .iter()
            .filter(|(_, _, owner, structure, flying, jet)| !structure && !flying && !jet && self.players.hostile(player, **owner))
            .any(|(tf, unit, ..)| {
                let d = (tf.pos.xz() - c).abs();
                d.x < half + unit.radius && d.y < half + unit.radius
            })
            .then_some(PlacementError::EnemyUnit)
    }
}

/// A placement the simulation turned down, for the view to tell the player.
#[derive(Message, Clone, Debug, PartialEq)]
pub struct PlacementRejected {
    pub player: PlayerId,
    pub structure: String,
    pub at: Vec2n,
    pub reason: PlacementError,
}
