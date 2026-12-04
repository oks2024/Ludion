//! The sector graph: the grid cut into square sectors, each split into regions joined by portals.

use core::cmp::Reverse;
use std::collections::BinaryHeap;

use ludion_core::par;

use crate::clearance::{Box2, Entry, in_box};
use crate::grid::{
    GridChange, NEIGHBORS, NO_LINK, NavGrid, NodeId, OPPOSITE, dirty_boxes, old_count,
};

/// A node named so that it survives renumbering: its column `cell = j * nx + i` and its `rank` within the
/// column (0 is the lowest floor). Ascending keys follow ascending [`NodeId`]s.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NodeKey {
    /// Column index, `j * nx + i`.
    pub cell: u32,
    /// Position in the column, ascending in height.
    pub rank: u32,
}

/// A maximal run of links crossing from one sector region into a region of an adjacent sector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Portal {
    /// The sector the links leave.
    pub from_sector: u32,
    /// The sector the links enter.
    pub to_sector: u32,
    /// The region the links leave, local to `from_sector`.
    pub from_region: u32,
    /// The region the links enter, local to `to_sector`.
    pub to_region: u32,
    /// The representative link's start node (the run's middle entry).
    pub source: NodeKey,
    /// The representative link's end node.
    pub target: NodeKey,
    /// The representative link's cost, overlay cost included.
    pub link_cost: f32,
    /// Links in the run.
    pub links: u32,
}

/// A one-way link between two regions of one sector; the lowest `(source, target)` of its region pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RegionEdge {
    /// The region the link leaves.
    pub from_region: u32,
    /// The region the link enters.
    pub to_region: u32,
    /// The link's start node.
    pub source: NodeKey,
    /// The link's end node.
    pub target: NodeKey,
}

/// One sector: its regions (connected components over two-way links inside it), the portals leaving and
/// entering it, its one-way region edges, and the in-portal to out-portal costs inside it.
#[derive(Clone, Debug, PartialEq)]
pub struct Sector {
    regions: Vec<NodeKey>,
    out_portals: Vec<Portal>,
    in_portals: Vec<Portal>,
    region_edges: Vec<RegionEdge>,
    intra: Vec<f32>,
}

impl Sector {
    /// Each region's first node, indexed by region.
    pub fn regions(&self) -> &[NodeKey] {
        &self.regions
    }

    /// Portals leaving the sector, sorted by `(to_sector, from_region, to_region, source)`.
    pub fn out_portals(&self) -> &[Portal] {
        &self.out_portals
    }

    /// Portals entering the sector, sorted by `(from_sector, from_region, to_region, source)`; each equals
    /// the matching entry of its source sector's [`out_portals`](Sector::out_portals).
    pub fn in_portals(&self) -> &[Portal] {
        &self.in_portals
    }

    /// One-way links between regions of this sector, one per region pair, sorted by the pair.
    pub fn region_edges(&self) -> &[RegionEdge] {
        &self.region_edges
    }

    /// The cheapest walk inside the sector from in-portal `in_index`'s target to out-portal `out_index`'s
    /// source, `f32::INFINITY` when there is none.
    pub fn intra_cost(&self, in_index: usize, out_index: usize) -> f32 {
        self.intra[in_index * self.out_portals.len() + out_index]
    }
}

/// The grid cut into `sector_cells`² sectors (edge sectors are short), each holding its regions, portals,
/// region edges and intra-sector costs. Derived state, like the [`NavGrid`] it was built from; built per
/// sector over `ludion_core::par`, so the result never depends on the thread count.
///
/// ```
/// use ludion_nav::{ColumnSource, FloorSample, GridParams, NavGrid, SectorGraph};
///
/// struct Flat;
/// impl ColumnSource for Flat {
///     fn column(&self, _i: u32, _j: u32, _c: [f32; 2], out: &mut Vec<FloorSample>) {
///         out.push(FloorSample { y: 0.0, normal: [0.0, 1.0, 0.0], headroom: f32::INFINITY });
///     }
/// }
/// let params = GridParams {
///     origin: [0.0, 0.0],
///     cell_size: 1.0,
///     nx: 32,
///     nz: 32,
///     agent_height: 1.8,
///     max_step: 0.3,
///     max_slope_deg: 45.0,
/// };
/// let grid = NavGrid::build(params, &Flat);
/// let graph = SectorGraph::build(&grid, 16);
/// assert_eq!(graph.sector_count(), 4);
/// assert!((0..4).all(|s| graph.sector(s).regions().len() == 1));
/// let mut to: Vec<u32> = graph.sector(0).out_portals().iter().map(|p| p.to_sector).collect();
/// to.dedup();
/// assert_eq!(to, [1, 2, 3]);
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct SectorGraph {
    sector_cells: u32,
    nx: u32,
    nz: u32,
    cell_size: f32,
    sx: u32,
    sz: u32,
    node_region: Vec<u32>,
    sectors: Vec<Sector>,
    out_base: Vec<u32>,
    generation: u64,
    stamp: u64,
}

const UNSET: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Geom {
    cells: u32,
    nx: u32,
    nz: u32,
    sx: u32,
    sz: u32,
}

impl Geom {
    fn new(grid: &NavGrid, cells: u32) -> Geom {
        let p = grid.params();
        Geom {
            cells,
            nx: p.nx,
            nz: p.nz,
            sx: p.nx.div_ceil(cells),
            sz: p.nz.div_ceil(cells),
        }
    }

    fn count(&self) -> u32 {
        self.sx * self.sz
    }

    /// The sector's inclusive cell box.
    fn rect(&self, s: u32) -> Box2 {
        let (si, sj) = (s % self.sx, s / self.sx);
        let c = self.cells;
        (
            [si * c, ((si + 1) * c).min(self.nx) - 1],
            [sj * c, ((sj + 1) * c).min(self.nz) - 1],
        )
    }

    fn sector_of(&self, (i, j): (u32, u32)) -> u32 {
        (j / self.cells) * self.sx + i / self.cells
    }

    /// The existing neighbour sectors in [`NEIGHBORS`] order.
    fn neighbours(&self, s: u32) -> impl Iterator<Item = u32> + '_ {
        let (si, sj) = ((s % self.sx) as i32, (s / self.sx) as i32);
        NEIGHBORS.iter().filter_map(move |((di, dj), _)| {
            let (ni, nj) = (si + di, sj + dj);
            (ni >= 0 && nj >= 0 && ni < self.sx as i32 && nj < self.sz as i32)
                .then(|| nj as u32 * self.sx + ni as u32)
        })
    }
}

/// Sector-local node indices: rows ascending, each row the contiguous id run of the sector's columns.
#[derive(Debug, Default)]
pub(crate) struct Local {
    j0: u32,
    row_first: Vec<u32>,
    row_base: Vec<u32>,
}

impl Local {
    fn new(grid: &NavGrid, rect: Box2) -> Local {
        let mut local = Local::default();
        local.reset(grid, rect);
        local
    }

    /// Re-targets the indices at `rect`, reusing the arrays.
    pub(crate) fn reset(&mut self, grid: &NavGrid, rect: Box2) {
        self.j0 = rect.1[0];
        self.row_first.clear();
        self.row_base.clear();
        self.row_base.push(0);
        for j in rect.1[0]..=rect.1[1] {
            let first = grid.column_nodes(rect.0[0], j).start;
            let end = grid.column_nodes(rect.0[1], j).end;
            self.row_first.push(first);
            self.row_base
                .push(self.row_base.last().unwrap() + (end - first));
        }
    }

    pub(crate) fn len(&self) -> usize {
        *self.row_base.last().unwrap() as usize
    }

    pub(crate) fn index(&self, grid: &NavGrid, n: u32) -> usize {
        let r = (grid.node_column(n).1 - self.j0) as usize;
        (self.row_base[r] + (n - self.row_first[r])) as usize
    }

    /// The sector's node ids, ascending.
    fn nodes(&self) -> impl Iterator<Item = u32> + '_ {
        self.row_first
            .iter()
            .zip(self.row_base.windows(2))
            .flat_map(|(&first, b)| first..first + (b[1] - b[0]))
    }
}

pub(crate) fn key_of(grid: &NavGrid, n: u32) -> NodeKey {
    let (i, j) = grid.node_column(n);
    NodeKey {
        cell: j * grid.params().nx + i,
        rank: n - grid.column_nodes(i, j).start,
    }
}

/// The node of a key known to be valid in `grid`.
pub(crate) fn id_of(grid: &NavGrid, key: NodeKey) -> u32 {
    let nx = grid.params().nx;
    grid.column_nodes(key.cell % nx, key.cell / nx).start + key.rank
}

struct Labels {
    /// Local region per sector node, in ascending node id.
    labels: Vec<u32>,
    /// Each region's first node.
    regions: Vec<NodeKey>,
}

/// Floods the sector's regions over two-way links inside it, seeded in ascending node id.
fn label_sector(grid: &NavGrid, geom: Geom, s: u32) -> Labels {
    let rect = geom.rect(s);
    let local = Local::new(grid, rect);
    let mut labels = vec![UNSET; local.len()];
    let mut regions = Vec::new();
    let mut stack = Vec::new();
    for seed in local.nodes() {
        let k = local.index(grid, seed);
        if labels[k] != UNSET {
            continue;
        }
        let region = regions.len() as u32;
        regions.push(key_of(grid, seed));
        labels[k] = region;
        stack.push(seed);
        while let Some(a) = stack.pop() {
            for (dir, &b) in grid.raw_links(a).iter().enumerate() {
                if b == NO_LINK
                    || !in_box(rect, grid.node_column(b))
                    || grid.raw_links(b)[OPPOSITE[dir]] != a
                {
                    continue;
                }
                let kb = local.index(grid, b);
                if labels[kb] == UNSET {
                    labels[kb] = region;
                    stack.push(b);
                }
            }
        }
    }
    Labels { labels, regions }
}

/// Writes a sector's local labels into the global per-node table.
fn scatter(grid: &NavGrid, geom: Geom, s: u32, labels: &[u32], node_region: &mut [u32]) {
    let local = Local::new(grid, geom.rect(s));
    for (&first, b) in local.row_first.iter().zip(local.row_base.windows(2)) {
        let len = (b[1] - b[0]) as usize;
        node_region[first as usize..first as usize + len]
            .copy_from_slice(&labels[b[0] as usize..b[1] as usize]);
    }
}

/// The portals for the links from sector `a` into the adjacent sector `b`.
fn edge_portals(grid: &NavGrid, geom: Geom, node_region: &[u32], a: u32, b: u32) -> Vec<Portal> {
    let (ra, rb) = (geom.rect(a), geom.rect(b));
    let border = |ra: [u32; 2], rb: [u32; 2]| {
        if rb[0] > ra[1] {
            [ra[1], ra[1]]
        } else if rb[1] < ra[0] {
            [ra[0], ra[0]]
        } else {
            ra
        }
    };
    let (bi, bj) = (border(ra.0, rb.0), border(ra.1, rb.1));
    let x_edge = rb.0 != ra.0 && rb.1 == ra.1;
    let z_edge = rb.1 != ra.1 && rb.0 == ra.0;
    // (from_region, to_region, pos, dir, source, target)
    let mut links: Vec<(u32, u32, u32, usize, u32, u32)> = Vec::new();
    for j in bj[0]..=bj[1] {
        for i in bi[0]..=bi[1] {
            let pos = if x_edge {
                j
            } else if z_edge {
                i
            } else {
                0
            };
            for n in grid.column_nodes(i, j) {
                for (dir, &l) in grid.raw_links(n).iter().enumerate() {
                    if l != NO_LINK && in_box(rb, grid.node_column(l)) {
                        let regions = (node_region[n as usize], node_region[l as usize]);
                        links.push((regions.0, regions.1, pos, dir, n, l));
                    }
                }
            }
        }
    }
    links.sort_unstable();
    let mut portals = Vec::new();
    let mut start = 0;
    for k in 1..=links.len() {
        let breaks = k == links.len() || {
            let (prev, cur) = (links[k - 1], links[k]);
            (prev.0, prev.1) != (cur.0, cur.1) || cur.2 > prev.2 + 1
        };
        if !breaks {
            continue;
        }
        let run = &links[start..k];
        let (from_region, to_region, _, dir, source, target) = run[(run.len() - 1) / 2];
        portals.push(Portal {
            from_sector: a,
            to_sector: b,
            from_region,
            to_region,
            source: key_of(grid, source),
            target: key_of(grid, target),
            link_cost: grid.raw_costs(source)[dir],
            links: run.len() as u32,
        });
        start = k;
    }
    portals
}

/// Dijkstra over the links inside `rect` from `start`, into `dist` indexed by `local`. Forward, `dist` is
/// the cost from `start` to each node; reverse, the cost from each node to `start`. Stop nodes are walked.
pub(crate) fn sector_dijkstra(
    grid: &NavGrid,
    rect: Box2,
    local: &Local,
    start: u32,
    reverse: bool,
    dist: &mut Vec<f32>,
    heap: &mut BinaryHeap<Reverse<Entry>>,
) {
    dist.clear();
    dist.resize(local.len(), f32::INFINITY);
    heap.clear();
    dist[local.index(grid, start)] = 0.0;
    heap.push(Reverse(Entry {
        dist: 0.0,
        node: start,
    }));
    let relax = |dist: &mut Vec<f32>, heap: &mut BinaryHeap<Reverse<Entry>>, l: u32, nd: f32| {
        let k = local.index(grid, l);
        if nd < dist[k] {
            dist[k] = nd;
            heap.push(Reverse(Entry { dist: nd, node: l }));
        }
    };
    while let Some(Reverse(e)) = heap.pop() {
        if e.dist > dist[local.index(grid, e.node)] {
            continue;
        }
        if !reverse {
            let (steps, costs) = (grid.raw_links(e.node), grid.raw_costs(e.node));
            for (&l, &c) in steps.iter().zip(costs) {
                if l != NO_LINK && in_box(rect, grid.node_column(l)) {
                    relax(dist, heap, l, e.dist + c);
                }
            }
            continue;
        }
        // Over in-links: links are asymmetric (corner cuts, one-way overlay marks).
        let (ui, uj) = grid.node_column(e.node);
        for (dir, ((di, dj), _)) in NEIGHBORS.into_iter().enumerate() {
            let (xi, xj) = (ui as i32 + di, uj as i32 + dj);
            if xi < 0 || xj < 0 || !in_box(rect, (xi as u32, xj as u32)) {
                continue;
            }
            for x in grid.column_nodes(xi as u32, xj as u32) {
                if grid.raw_links(x)[OPPOSITE[dir]] == e.node {
                    relax(dist, heap, x, e.dist + grid.raw_costs(x)[OPPOSITE[dir]]);
                }
            }
        }
    }
}

/// Portals, region edges and intra costs of sector `s`, from the labels of `s` and its neighbours.
fn derive_sector(
    grid: &NavGrid,
    geom: Geom,
    node_region: &[u32],
    s: u32,
    regions: &[NodeKey],
) -> Sector {
    let mut out_portals = Vec::new();
    let mut in_portals = Vec::new();
    for t in geom.neighbours(s) {
        out_portals.extend(edge_portals(grid, geom, node_region, s, t));
        in_portals.extend(edge_portals(grid, geom, node_region, t, s));
    }
    out_portals.sort_by_key(|p| (p.to_sector, p.from_region, p.to_region, p.source));
    in_portals.sort_by_key(|p| (p.from_sector, p.from_region, p.to_region, p.source));

    let rect = geom.rect(s);
    let local = Local::new(grid, rect);
    let mut edges = Vec::new();
    for a in local.nodes() {
        for &b in grid.raw_links(a) {
            if b == NO_LINK || !in_box(rect, grid.node_column(b)) {
                continue;
            }
            let (ra, rb) = (node_region[a as usize], node_region[b as usize]);
            if ra != rb {
                edges.push(RegionEdge {
                    from_region: ra,
                    to_region: rb,
                    source: key_of(grid, a),
                    target: key_of(grid, b),
                });
            }
        }
    }
    edges.sort_by_key(|e| (e.from_region, e.to_region, e.source, e.target));
    edges.dedup_by_key(|e| (e.from_region, e.to_region));

    let mut intra = Vec::with_capacity(in_portals.len() * out_portals.len());
    let mut dist = Vec::new();
    let mut heap = BinaryHeap::new();
    let out_local: Vec<usize> = out_portals
        .iter()
        .map(|p| local.index(grid, id_of(grid, p.source)))
        .collect();
    for p in &in_portals {
        let start = id_of(grid, p.target);
        sector_dijkstra(grid, rect, &local, start, false, &mut dist, &mut heap);
        intra.extend(out_local.iter().map(|&k| dist[k]));
    }

    Sector {
        regions: regions.to_vec(),
        out_portals,
        in_portals,
        region_edges: edges,
        intra,
    }
}

/// The prefix sums of the sectors' out-portal counts, `sectors.len() + 1` entries.
fn out_bases(sectors: &[Sector]) -> Vec<u32> {
    let mut base = Vec::with_capacity(sectors.len() + 1);
    base.push(0);
    for s in sectors {
        base.push(base.last().unwrap() + s.out_portals.len() as u32);
    }
    base
}

impl Sector {
    fn heap_bytes(&self) -> usize {
        self.regions.capacity() * size_of::<NodeKey>()
            + (self.out_portals.capacity() + self.in_portals.capacity()) * size_of::<Portal>()
            + self.region_edges.capacity() * size_of::<RegionEdge>()
            + self.intra.capacity() * size_of::<f32>()
    }
}

impl SectorGraph {
    /// Builds the graph of `grid` with sectors of `sector_cells`² cells (0 is taken as 1).
    pub fn build(grid: &NavGrid, sector_cells: u32) -> SectorGraph {
        let p = grid.params();
        let geom = Geom::new(grid, sector_cells.max(1));
        let ids: Vec<u32> = (0..geom.count()).collect();
        let labels = par::par_map_chunks(&ids, 1, |_, s| label_sector(grid, geom, s[0]));
        let mut node_region = vec![0; grid.node_count()];
        for (&s, l) in ids.iter().zip(&labels) {
            scatter(grid, geom, s, &l.labels, &mut node_region);
        }
        let sectors = par::par_map_chunks(&ids, 1, |k, s| {
            derive_sector(grid, geom, &node_region, s[0], &labels[k].regions)
        });
        SectorGraph {
            sector_cells: geom.cells,
            nx: p.nx,
            nz: p.nz,
            cell_size: p.cell_size,
            sx: geom.sx,
            sz: geom.sz,
            node_region,
            out_base: out_bases(&sectors),
            sectors,
            generation: grid.generation(),
            stamp: grid.stamp(),
        }
    }

    /// Brings the graph up to date with `grid` after any run of [`NavGrid::rebuild_region`] and
    /// [`NavGrid::set_overlay`] calls; equals [`build`](SectorGraph::build) on `grid`. Only the sectors
    /// meeting the changed cells grown by one cell, and their neighbours, are rebuilt; returns whether that
    /// partial path ran. The partial path needs `grid` to have stood at this graph's generation and
    /// [`stamp`](NavGrid::stamp); any other grid (built afresh since, even of the same generation), a grid
    /// of another shape, or more changes than the grid keeps a log of, is built afresh (`false`). An
    /// up-to-date graph is left as is (`false`).
    pub fn update(&mut self, grid: &NavGrid) -> bool {
        if self.generation == grid.generation() && self.stamp == grid.stamp() {
            return false;
        }
        let p = grid.params();
        let changes: Option<Vec<&GridChange>> = grid
            .changes_since(self.generation, self.stamp)
            .map(Iterator::collect);
        let Some(changes) = changes.filter(|_| {
            p.nx == self.nx
                && p.nz == self.nz
                && p.cell_size == self.cell_size
                && p.nx > 0
                && p.nz > 0
        }) else {
            *self = SectorGraph::build(grid, self.sector_cells);
            return false;
        };
        let geom = self.geom();
        let c = self.sector_cells;
        // A link change reaches one cell past a box; the neighbours read the dirty sectors' labels.
        let span = |lo: u32, hi: u32, n: u32, count: u32| {
            let lo = lo.min(n - 1).saturating_sub(1) / c;
            let hi = hi.saturating_add(1).min(n - 1) / c;
            [lo.saturating_sub(1), (hi + 1).min(count - 1)]
        };
        let mut rebuilt = vec![false; geom.count() as usize];
        for (min, max) in dirty_boxes(&changes) {
            let (si, sj) = (
                span(min[0], max[0], p.nx, self.sx),
                span(min[1], max[1], p.nz, self.sz),
            );
            for y in sj[0]..=sj[1] {
                for x in si[0]..=si[1] {
                    rebuilt[(y * self.sx + x) as usize] = true;
                }
            }
        }
        let ids: Vec<u32> = (0..geom.count()).filter(|&s| rebuilt[s as usize]).collect();
        let labels = par::par_map_chunks(&ids, 1, |_, s| label_sector(grid, geom, s[0]));
        let mut node_region = Vec::with_capacity(grid.node_count());
        let mut old_cursor = 0usize;
        for j in 0..p.nz {
            for i in 0..p.nx {
                let nodes = grid.column_nodes(i, j);
                if rebuilt[geom.sector_of((i, j)) as usize] {
                    node_region.resize(node_region.len() + nodes.len(), 0);
                } else {
                    let old = &self.node_region[old_cursor..old_cursor + nodes.len()];
                    node_region.extend_from_slice(old);
                }
                old_cursor += old_count(&changes, i, j, nodes.len() as u32) as usize;
            }
        }
        for (&s, l) in ids.iter().zip(&labels) {
            scatter(grid, geom, s, &l.labels, &mut node_region);
        }
        let fresh = par::par_map_chunks(&ids, 1, |k, s| {
            derive_sector(grid, geom, &node_region, s[0], &labels[k].regions)
        });
        for (&s, sector) in ids.iter().zip(fresh) {
            self.sectors[s as usize] = sector;
        }
        self.out_base = out_bases(&self.sectors);
        self.node_region = node_region;
        self.generation = grid.generation();
        self.stamp = grid.stamp();
        true
    }

    fn geom(&self) -> Geom {
        Geom {
            cells: self.sector_cells,
            nx: self.nx,
            nz: self.nz,
            sx: self.sx,
            sz: self.sz,
        }
    }

    /// Sector edge length in cells.
    pub fn sector_cells(&self) -> u32 {
        self.sector_cells
    }

    /// Number of sectors, `sectors_x() * sectors_z()`.
    pub fn sector_count(&self) -> u32 {
        self.sx * self.sz
    }

    /// Sectors along x.
    pub fn sectors_x(&self) -> u32 {
        self.sx
    }

    /// Sectors along z.
    pub fn sectors_z(&self) -> u32 {
        self.sz
    }

    /// The [`NavGrid::generation`] this graph matches.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The [`NavGrid::stamp`] this graph matches.
    pub fn stamp(&self) -> u64 {
        self.stamp
    }

    /// Sector `s`, indexed `sj * sectors_x() + si`.
    pub fn sector(&self, s: u32) -> &Sector {
        &self.sectors[s as usize]
    }

    /// The sector holding column `(i, j)`.
    pub fn sector_of_cell(&self, i: u32, j: u32) -> u32 {
        self.geom().sector_of((i, j))
    }

    /// The key of node `n` in `grid`.
    pub fn node_key(&self, grid: &NavGrid, n: NodeId) -> NodeKey {
        key_of(grid, n.0)
    }

    /// The node `key` names in `grid`, or `None` when its column or rank does not exist.
    pub fn node_of(&self, grid: &NavGrid, key: NodeKey) -> Option<NodeId> {
        let p = grid.params();
        if key.cell as u64 >= p.nx as u64 * p.nz as u64 {
            return None;
        }
        let nodes = grid.column_nodes(key.cell % p.nx, key.cell / p.nx);
        (key.rank < nodes.len() as u32).then_some(NodeId(nodes.start + key.rank))
    }

    /// `(sector, region)` of node `n`.
    pub fn region_of(&self, grid: &NavGrid, n: NodeId) -> (u32, u32) {
        (
            self.geom().sector_of(grid.node_column(n.0)),
            self.node_region[n.0 as usize],
        )
    }

    /// Number of portals across all sectors; a global portal id is below it.
    pub fn portal_count(&self) -> u32 {
        *self.out_base.last().unwrap()
    }

    /// Portal `id`: the out-portal at index `id - base` of the sector holding it, sectors in index order.
    pub fn portal(&self, id: u32) -> &Portal {
        let (s, k) = self.portal_sector_index(id);
        &self.sectors[s as usize].out_portals[k]
    }

    /// `(sector, index in its out_portals)` of portal `id`.
    pub fn portal_sector_index(&self, id: u32) -> (u32, usize) {
        let s = self.out_base.partition_point(|&b| b <= id) - 1;
        (s as u32, (id - self.out_base[s]) as usize)
    }

    /// The global id of out-portal `index` of sector `s`.
    pub(crate) fn portal_id(&self, s: u32, index: usize) -> u32 {
        self.out_base[s as usize] + index as u32
    }

    /// The inclusive cell box of sector `s`.
    pub(crate) fn sector_box(&self, s: u32) -> Box2 {
        self.geom().rect(s)
    }

    /// Bytes held on the heap by the graph.
    pub fn heap_bytes(&self) -> usize {
        (self.node_region.capacity() + self.out_base.capacity()) * size_of::<u32>()
            + self.sectors.capacity() * size_of::<Sector>()
            + self.sectors.iter().map(Sector::heap_bytes).sum::<usize>()
    }
}
