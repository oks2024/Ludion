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
    /// `n × m` squared distances, row-major by agent.
    cost: Vec<i64>,
    p: Vec<usize>,
    way: Vec<usize>,
    minv: Vec<i64>,
    used: Vec<bool>,
    mark: Vec<i64>,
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

    s.cost.clear();
    for &a in &s.agents {
        s.cost.extend(s.slots.iter().map(|&b| dist2(a, b)));
    }

    // Shortest augmenting paths with row/column potentials, rows and columns 1-based.
    //
    // A row's potential updates are deferred: `shift` sums the row's deltas so far, `minv` holds the
    // reduced cost plus `shift`, and `mark[j]` is `shift` when column `j` was used. Everything stays
    // integer, so this takes exactly the steps (and the lowest-`j` tie choices) of updating every
    // column each step. Costs are below 2^51 (`CLAMP_CM`) and `shift` never exceeds the row's final
    // potential increase, so nothing nears `i64` overflow; `INF` is never shifted.
    for i in 1..=n {
        s.p[0] = i;
        let mut j0 = 0;
        let mut shift = 0i64;
        reset(&mut s.minv, m + 1, INF);
        reset(&mut s.used, m + 1, false);
        reset(&mut s.mark, m + 1, 0);
        s.used[0] = true;
        loop {
            let i0 = s.p[j0];
            // Exact: row `i0` was matched to `j0`, whose deferred updates begin at this `shift`.
            let base = shift - s.u[i0];
            let row = &s.cost[(i0 - 1) * m..i0 * m];
            let mut best = INF;
            let mut j1 = 0;
            for j in 1..=m {
                if s.used[j] {
                    continue;
                }
                let cur = row[j - 1] - s.v[j] + base;
                if cur < s.minv[j] {
                    s.minv[j] = cur;
                    s.way[j] = j0;
                }
                if s.minv[j] < best {
                    best = s.minv[j];
                    j1 = j;
                }
            }
            shift = best;
            s.used[j1] = true;
            s.mark[j1] = shift;
            j0 = j1;
            if s.p[j0] == 0 {
                break;
            }
        }
        for j in 0..=m {
            if s.used[j] {
                let delta = shift - s.mark[j];
                s.u[s.p[j]] += delta;
                s.v[j] -= delta;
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
