//! The layered walkability grid: floor samples per column, nodes, and the links between them.

use core::f32::consts::SQRT_2;
use ludion_core::math::{cos, sqrt};

use crate::overlay::{NavOverlay, NodeMark};

/// Marks an absent link in [`NavGrid`]'s link table.
pub const NO_LINK: u32 = u32::MAX;

/// The eight grid neighbours: `((di, dj), step cost in cells)`, cardinals first, in a fixed order so the
/// search and the flow accumulation are order-pinned.
pub const NEIGHBORS: [((i32, i32), f32); 8] = [
    ((1, 0), 1.0),
    ((-1, 0), 1.0),
    ((0, 1), 1.0),
    ((0, -1), 1.0),
    ((1, 1), SQRT_2),
    ((1, -1), SQRT_2),
    ((-1, 1), SQRT_2),
    ((-1, -1), SQRT_2),
];

/// The direction index that undoes each [`NEIGHBORS`] step.
pub(crate) const OPPOSITE: [usize; 8] = [1, 0, 3, 2, 7, 6, 5, 4];

/// An upward-facing surface at a column centre.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloorSample {
    /// Surface height.
    pub y: f32,
    /// Unit surface normal.
    pub normal: [f32; 3],
    /// Free height above the surface (`f32::INFINITY` when open).
    pub headroom: f32,
}

/// Where the floors are. The source reports a floor only where an agent of the intended radius fits;
/// the grid handles height, headroom, step and slope.
pub trait ColumnSource {
    /// Appends the floors of column `(i, j)`, whose centre is `center` (x, z), in any order.
    fn column(&self, i: u32, j: u32, center: [f32; 2], out: &mut Vec<FloorSample>);
}

/// Grid geometry and the agent's movement limits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridParams {
    /// World (x, z) of the minimum corner of cell `(0, 0)`.
    pub origin: [f32; 2],
    /// Cell edge length.
    pub cell_size: f32,
    /// Columns along x.
    pub nx: u32,
    /// Columns along z.
    pub nz: u32,
    /// Minimum headroom for a floor to be walkable.
    pub agent_height: f32,
    /// Largest step up or down on flat ground.
    pub max_step: f32,
    /// Steepest walkable surface, degrees from horizontal.
    pub max_slope_deg: f32,
}

/// A walkable floor in the grid. Ids run row-major by column, then by ascending height.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NodeId(pub u32);

/// The layered walkability grid. Derived state: rebuild it, never serialise it.
#[derive(Clone, Debug)]
pub struct NavGrid {
    params: GridParams,
    col_sample_start: Vec<u32>,
    samples: Vec<FloorSample>,
    col_node_start: Vec<u32>,
    node_y: Vec<f32>,
    node_normal_y: Vec<f32>,
    node_cell: Vec<u32>,
    links: Vec<[u32; 8]>,
    link_cost: Vec<[f32; 8]>,
    base_links: Vec<[u32; 8]>,
    base_cost: Vec<[f32; 8]>,
    overlay: Option<NavOverlay>,
    generation: u64,
    stamp: u64,
    changes: Vec<(u64, u64, GridChange)>,
}

/// Logged changes kept for derived layers; older ones force a full rebuild.
const CHANGE_LOG: usize = 16;

/// One grid change, logged so derived layers can map old node ids without a stored layout.
#[derive(Clone, Debug)]
pub(crate) enum GridChange {
    /// [`NavGrid::rebuild_region`] over the clamped inclusive box; `old_counts` holds each box column's
    /// node count before the rebuild, row-major. Columns outside the box kept their nodes, in order.
    Region {
        min: [u32; 2],
        max: [u32; 2],
        old_counts: Vec<u32>,
    },
    /// Overlay marks changed only on nodes inside the inclusive box; no node was renumbered.
    Overlay { min: [u32; 2], max: [u32; 2] },
}

impl GridChange {
    fn bounds(&self) -> ([u32; 2], [u32; 2]) {
        match self {
            GridChange::Region { min, max, .. } | GridChange::Overlay { min, max } => (*min, *max),
        }
    }
}

fn contains((min, max): ([u32; 2], [u32; 2]), i: u32, j: u32) -> bool {
    i >= min[0] && i <= max[0] && j >= min[1] && j <= max[1]
}

/// The non-empty inclusive `(min, max)` boxes of `changes`, in log order.
pub(crate) fn dirty_boxes(changes: &[&GridChange]) -> Vec<([u32; 2], [u32; 2])> {
    changes
        .iter()
        .map(|c| c.bounds())
        .filter(|(min, max)| min[0] <= max[0] && min[1] <= max[1])
        .collect()
}

/// The node count column `(i, j)` had before `changes` (oldest first), given its current count `now`: the
/// earliest region rebuild covering it recorded it, and an uncovered column never changed.
pub(crate) fn old_count(changes: &[&GridChange], i: u32, j: u32, now: u32) -> u32 {
    for c in changes {
        if let GridChange::Region {
            min,
            max,
            old_counts,
        } = c
            && contains((*min, *max), i, j)
        {
            let w = max[0] - min[0] + 1;
            return old_counts[((j - min[1]) * w + (i - min[0])) as usize];
        }
    }
    now
}

/// Folds `v` into the running stamp `h`.
fn mix(h: u64, v: u64) -> u64 {
    (h.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95)
}

fn mix_sample(h: u64, f: &FloorSample) -> u64 {
    let h = mix(
        h,
        u64::from(f.y.to_bits()) << 32 | u64::from(f.headroom.to_bits()),
    );
    let h = mix(
        h,
        u64::from(f.normal[0].to_bits()) << 32 | u64::from(f.normal[1].to_bits()),
    );
    mix(h, u64::from(f.normal[2].to_bits()))
}

fn mark_bits(m: NodeMark) -> u64 {
    match m {
        NodeMark::None => 0,
        NodeMark::Cost(c) => 1 << 32 | u64::from(c.to_bits()),
        NodeMark::Stop(t) => 2 << 32 | u64::from(t),
        NodeMark::Block => 3 << 32,
    }
}

fn tan_of(normal_y: f32) -> f32 {
    let ny = normal_y.clamp(1e-6, 1.0);
    sqrt((1.0 - ny * ny).max(0.0)) / ny
}

impl NavGrid {
    /// Samples every column of `src` and derives nodes and links.
    pub fn build(params: GridParams, src: &impl ColumnSource) -> NavGrid {
        let mut grid = NavGrid {
            params,
            col_sample_start: Vec::new(),
            samples: Vec::new(),
            col_node_start: Vec::new(),
            node_y: Vec::new(),
            node_normal_y: Vec::new(),
            node_cell: Vec::new(),
            links: Vec::new(),
            link_cost: Vec::new(),
            base_links: Vec::new(),
            base_cost: Vec::new(),
            overlay: None,
            generation: 0,
            stamp: 0,
            changes: Vec::new(),
        };
        let ncol = grid.column_count();
        grid.col_sample_start.reserve(ncol + 1);
        grid.col_sample_start.push(0);
        for c in 0..ncol {
            grid.sample_column(src, c);
            grid.col_sample_start.push(grid.samples.len() as u32);
        }
        grid.derive();
        grid.generation = 1;
        let p = &grid.params;
        let mut h = 0x4c55_4449_4f4e_6e76;
        for v in [
            p.origin[0].to_bits(),
            p.origin[1].to_bits(),
            p.cell_size.to_bits(),
            p.nx,
            p.nz,
            p.agent_height.to_bits(),
            p.max_step.to_bits(),
            p.max_slope_deg.to_bits(),
        ] {
            h = mix(h, u64::from(v));
        }
        for &start in &grid.col_sample_start {
            h = mix(h, u64::from(start));
        }
        for f in &grid.samples {
            h = mix_sample(h, f);
        }
        grid.stamp = h;
        grid
    }

    /// Re-samples the columns in the inclusive cell box `min..=max` (clamped to the grid), then
    /// re-derives. Sampling is the expensive part; deriving is cheap and keeps one code path. The
    /// overlay is dropped when any box column's node count changed, since that renumbers nodes.
    pub fn rebuild_region(&mut self, src: &impl ColumnSource, min: [u32; 2], max: [u32; 2]) {
        let (nx, nz) = (self.params.nx, self.params.nz);
        let before = self.stamp;
        self.stamp = mix(
            mix(self.stamp, 1),
            u64::from(min[0]) << 32 | u64::from(min[1]),
        );
        let mut region = GridChange::Region {
            min,
            max,
            old_counts: Vec::new(),
        };
        if nx > 0 && nz > 0 {
            let max = [max[0].min(nx - 1), max[1].min(nz - 1)];
            let mut old_counts = Vec::new();
            for j in min[1]..=max[1] {
                for i in min[0]..=max[0] {
                    old_counts.push(self.column_nodes(i, j).len() as u32);
                }
            }
            self.stamp = mix(self.stamp, u64::from(max[0]) << 32 | u64::from(max[1]));
            region = GridChange::Region {
                min,
                max,
                old_counts,
            };
            let old_start = std::mem::take(&mut self.col_sample_start);
            let old_samples = std::mem::take(&mut self.samples);
            let ncol = self.column_count();
            self.col_sample_start.reserve(ncol + 1);
            self.col_sample_start.push(0);
            for c in 0..ncol {
                let (i, j) = (c as u32 % nx, c as u32 / nx);
                if i >= min[0] && i <= max[0] && j >= min[1] && j <= max[1] {
                    let from = self.samples.len();
                    self.sample_column(src, c);
                    self.stamp = mix(self.stamp, (self.samples.len() - from) as u64);
                    for f in &self.samples[from..] {
                        self.stamp = mix_sample(self.stamp, f);
                    }
                } else {
                    let run = old_start[c] as usize..old_start[c + 1] as usize;
                    self.samples.extend_from_slice(&old_samples[run]);
                }
                self.col_sample_start.push(self.samples.len() as u32);
            }
        }
        let marked = self
            .overlay
            .as_ref()
            .map(|o| self.marks_box(|n| o.mark(n) != NodeMark::None));
        self.derive();
        if let GridChange::Region {
            min,
            max,
            old_counts,
        } = &region
            && self.overlay.is_some()
        {
            let w = max[0] - min[0] + 1;
            let moved = (min[1]..=max[1]).any(|j| {
                (min[0]..=max[0]).any(|i| {
                    let k = ((j - min[1]) * w + (i - min[0])) as usize;
                    self.column_nodes(i, j).len() as u32 != old_counts[k]
                })
            });
            if moved {
                self.overlay = None;
                self.apply_overlay();
            }
        }
        self.generation += 1;
        self.log(before, region);
        if let Some((min, max)) = marked.filter(|_| self.overlay.is_none()) {
            self.log(before, GridChange::Overlay { min, max });
        }
    }

    /// Appends a change at the current generation, with the stamp the grid had before it, dropping whole
    /// old generations past the cap.
    fn log(&mut self, before: u64, change: GridChange) {
        self.changes.push((self.generation, before, change));
        while self.changes.len() > CHANGE_LOG {
            let oldest = self.changes[0].0;
            self.changes.retain(|(g, _, _)| *g != oldest);
        }
    }

    /// The inclusive cell box of the nodes for which `pick` holds; the whole grid when none does.
    fn marks_box(&self, pick: impl Fn(u32) -> bool) -> ([u32; 2], [u32; 2]) {
        let mut b: Option<([u32; 2], [u32; 2])> = None;
        for n in 0..self.node_count() as u32 {
            if pick(n) {
                let (i, j) = self.node_column(n);
                b = Some(match b {
                    None => ([i, j], [i, j]),
                    Some((lo, hi)) => ([lo[0].min(i), lo[1].min(j)], [hi[0].max(i), hi[1].max(j)]),
                });
            }
        }
        let (nx, nz) = (self.params.nx, self.params.nz);
        b.unwrap_or(([0, 0], [nx.saturating_sub(1), nz.saturating_sub(1)]))
    }

    /// The changes after `(generation, stamp)`, oldest first, or `None` when this grid never stood at that
    /// pair (another build, or other edits since a common build) or the log no longer holds them all.
    pub(crate) fn changes_since(
        &self,
        generation: u64,
        stamp: u64,
    ) -> Option<impl Iterator<Item = &GridChange>> {
        let complete = if generation == self.generation {
            stamp == self.stamp
        } else {
            generation < self.generation
                && self
                    .changes
                    .iter()
                    .find(|(g, _, _)| *g == generation + 1)
                    .is_some_and(|(_, before, _)| *before == stamp)
        };
        complete.then(|| {
            self.changes
                .iter()
                .filter(move |(g, _, _)| *g > generation)
                .map(|(_, _, c)| c)
        })
    }

    fn column_count(&self) -> usize {
        self.params.nx as usize * self.params.nz as usize
    }

    fn center(&self, i: u32, j: u32) -> [f32; 2] {
        let p = &self.params;
        [
            p.origin[0] + (i as f32 + 0.5) * p.cell_size,
            p.origin[1] + (j as f32 + 0.5) * p.cell_size,
        ]
    }

    fn sample_column(&mut self, src: &impl ColumnSource, c: usize) {
        let nx = self.params.nx;
        let (i, j) = (c as u32 % nx, c as u32 / nx);
        let center = self.center(i, j);
        src.column(i, j, center, &mut self.samples);
    }

    fn derive(&mut self) {
        let p = self.params;
        let cos_max = cos(p.max_slope_deg.to_radians());
        let ncol = self.column_count();
        self.col_node_start.clear();
        self.col_node_start.push(0);
        self.node_y.clear();
        self.node_normal_y.clear();
        self.node_cell.clear();
        let mut order: Vec<u32> = Vec::new();
        for c in 0..ncol {
            let run = self.col_sample_start[c] as usize..self.col_sample_start[c + 1] as usize;
            let s = &self.samples[run];
            order.clear();
            order.extend(0..s.len() as u32);
            order.sort_by(|&a, &b| {
                let (a, b) = (&s[a as usize], &s[b as usize]);
                a.y.total_cmp(&b.y)
                    .then(a.normal[1].total_cmp(&b.normal[1]))
                    .then(a.headroom.total_cmp(&b.headroom))
            });
            for &k in &order {
                let f = s[k as usize];
                if f.normal[1] >= cos_max && f.headroom >= p.agent_height {
                    self.node_y.push(f.y);
                    self.node_normal_y.push(f.normal[1]);
                    self.node_cell.push(c as u32);
                }
            }
            self.col_node_start.push(self.node_y.len() as u32);
        }

        let n = self.node_y.len();
        let mut links = vec![[NO_LINK; 8]; n];
        let mut link_cost = vec![[0.0f32; 8]; n];
        for a in 0..n {
            let c = self.node_cell[a] as usize;
            let (ci, cj) = ((c as u32 % p.nx) as i32, (c as u32 / p.nx) as i32);
            for (dir, ((di, dj), cost)) in NEIGHBORS.into_iter().enumerate() {
                let (ni, nj) = (ci + di, cj + dj);
                if ni < 0 || nj < 0 || ni >= p.nx as i32 || nj >= p.nz as i32 {
                    continue;
                }
                if di != 0 && dj != 0 {
                    let card = |d: (i32, i32)| NEIGHBORS.iter().position(|(o, _)| *o == d);
                    let (Some(h), Some(v)) = (card((di, 0)), card((0, dj))) else {
                        continue;
                    };
                    if links[a][h] == NO_LINK || links[a][v] == NO_LINK {
                        continue;
                    }
                }
                let h = p.cell_size * cost;
                let (a_y, a_tan) = (self.node_y[a], tan_of(self.node_normal_y[a]));
                let col = nj as usize * p.nx as usize + ni as usize;
                let mut best: Option<(f32, u32)> = None;
                for b in self.col_node_start[col]..self.col_node_start[col + 1] {
                    let b_i = b as usize;
                    let dy = (self.node_y[b_i] - a_y).abs();
                    let b_tan = tan_of(self.node_normal_y[b_i]);
                    let allowed = p.max_step + h * a_tan.max(b_tan);
                    if dy <= allowed && best.is_none_or(|(d, _)| dy < d) {
                        best = Some((dy, b));
                    }
                }
                if let Some((dy, b)) = best {
                    links[a][dir] = b;
                    link_cost[a][dir] = if self.node_y[b as usize] == a_y {
                        h
                    } else {
                        sqrt(h * h + dy * dy)
                    };
                }
            }
        }
        self.links = links.clone();
        self.link_cost = link_cost.clone();
        self.base_links = links;
        self.base_cost = link_cost;
        if self.overlay.as_ref().is_some_and(|o| o.node_count() != n) {
            self.overlay = None;
        }
        self.apply_overlay();
    }

    /// Rewrites `links` and `link_cost` from the pristine base under the current overlay.
    fn apply_overlay(&mut self) {
        self.links.clone_from(&self.base_links);
        self.link_cost.clone_from(&self.base_cost);
        let Some(overlay) = &self.overlay else {
            return;
        };
        for a in 0..self.links.len() {
            let from_cost = matches!(overlay.mark(a as u32), NodeMark::Cost(_));
            for (dir, (offset, _)) in NEIGHBORS.into_iter().enumerate() {
                let b = self.base_links[a][dir];
                if b == NO_LINK {
                    continue;
                }
                // A diagonal keeps the corner-cut rule of `derive` against the overlaid cardinals.
                let corner_cut = offset.0 != 0 && offset.1 != 0 && {
                    let card = |d: (i32, i32)| NEIGHBORS.iter().position(|(o, _)| *o == d);
                    match (card((offset.0, 0)), card((0, offset.1))) {
                        (Some(h), Some(v)) => {
                            self.links[a][h] == NO_LINK || self.links[a][v] == NO_LINK
                        }
                        _ => true,
                    }
                };
                match overlay.mark(b) {
                    _ if corner_cut => self.links[a][dir] = NO_LINK,
                    NodeMark::Block => self.links[a][dir] = NO_LINK,
                    NodeMark::Cost(c) if !from_cost => self.link_cost[a][dir] += c,
                    _ => {}
                }
            }
        }
    }

    /// Installs `overlay` over the base links and bumps [`generation`](NavGrid::generation) when it differs
    /// from the current one; returns whether it did. An empty overlay is stored as `None`, so clearing an
    /// already clear grid is a no-op. An overlay built for another node count is dropped.
    pub fn set_overlay(&mut self, overlay: Option<NavOverlay>) -> bool {
        let overlay = overlay.filter(|o| !o.is_empty() && o.node_count() == self.node_count());
        if overlay == self.overlay {
            return false;
        }
        let changed = {
            let (old, new) = (&self.overlay, &overlay);
            let mark = |o: &Option<NavOverlay>, n| o.as_ref().map_or(NodeMark::None, |o| o.mark(n));
            self.marks_box(|n| mark(old, n) != mark(new, n))
        };
        let before = self.stamp;
        self.stamp = mix(
            mix(
                mix(self.stamp, 2),
                u64::from(changed.0[0]) << 32 | u64::from(changed.0[1]),
            ),
            u64::from(changed.1[0]) << 32 | u64::from(changed.1[1]),
        );
        for j in changed.0[1]..=changed.1[1] {
            for i in changed.0[0]..=changed.1[0] {
                for n in self.column_nodes(i, j) {
                    let m = overlay.as_ref().map_or(NodeMark::None, |o| o.mark(n));
                    self.stamp = mix(self.stamp, mark_bits(m));
                }
            }
        }
        self.overlay = overlay;
        self.apply_overlay();
        self.generation += 1;
        self.log(
            before,
            GridChange::Overlay {
                min: changed.0,
                max: changed.1,
            },
        );
        true
    }

    /// Whether both grids hold the same content bit for bit: parameters, samples, nodes, links and
    /// overlay, with every `f32` compared by its bits (so `-0.0` differs from `0.0`). History —
    /// [`generation`](NavGrid::generation), [`stamp`](NavGrid::stamp) and the change log — is ignored.
    pub fn same_content(&self, other: &NavGrid) -> bool {
        fn bits(a: &[f32], b: &[f32]) -> bool {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
        }
        fn bits8(a: &[[f32; 8]], b: &[[f32; 8]]) -> bool {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| bits(x, y))
        }
        let (p, q) = (&self.params, &other.params);
        let params = bits(
            &[
                p.origin[0],
                p.origin[1],
                p.cell_size,
                p.agent_height,
                p.max_step,
                p.max_slope_deg,
            ],
            &[
                q.origin[0],
                q.origin[1],
                q.cell_size,
                q.agent_height,
                q.max_step,
                q.max_slope_deg,
            ],
        ) && (p.nx, p.nz) == (q.nx, q.nz);
        let samples = self.samples.len() == other.samples.len()
            && self.samples.iter().zip(&other.samples).all(|(a, b)| {
                bits(
                    &[a.y, a.normal[0], a.normal[1], a.normal[2], a.headroom],
                    &[b.y, b.normal[0], b.normal[1], b.normal[2], b.headroom],
                )
            });
        let overlay = match (&self.overlay, &other.overlay) {
            (None, None) => true,
            (Some(a), Some(b)) => a.same_bits(b),
            _ => false,
        };
        params
            && samples
            && overlay
            && self.col_sample_start == other.col_sample_start
            && self.col_node_start == other.col_node_start
            && self.node_cell == other.node_cell
            && self.links == other.links
            && self.base_links == other.base_links
            && bits(&self.node_y, &other.node_y)
            && bits(&self.node_normal_y, &other.node_normal_y)
            && bits8(&self.link_cost, &other.link_cost)
            && bits8(&self.base_cost, &other.base_cost)
    }

    /// Whether an overlay is installed.
    pub fn has_overlay(&self) -> bool {
        self.overlay.is_some()
    }

    /// The overlay mark on `n` ([`NodeMark::None`] with no overlay).
    pub fn mark(&self, n: NodeId) -> NodeMark {
        self.overlay
            .as_ref()
            .map_or(NodeMark::None, |o| o.mark(n.0))
    }

    /// Metres the overlay adds to a step from `from` into `to`: the entered node's cost, once per
    /// crossing (nothing when `from` already carries a cost).
    pub(crate) fn entry_cost(&self, from: u32, to: u32) -> f32 {
        match (self.mark(NodeId(from)), self.mark(NodeId(to))) {
            (NodeMark::Cost(_), _) => 0.0,
            (_, NodeMark::Cost(c)) => c,
            _ => 0.0,
        }
    }

    /// Whether `n` is marked [`NodeMark::Block`].
    pub fn is_blocked(&self, n: NodeId) -> bool {
        self.mark(n) == NodeMark::Block
    }

    /// The tag of the stop on `n`, if it is marked [`NodeMark::Stop`].
    pub fn stop_tag(&self, n: NodeId) -> Option<u32> {
        match self.mark(n) {
            NodeMark::Stop(tag) => Some(tag),
            _ => None,
        }
    }

    /// Bumps on every rebuild and overlay change, and restarts at 1 on [`build`](NavGrid::build), so two
    /// grids can share a generation: a derived layer matches a grid only when both its generation and
    /// its [`stamp`](NavGrid::stamp) agree.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// A deterministic fingerprint of the grid's history: the built samples and parameters, then each
    /// rebuilt box's samples and each overlay change's marks. Equal stamps mean the same history. Derived
    /// state, never hashed into the world.
    pub fn stamp(&self) -> u64 {
        self.stamp
    }

    /// The grid parameters.
    pub fn params(&self) -> &GridParams {
        &self.params
    }

    /// Number of walkable nodes.
    pub fn node_count(&self) -> usize {
        self.node_y.len()
    }

    /// The column `(i, j)` containing the (x, y, z) point's x and z, or `None` off the grid.
    pub fn cell_of(&self, p: [f32; 3]) -> Option<(u32, u32)> {
        let g = &self.params;
        let i = ((p[0] - g.origin[0]) / g.cell_size).floor();
        let j = ((p[2] - g.origin[1]) / g.cell_size).floor();
        (i >= 0.0 && j >= 0.0 && i < g.nx as f32 && j < g.nz as f32).then_some((i as u32, j as u32))
    }

    /// The nodes of column `(i, j)` as an id range, ascending in height.
    pub fn column_nodes(&self, i: u32, j: u32) -> core::ops::Range<u32> {
        let c = j as usize * self.params.nx as usize + i as usize;
        self.col_node_start[c]..self.col_node_start[c + 1]
    }

    pub(crate) fn node_y(&self, n: u32) -> f32 {
        self.node_y[n as usize]
    }

    /// The node under `p`: in its column, the highest one at most `max_step` above `p.y`.
    pub fn node_at(&self, p: [f32; 3]) -> Option<NodeId> {
        let (i, j) = self.cell_of(p)?;
        let limit = p[1] + self.params.max_step;
        self.column_nodes(i, j)
            .rev()
            .find(|&n| self.node_y[n as usize] <= limit)
            .map(NodeId)
    }

    /// World position of a node: its cell centre and floor height.
    pub fn node_pos(&self, n: NodeId) -> [f32; 3] {
        let c = self.node_cell[n.0 as usize];
        let c = self.center(c % self.params.nx, c / self.params.nx);
        [c[0], self.node_y[n.0 as usize], c[1]]
    }

    /// The node `n` links to in direction `dir` (an index into [`NEIGHBORS`]).
    pub fn link(&self, n: NodeId, dir: usize) -> Option<NodeId> {
        let l = self.links[n.0 as usize][dir];
        (l != NO_LINK).then_some(NodeId(l))
    }

    /// The traversal cost of the link `n` → `dir`, or `None` when unlinked.
    pub fn link_cost(&self, n: NodeId, dir: usize) -> Option<f32> {
        self.link(n, dir).map(|_| self.link_cost[n.0 as usize][dir])
    }

    /// The `(i, j)` column of node `n`.
    pub(crate) fn node_column(&self, n: u32) -> (u32, u32) {
        let c = self.node_cell[n as usize];
        (c % self.params.nx, c / self.params.nx)
    }

    pub(crate) fn raw_links(&self, n: u32) -> &[u32; 8] {
        &self.links[n as usize]
    }

    pub(crate) fn raw_costs(&self, n: u32) -> &[f32; 8] {
        &self.link_cost[n as usize]
    }
}
