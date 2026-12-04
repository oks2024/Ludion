//! Exact min-cost assignment of agents to slots over integer costs.

use crate::SlotError;

/// Coordinates are quantized to centimetres and clamped to this magnitude (about 167 km), so squared
/// costs and the solver's potentials stay well inside `i64`.
const CLAMP_CM: i64 = 1 << 24;
const INF: i64 = i64::MAX;

/// Working memory for [`assign`], reused across calls so a warm solve allocates only its result.
#[derive(Clone, Debug, Default)]
pub struct AssignScratch {
    slots: Vec<[i64; 2]>,
    agents: Vec<[i64; 2]>,
    u: Vec<i64>,
    v: Vec<i64>,
    p: Vec<usize>,
    way: Vec<usize>,
    minv: Vec<i64>,
    used: Vec<bool>,
}

pub(crate) fn quantize(p: [f32; 2]) -> [i64; 2] {
    p.map(|c| ((c * 100.0).round() as i64).clamp(-CLAMP_CM, CLAMP_CM))
}

pub(crate) fn dist2(a: [i64; 2], b: [i64; 2]) -> i64 {
    let (dx, dz) = (a[0] - b[0], a[1] - b[1]);
    dx * dx + dz * dz
}

/// Assigns each agent to a distinct slot, minimising the summed squared distance in integer
/// centimetres. Returns, per agent in input order, its slot index.
///
/// Returns [`SlotError::TooManyAgents`] when there are more agents than slots. Ties resolve by input
/// order alone, so the same inputs in the same order always give the same answer.
pub fn assign(
    slots: &[[f32; 2]],
    agents: &[[f32; 2]],
    scratch: &mut AssignScratch,
) -> Result<Vec<u32>, SlotError> {
    let (n, m) = (agents.len(), slots.len());
    if n > m {
        return Err(SlotError::TooManyAgents);
    }
    if n == 0 {
        return Ok(Vec::new());
    }
    let s = scratch;
    s.slots.clear();
    s.slots.extend(slots.iter().map(|&p| quantize(p)));
    s.agents.clear();
    s.agents.extend(agents.iter().map(|&p| quantize(p)));
    reset(&mut s.u, n + 1, 0);
    reset(&mut s.v, m + 1, 0);
    reset(&mut s.p, m + 1, 0);
    reset(&mut s.way, m + 1, 0);

    // Shortest augmenting paths with row/column potentials, rows and columns 1-based.
    for i in 1..=n {
        s.p[0] = i;
        let mut j0 = 0;
        reset(&mut s.minv, m + 1, INF);
        reset(&mut s.used, m + 1, false);
        loop {
            s.used[j0] = true;
            let i0 = s.p[j0];
            let mut delta = INF;
            let mut j1 = 0;
            for j in 1..=m {
                if s.used[j] {
                    continue;
                }
                let cur = dist2(s.agents[i0 - 1], s.slots[j - 1]) - s.u[i0] - s.v[j];
                if cur < s.minv[j] {
                    s.minv[j] = cur;
                    s.way[j] = j0;
                }
                if s.minv[j] < delta {
                    delta = s.minv[j];
                    j1 = j;
                }
            }
            for j in 0..=m {
                if s.used[j] {
                    s.u[s.p[j]] += delta;
                    s.v[j] -= delta;
                } else {
                    s.minv[j] -= delta;
                }
            }
            j0 = j1;
            if s.p[j0] == 0 {
                break;
            }
        }
        loop {
            let j1 = s.way[j0];
            s.p[j0] = s.p[j1];
            j0 = j1;
            if j0 == 0 {
                break;
            }
        }
    }

    let mut out = vec![0u32; n];
    for j in 1..=m {
        if s.p[j] != 0 {
            out[s.p[j] - 1] = (j - 1) as u32;
        }
    }
    Ok(out)
}

fn reset<T: Copy>(v: &mut Vec<T>, len: usize, value: T) {
    v.clear();
    v.resize(len, value);
}
