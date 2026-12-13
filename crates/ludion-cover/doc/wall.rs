// The world the doc examples share: one wall, 4 m long, 0.3 m thick and 1 m high, on a flat floor
// that is not one of its solids.

use ludion_core::ids::EntityId;
use ludion_cover::{CoverSolid, CoverWorld, Ground, SideSegment, SolidSource};

const MIN: [f32; 3] = [-2.0, 0.0, -0.3];
const MAX: [f32; 3] = [2.0, 1.0, 0.0];

fn wall(origin: [f32; 3]) -> CoverSolid {
    CoverSolid {
        entity: EntityId::new(0, 0),
        min: std::array::from_fn(|i| MIN[i] - origin[i]),
        max: std::array::from_fn(|i| MAX[i] - origin[i]),
        offers: true,
        hollow: false,
    }
}

struct Wall([CoverSolid; 1]);
struct Local {
    origin: [f32; 3],
}

impl CoverWorld for Wall {
    type Local<'a> = Local;
    fn solids(&self) -> &[CoverSolid] {
        &self.0
    }
    fn local(&self, origin: [f32; 3], _picks: &[usize]) -> Local {
        Local { origin }
    }
    fn side_cells(&self, _: usize, _: f32) -> Option<Vec<[i32; 2]>> {
        None
    }
}

impl SolidSource for Local {
    fn solid_count(&self) -> usize {
        1
    }
    fn solid(&self, _: usize) -> CoverSolid {
        wall(self.origin)
    }
    fn slice(&self, _: usize, y: f32, _: [f32; 2], _: [f32; 2], out: &mut Vec<SideSegment>) {
        out.clear();
        let CoverSolid { min, max, .. } = wall(self.origin);
        if y <= min[1] || y > max[1] {
            return;
        }
        // Each side from its left end, seen from outside.
        let corners = [
            [min[0], max[2]],
            [max[0], max[2]],
            [max[0], min[2]],
            [min[0], min[2]],
        ];
        let outward = [[0.0, 1.0], [1.0, 0.0], [0.0, -1.0], [-1.0, 0.0]];
        out.extend((0..4).map(|i| SideSegment {
            a: corners[i],
            b: corners[(i + 1) % 4],
            outward: outward[i],
            tilt_deg: 0.0,
            round: false,
        }));
    }
    fn floor_heights(&self, _: [f32; 3], _: [f32; 3], _: f32, out: &mut Vec<[f32; 2]>) {
        out.clear();
        out.push([-self.origin[1]; 2]);
    }
    fn floor_below(&self, point: [f32; 3], max_drop: f32) -> Option<Ground> {
        let y = -self.origin[1];
        (point[1] >= y && point[1] - y <= max_drop).then_some(Ground {
            y,
            normal: [0.0, 1.0, 0.0],
        })
    }
    fn body_fits(&self, feet: [f32; 3], radius: f32, _: f32) -> bool {
        let CoverSolid { min, max, .. } = wall(self.origin);
        let dx = (min[0] - feet[0]).max(feet[0] - max[0]).max(0.0);
        let dz = (min[2] - feet[2]).max(feet[2] - max[2]).max(0.0);
        dx * dx + dz * dz >= radius * radius || feet[1] > max[1]
    }
    fn blocked_heights(
        &self,
        from: [f32; 2],
        to: [f32; 2],
        low: f32,
        high: f32,
        out: &mut Vec<[f32; 2]>,
    ) {
        out.clear();
        let CoverSolid { min, max, .. } = wall(self.origin);
        // The probes run square to a side, so the segment's box says whether it meets the wall.
        let meets = from[0].min(to[0]) < max[0]
            && from[0].max(to[0]) > min[0]
            && from[1].min(to[1]) < max[2]
            && from[1].max(to[1]) > min[2];
        let (bottom, top) = (low.max(min[1]), high.min(max[1]));
        if meets && top > bottom {
            out.push([bottom, top]);
        }
    }
}
