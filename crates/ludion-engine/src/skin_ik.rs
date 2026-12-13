//! Two-bone IK over a skin's posed joints (`Plan/animation-layers.md` decision 77).
//!
//! A post-pass inside `skin_palette`, after clip, crossfade and layers: each `ik:` joint chain
//! with an active `IkTargets` goal bends at its middle joint about the authored hinge, then swings
//! at its upper joint so the end joint's origin reaches the target. The maths is the voxel solver's
//! ([`hinge_turn`], [`swing_turn`]), applied to joint model matrices instead of rigid parts: a turn
//! pre-multiplies `T(C) · R(Q) · T(−C)` onto the joint and every descendant, and the palette entries
//! of the turned joints are rewritten from the result.

use ludion_components::{IkTargets, ik_target_weight_at};
use ludion_core::ids::EntityId;
use ludion_core::math::glam::{Mat3, Mat4, Vec3, Vec4};
use ludion_core::time::GameTime;
use ludion_ecs::World;
use ludion_renderer::SkinJoint;

use crate::assembly_ik::{
    V3, hinge_turn, normalized, rotate_mat3, rotation_about, swing_turn, target_point,
};
use crate::character::CharacterIkChain;

/// One resolved skin goal: an index into the character's chains, the target in the skin's model
/// space and a weight in `(0, 1]`.
pub(crate) type SkinIkGoal = (usize, V3, f64);

/// The goals of `id`'s `IkTargets` against `chains` at `now`, in chain order: a `point` or `entity`
/// target whose name matches a chain and whose weight is above `0`. A direction target, or a null,
/// dead or `Transform`-less entity, is skipped. Empty — without allocating — when there is no chain
/// or no component.
pub(crate) fn skin_ik_goals(
    world: &World,
    id: EntityId,
    chains: &[CharacterIkChain],
    skin_model: Mat4,
    now: GameTime,
    scene_origin: Vec3,
) -> Vec<SkinIkGoal> {
    if chains.is_empty() {
        return Vec::new();
    }
    let Some(targets) = world.get::<IkTargets>(id).ok().flatten() else {
        return Vec::new();
    };
    let inverse = ludion_core::math::mat4_inverse(skin_model);
    let to_skin = |world_point: V3| {
        let p = inverse
            * Vec4::new(
                world_point[0] as f32,
                world_point[1] as f32,
                world_point[2] as f32,
                1.0,
            );
        [f64::from(p.x), f64::from(p.y), f64::from(p.z)]
    };
    let mut goals = Vec::new();
    for (index, chain) in chains.iter().enumerate() {
        let Some(target) = targets.targets.get(&chain.name) else {
            continue;
        };
        let weight = f64::from(ik_target_weight_at(target, now));
        if weight.is_nan() || weight <= 0.0 {
            continue;
        }
        let Some(point) = target_point(world, target, scene_origin, to_skin) else {
            continue;
        };
        goals.push((index, point, weight.min(1.0)));
    }
    goals
}

/// Bends each goal's chain toward its target, in goal order, on `posed_model` (one model matrix per
/// joint, skin model space, parent-first), then rewrites `out` (this skin's palette entries) for
/// every joint a chain moved as `posed_model[i] × inverse_bind`. A chain whose joints fall outside
/// `joints` is skipped. Returns the number of chains solved.
pub(crate) fn apply_skin_ik(
    joints: &[SkinJoint],
    chains: &[CharacterIkChain],
    goals: &[SkinIkGoal],
    posed_model: &mut [Mat4],
    out: &mut [Mat4],
) -> usize {
    let mut moved = vec![false; joints.len()];
    let mut subtree = vec![false; joints.len()];
    let mut applied = 0;
    for &(index, target, k) in goals {
        let chain = &chains[index];
        let [a, b, c] = chain.joints.map(|joint| joint as usize);
        if [a, b, c].iter().any(|&joint| joint >= joints.len()) {
            continue;
        }
        let pa = origin(&posed_model[a]);
        let pb = origin(&posed_model[b]);
        let e = origin(&posed_model[c]);
        let h = normalized(rotate_mat3(&Mat3::from_mat4(posed_model[a]), chain.axis));
        if let Some(q) = hinge_turn(pa, pb, e, h, chain.bend, None, target, k) {
            mark_subtree(joints, b, &mut subtree);
            turn(posed_model, &subtree, pb, q);
        }
        let e = origin(&posed_model[c]);
        mark_subtree(joints, a, &mut subtree);
        if let Some(q) = swing_turn(pa, e, target, k) {
            turn(posed_model, &subtree, pa, q);
        }
        for (flag, inside) in moved.iter_mut().zip(&subtree) {
            *flag |= *inside;
        }
        applied += 1;
    }
    for (i, joint) in joints.iter().enumerate() {
        if moved[i] {
            out[i] = posed_model[i] * joint.inverse_bind;
        }
    }
    applied
}

/// Sets `subtree[i]` for `root` and its descendants; joints are parent-first, so one forward pass.
fn mark_subtree(joints: &[SkinJoint], root: usize, subtree: &mut [bool]) {
    for (i, joint) in joints.iter().enumerate() {
        subtree[i] = i == root || joint.parent.is_some_and(|p| subtree[p as usize]);
    }
}

fn turn(posed_model: &mut [Mat4], subtree: &[bool], c: V3, q: [f64; 4]) {
    let (about, _) = rotation_about(c, q);
    for (model, inside) in posed_model.iter_mut().zip(subtree) {
        if *inside {
            *model = about * *model;
        }
    }
}

fn origin(m: &Mat4) -> V3 {
    [m.w_axis.x, m.w_axis.y, m.w_axis.z].map(f64::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ludion_core::math::glam::{Quat, Vec3};

    /// A straight leg down `-Y` from the origin: hip, knee, foot (each 1 below the last), and a toe
    /// 0.2 ahead (`-Z`) of the foot.
    fn leg(knee_drop: f32) -> Vec<SkinJoint> {
        let locals = [
            (None, Vec3::ZERO),
            (Some(0), Vec3::new(0.0, -knee_drop, 0.0)),
            (Some(1), Vec3::new(0.0, -1.0, 0.0)),
            (Some(2), Vec3::new(0.0, 0.0, -0.2)),
        ];
        let mut models: Vec<Mat4> = Vec::new();
        locals
            .iter()
            .enumerate()
            .map(|(i, &(parent, t))| {
                let rest_local = Mat4::from_translation(t);
                let model = parent.map_or(rest_local, |p: u32| models[p as usize] * rest_local);
                models.push(model);
                let inverse_bind = ludion_core::math::mat4_inverse(model);
                SkinJoint {
                    name: format!("j{i}"),
                    parent,
                    rest_local,
                    rest_translation: t,
                    rest_rotation: Quat::IDENTITY,
                    rest_scale: Vec3::ONE,
                    inverse_bind,
                    rest: model * inverse_bind,
                }
            })
            .collect()
    }

    fn chain(bend: f64) -> Vec<CharacterIkChain> {
        vec![CharacterIkChain {
            name: "leg".to_string(),
            joints: [0, 1, 2],
            axis: [1.0, 0.0, 0.0],
            bend,
        }]
    }

    fn rest_models(joints: &[SkinJoint]) -> Vec<Mat4> {
        let mut models: Vec<Mat4> = Vec::new();
        for joint in joints {
            let model = joint
                .parent
                .map_or(joint.rest_local, |p| models[p as usize] * joint.rest_local);
            models.push(model);
        }
        models
    }

    fn solve(joints: &[SkinJoint], bend: f64, target: V3, k: f64) -> (Vec<Mat4>, Vec<Mat4>) {
        let mut models = rest_models(joints);
        let mut out: Vec<Mat4> = joints.iter().map(|j| j.rest).collect();
        let applied = apply_skin_ik(
            joints,
            &chain(bend),
            &[(0, target, k)],
            &mut models,
            &mut out,
        );
        assert_eq!(applied, 1);
        (models, out)
    }

    fn distance(a: V3, b: V3) -> f64 {
        let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
    }

    fn finite(models: &[Mat4]) -> bool {
        models
            .iter()
            .all(|m| m.to_cols_array().iter().all(|c| c.is_finite()))
    }

    #[test]
    fn a_reachable_target_lands_the_end_joint_and_the_toe_follows() {
        let joints = leg(1.0);
        let target = [0.0, -1.2, -0.8];
        let (models, _) = solve(&joints, 1.0, target, 1.0);
        assert!(distance(origin(&models[2]), target) <= 1e-4);
        // The toe keeps its offset from the foot: descendants ride the turn.
        let toe = distance(origin(&models[3]), origin(&models[2]));
        assert!((toe - 0.2).abs() <= 1e-5, "{toe}");
    }

    #[test]
    fn an_unreachable_target_straightens_the_chain_toward_it() {
        let joints = leg(1.0);
        let target = [0.0, -3.0, -3.0];
        let (models, _) = solve(&joints, 1.0, target, 1.0);
        assert!(finite(&models));
        let foot = origin(&models[2]);
        assert!((distance(foot, [0.0; 3]) - 2.0).abs() <= 1e-4);
        let dir = [0.0, -1.0 / 2f64.sqrt(), -1.0 / 2f64.sqrt()];
        assert!(
            distance(foot, [0.0, dir[1] * 2.0, dir[2] * 2.0]) <= 1e-4,
            "{foot:?}"
        );
    }

    #[test]
    fn a_zero_length_bone_stays_finite() {
        let joints = leg(0.0);
        let (models, out) = solve(&joints, 1.0, [0.0, -0.5, -0.5], 1.0);
        assert!(finite(&models) && finite(&out));
    }

    #[test]
    fn the_bend_sign_picks_the_side_of_the_hinge_plane() {
        let joints = leg(1.0);
        let target = [0.0, -1.5, 0.0];
        let (plus, _) = solve(&joints, 1.0, target, 1.0);
        let (minus, _) = solve(&joints, -1.0, target, 1.0);
        let (knee_plus, knee_minus) = (origin(&plus[1])[2], origin(&minus[1])[2]);
        assert!(knee_plus * knee_minus < 0.0, "{knee_plus} {knee_minus}");
        assert!(distance(origin(&plus[2]), target) <= 1e-4);
        assert!(distance(origin(&minus[2]), target) <= 1e-4);
    }

    #[test]
    fn half_weight_lands_between() {
        let joints = leg(1.0);
        let target = [0.0, -1.2, -0.8];
        let rest = distance(origin(&rest_models(&joints)[2]), target);
        let (models, _) = solve(&joints, 1.0, target, 0.5);
        let half = distance(origin(&models[2]), target);
        assert!(half > 1e-3 && half < rest, "{half} vs {rest}");
    }

    #[test]
    fn moved_palette_entries_are_the_posed_model_times_inverse_bind() {
        let joints = leg(1.0);
        let (models, out) = solve(&joints, 1.0, [0.0, -1.2, -0.8], 1.0);
        for (i, joint) in joints.iter().enumerate() {
            assert_eq!(out[i], models[i] * joint.inverse_bind, "joint {i}");
        }
    }
}
