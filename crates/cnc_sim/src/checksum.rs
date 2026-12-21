//! A hash of the simulation's state, to tell whether two runs (or two machines) are in step:
//! every simulated entity by [`SimId`], its pose, its health, orders, attack target, economy,
//! production and construction, what resource nodes have left, and every side's credits. Numbers go in by their bits, so two states hash alike
//! only if they are identical.
//!
//! The hash is FNV-1a over a fixed byte encoding (integers little-endian, `usize` as 64 bits), so
//! it is the same on every platform and Rust release, unlike `DefaultHasher`, whose algorithm may
//! change between releases.

use std::hash::{Hash, Hasher};

use bevy::prelude::*;

use crate::pose::Pose;

use super::SimTick;
use super::command::SimId;
use super::construction::UnderConstruction;
use super::economy::{Harvester, ResourceNode};
use super::production::{Credits, Producer};
use super::units::{AttackTarget, Health, MoveTarget, PlayerId, Unit};

/// FNV-1a, 64 bits, with platform-independent widths.
pub struct StableHasher(u64);

impl Default for StableHasher {
    fn default() -> Self {
        StableHasher(0xcbf2_9ce4_8422_2325)
    }
}

impl Hasher for StableHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = (self.0 ^ *b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn write_usize(&mut self, n: usize) {
        self.write(&(n as u64).to_le_bytes());
    }

    fn write_isize(&mut self, n: isize) {
        self.write(&(n as i64).to_le_bytes());
    }

    fn write_u16(&mut self, n: u16) {
        self.write(&n.to_le_bytes());
    }

    fn write_u32(&mut self, n: u32) {
        self.write(&n.to_le_bytes());
    }

    fn write_u64(&mut self, n: u64) {
        self.write(&n.to_le_bytes());
    }

    fn write_i32(&mut self, n: i32) {
        self.write(&n.to_le_bytes());
    }

    fn write_i64(&mut self, n: i64) {
        self.write(&n.to_le_bytes());
    }
}

/// The state's hash: the same state hashes the same on every platform.
pub fn state_hash(world: &mut World) -> u64 {
    let mut h = StableHasher::default();
    world.resource::<SimTick>().0.hash(&mut h);
    world.resource::<Credits>().0.hash(&mut h);
    let mut q = world.query::<(
        &SimId,
        &Pose,
        Option<&PlayerId>,
        Option<&Unit>,
        Option<&Health>,
        Option<&MoveTarget>,
        Option<&AttackTarget>,
        Option<&Harvester>,
        Option<&Producer>,
        Option<&UnderConstruction>,
        Option<&ResourceNode>,
    )>();
    let mut ids = world.query::<&SimId>();
    let ids = ids.query(world);
    let id_of = |e: Entity| ids.get(e).map_or(0, |id| id.0);
    let mut rows: Vec<_> = q.iter(world).collect();
    rows.sort_by_key(|row| *row.0);
    for (id, tf, team, unit, health, mv, atk, harvester, producer, site, node) in rows {
        id.0.hash(&mut h);
        tf.hash(&mut h);
        team.hash(&mut h);
        unit.map(|u| (&u.def, u.speed)).hash(&mut h);
        health.map(|health| (health.hp, health.max)).hash(&mut h);
        mv.and_then(|m| m.0).hash(&mut h);
        atk.and_then(|a| a.0).map(id_of).hash(&mut h);
        if let Some(harvester) = harvester {
            use super::economy::HarvestState::*;
            harvester.load.hash(&mut h);
            match &harvester.state {
                Idle => 0.hash(&mut h),
                Stopped => 1.hash(&mut h),
                ToNode(node) => (2, id_of(*node)).hash(&mut h),
                Gathering { node, transfer } => (3, id_of(*node), transfer).hash(&mut h),
                ToDepot(depot) => (4, id_of(*depot)).hash(&mut h),
                Unloading { depot, transfer, credited } => (5, id_of(*depot), transfer, credited).hash(&mut h),
            }
        }
        if let Some(producer) = producer {
            (&producer.queue, producer.work, producer.rally).hash(&mut h);
        }
        site.map(|s| s.progress).hash(&mut h);
        node.map(|n| n.remaining).hash(&mut h);
    }
    h.finish()
}
