//! A planned path (`Path`, `PathNode`): the cells the search went through, and the optimised
//! chain of nodes a unit actually steers along.

use crate::num::{Num, Vec2n};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathNode {
    pub pos: Vec2n,
    /// False where the path enters or leaves a cliff, so optimisation keeps the corner.
    pub can_optimize: bool,
    /// Index of the next node on the optimised path.
    pub(crate) next_optimized: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Path {
    pub nodes: Vec<PathNode>,
    /// The path squeezes past a friendly unit standing in the way (`getBlockedByAlly`).
    pub blocked_by_ally: bool,
}

impl Path {
    /// A straight run from `from` to `to` (`computeQuickPath`).
    pub fn straight(from: Vec2n, to: Vec2n) -> Path {
        let mut path = Path::default();
        path.nodes.push(PathNode { pos: from, can_optimize: true, next_optimized: Some(1) });
        path.nodes.push(PathNode { pos: to, can_optimize: true, next_optimized: None });
        path
    }

    /// Path through the given points in order, each straight to the next.
    pub fn through(points: &[Vec2n]) -> Path {
        let n = points.len();
        Path {
            nodes: points
                .iter()
                .enumerate()
                .map(|(i, &pos)| PathNode { pos, can_optimize: true, next_optimized: (i + 1 < n).then_some(i as u32 + 1) })
                .collect(),
            blocked_by_ally: false,
        }
    }

    pub(crate) fn prepend(&mut self, pos: Vec2n, can_optimize: bool) {
        self.nodes.insert(0, PathNode { pos, can_optimize, next_optimized: None });
        for n in &mut self.nodes {
            n.next_optimized = n.next_optimized.map(|i| i + 1);
        }
    }

    pub fn first(&self) -> Option<Vec2n> {
        self.nodes.first().map(|n| n.pos)
    }

    pub fn last(&self) -> Option<Vec2n> {
        self.nodes.last().map(|n| n.pos)
    }

    /// `Path::updateLastNode`.
    pub fn set_last(&mut self, pos: Vec2n) {
        if let Some(n) = self.nodes.last_mut() {
            n.pos = pos;
        }
    }

    /// Indices of the optimised path's nodes, in order.
    pub fn optimized(&self) -> impl Iterator<Item = usize> + '_ {
        let mut at = (!self.nodes.is_empty()).then_some(0);
        std::iter::from_fn(move || {
            let i = at?;
            at = self.nodes[i].next_optimized.map(|n| n as usize);
            Some(i)
        })
    }

    /// The optimised path's points.
    pub fn points(&self) -> Vec<Vec2n> {
        self.optimized().map(|i| self.nodes[i].pos).collect()
    }

    /// Length of the optimised path.
    pub fn length(&self) -> Num {
        self.points().windows(2).map(|w| w[0].distance(w[1])).sum()
    }
}
