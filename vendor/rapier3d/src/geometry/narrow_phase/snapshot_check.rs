//! What a narrow phase read from bytes must hold before it steps: its graphs against the
//! colliders, and the solver's colour and contact lists, which colour buckets are solved from in
//! parallel on the promise that no two pairs of one colour share a body.

use super::{ContactPair, NarrowPhase, PAIR_HINT_COUNT_MASK, PAIR_HINT_DYN_BIT};
use crate::alloc_prelude::*;
use crate::dynamics::solver::solver_contact_graph::{GraphPos, NUM_BUCKETS_WITH_GENERIC};
use crate::dynamics::{IslandManager, MultibodyJointSet, RigidBodySet};
use crate::geometry::contact_pair::{
    NEW_CONTACT_BIT, SOLVER_COLOR_OVERFLOW, SOLVER_COLOR_UNCOLORED,
};
use crate::geometry::{ColliderChanges, ColliderHandle, ColliderSet};
use alloc::format;
use alloc::string::String;
use parry::utils::hashset::HashSet;

impl NarrowPhase {
    pub(crate) fn contact_edge_count(&self) -> usize {
        self.contact_graph.graph.edges.len()
    }

    /// The two graphs against the colliders they join.
    pub(crate) fn check_graphs(&self, colliders: &ColliderSet) -> Result<(), String> {
        self.contact_graph.check_snapshot(
            "contact",
            |co| co.0,
            self.graph_indices
                .iter()
                .map(|(index, ids)| (index, ids.contact_graph_index)),
            |index| {
                self.graph_indices
                    .get(index)
                    .map(|ids| ids.contact_graph_index)
            },
        )?;
        self.intersection_graph.check_snapshot(
            "intersection",
            |co| co.0,
            self.graph_indices
                .iter()
                .map(|(index, ids)| (index, ids.intersection_graph_index)),
            |index| {
                self.graph_indices
                    .get(index)
                    .map(|ids| ids.intersection_graph_index)
            },
        )?;

        let removed: HashSet<ColliderHandle> =
            colliders.removed_colliders.iter().copied().collect();
        let gone = |co: ColliderHandle| !colliders.contains(co) && !removed.contains(&co);
        let contacts = &self.contact_graph.graph;
        let contact_pairs = contacts
            .edges
            .iter()
            .map(|e| (e, [e.weight.collider1, e.weight.collider2]));
        for (id, (edge, pair)) in contact_pairs.enumerate() {
            let ends = [edge.source(), edge.target()].map(|n| contacts.nodes[n.index()].weight);
            if pair != ends || pair.into_iter().any(gone) {
                return Err(bad_pair("contact", id, pair));
            }
        }
        let intersections = &self.intersection_graph.graph;
        for (id, edge) in intersections.edges.iter().enumerate() {
            let ends =
                [edge.source(), edge.target()].map(|n| intersections.nodes[n.index()].weight);
            // An intersection pair holds no handles: its ends are the pair.
            if ends.into_iter().any(gone) {
                return Err(bad_pair("intersection", id, ends));
            }
        }
        Ok(())
    }

    /// The colours, the solver's contact graph, the force-event list and the contact ids.
    pub(crate) fn check_solver_lists(
        &self,
        islands: &IslandManager,
        bodies: &RigidBodySet,
        colliders: &ColliderSet,
        multibody_joints: &MultibodyJointSet,
    ) -> Result<(), String> {
        let placed = self.check_pairs(bodies, colliders)?;
        self.check_force_events()?;
        self.check_solver_graph(placed, islands, bodies, multibody_joints)
    }

    /// The colour and the contact ids of each pair, in one pass over them; returns how many
    /// manifolds claim a place in the solver graph.
    fn check_pairs(&self, bodies: &RigidBodySet, colliders: &ColliderSet) -> Result<usize, String> {
        // The colours taken so far, a mask a body.
        let mut taken = vec![0u128; self.body_solver_color_masks.len()];
        let mut placed = 0;
        for (id, edge) in self.contact_graph.graph.edges.iter().enumerate() {
            let pair = &edge.weight;
            self.check_color(id, pair, bodies, colliders, &mut taken)?;
            check_manifold_bodies(id, pair, colliders)?;
            check_cache(id, pair, colliders)?;
            // Both lists: each contact names a point of its own manifold.
            for manifold in pair.manifolds.iter().chain(&pair.solver_clusters) {
                let points = manifold.points.len();
                for contact in &manifold.data.solver_contacts {
                    let point = contact.contact_id[0] & !NEW_CONTACT_BIT;
                    if point as usize >= points {
                        return Err(format!(
                            "contact pair {id} names point {point}, and its manifold has {points}"
                        ));
                    }
                }
            }
            placed += pair
                .solver_manifolds()
                .iter()
                .filter(|manifold| manifold.data.graph_pos.is_some())
                .count();
        }
        Ok(placed)
    }

    fn check_color(
        &self,
        id: usize,
        pair: &ContactPair,
        bodies: &RigidBodySet,
        colliders: &ColliderSet,
        taken: &mut [u128],
    ) -> Result<(), String> {
        let masks = &self.body_solver_color_masks;
        let color = pair.solver_color;
        if color > SOLVER_COLOR_OVERFLOW && color != SOLVER_COLOR_UNCOLORED {
            return Err(format!(
                "contact pair {id} has colour {color}, and colours end at {SOLVER_COLOR_OVERFLOW}"
            ));
        }
        if color >= SOLVER_COLOR_OVERFLOW {
            return Ok(());
        }
        let (Some(co1), Some(co2)) = (colliders.get(pair.collider1), colliders.get(pair.collider2))
        else {
            return Ok(());
        };
        let moving = |co: &crate::geometry::Collider| {
            let handle = co.parent()?;
            let body = bodies.get(handle)?;
            (!body.is_fixed()).then(|| handle.into_raw_parts().0)
        };
        let expected = match (moving(co1), moving(co2)) {
            (Some(a), Some(b)) => [a, b],
            (Some(a), None) | (None, Some(a)) => [a, u32::MAX],
            (None, None) => [u32::MAX; 2],
        };
        let stored = pair.solver_color_bodies;
        if stored != expected || expected == [u32::MAX; 2] {
            return Err(format!(
                "contact pair {id} colours bodies {stored:?} and joins {expected:?}"
            ));
        }
        let bit = 1u128 << color;
        for body in stored.into_iter().filter(|&b| b != u32::MAX) {
            let at = body as usize;
            if masks.get(at).is_none_or(|mask| mask & bit == 0) {
                return Err(format!(
                    "contact pair {id} takes colour {color} of body {body}, whose mask does \
                     not hold it ({} masks)",
                    masks.len()
                ));
            }
            if taken[at] & bit != 0 {
                return Err(format!(
                    "two contact pairs take colour {color} of body {body}"
                ));
            }
            taken[at] |= bit;
        }
        Ok(())
    }

    fn check_force_events(&self) -> Result<(), String> {
        let (list, pos) = (&self.force_event_pairs, &self.force_event_pos);
        let edges = self.contact_graph.graph.edges.len();
        if self.pair_solver_hints.len() > edges {
            return Err(format!(
                "there are {} solver hints and {edges} contact edges",
                self.pair_solver_hints.len()
            ));
        }
        for (place, &edge) in list.iter().enumerate() {
            if pos.get(edge as usize) != Some(&(place as u32))
                || (self.force_list_valid && edge as usize >= edges)
            {
                return Err(format!(
                    "force-event place {place} names edge {edge}, which does not name it \
                     ({edges} edges)"
                ));
            }
        }
        let placed = pos.iter().filter(|&&place| place != u32::MAX).count();
        if placed != list.len() {
            return Err(format!(
                "{placed} edges claim a force-event place, and there are {}",
                list.len()
            ));
        }
        Ok(())
    }

    fn check_solver_graph(
        &self,
        placed: usize,
        islands: &IslandManager,
        bodies: &RigidBodySet,
        multibody_joints: &MultibodyJointSet,
    ) -> Result<(), String> {
        let buckets = self.solver_contact_graph.all_buckets();
        let valid = self.solver_graph_valid;
        if buckets.len() != NUM_BUCKETS_WITH_GENERIC && (valid || !buckets.is_empty()) {
            return Err(format!(
                "the solver graph has {} buckets, not {NUM_BUCKETS_WITH_GENERIC}",
                buckets.len()
            ));
        }
        // An invalid graph is rebuilt from scratch, so nothing in it is read.
        if !valid {
            return Ok(());
        }
        let edges = &self.contact_graph.graph.edges;
        let mut entries = 0;
        for (bucket, contacts) in buckets.iter().enumerate() {
            for (local, contact) in contacts.iter().enumerate() {
                let found = edges
                    .get(contact.edge as usize)
                    .and_then(|e| e.weight.solver_manifolds().get(contact.manifold as usize))
                    .map(|manifold| manifold.data.graph_pos);
                let here = found.is_some_and(|pos| {
                    pos.is_some()
                        && pos.bucket() as usize == bucket
                        && pos.local() as usize == local
                });
                if !here {
                    return Err(format!(
                        "solver bucket {bucket} entry {local} names manifold {} of edge {}, which \
                         is not placed there ({} edges)",
                        contact.manifold,
                        contact.edge,
                        edges.len()
                    ));
                }
                entries += 1;
            }
        }
        if placed != entries {
            return Err(format!(
                "{placed} manifolds claim a solver place, and the buckets hold {entries}"
            ));
        }
        if self.solver_graph_epoch != islands.active_set_epoch
            || self.solver_graph_mb_epoch != multibody_joints.topology_epoch
        {
            return Ok(());
        }
        self.check_desired(islands, bodies, multibody_joints)
    }

    /// A graph the next step keeps must be what a rebuild would select: the solver reads the
    /// body ids it stores without looking them up.
    fn check_desired(
        &self,
        islands: &IslandManager,
        bodies: &RigidBodySet,
        multibody_joints: &MultibodyJointSet,
    ) -> Result<(), String> {
        // `rebuild_body_qualify_info`'s table, built here so that no cached state is touched.
        let size = islands
            .active_bodies()
            .map(|h| h.into_raw_parts().0 as usize + 1)
            .max()
            .unwrap_or(0);
        let mut info = vec![u64::MAX; size];
        for handle in islands.active_bodies() {
            if let Some(rb) = bodies.get(handle) {
                info[handle.into_raw_parts().0 as usize] =
                    ((rb.ids.active_set_id as u64) << 32) | rb.body_type.is_dynamic() as u64;
            }
        }
        let has_multibodies = multibody_joints.iter().next().is_some();
        let edges = &self.contact_graph.graph.edges;
        // Only read through: the walk takes the pointer the rebuild writes through.
        let edges_ptr = edges.as_ptr().cast_mut();
        for (edge, entry) in edges.iter().enumerate() {
            let hint = self.pair_solver_hints.get(edge).copied().unwrap_or(0);
            let selectable = hint & PAIR_HINT_DYN_BIT != 0 && hint & PAIR_HINT_COUNT_MASK != 0;
            let manifolds = entry.weight.solver_manifolds();
            if !selectable && manifolds.iter().all(|m| !m.data.graph_pos.is_some()) {
                continue;
            }
            let mut wrong = None;
            // SAFETY: `edge` is in range and the closure writes nothing.
            unsafe {
                Self::for_each_desired_manifold(
                    edges_ptr,
                    &info,
                    hint,
                    edge as u32,
                    has_multibodies,
                    multibody_joints,
                    |ordinal, desired| {
                        let data = &manifolds[ordinal as usize].data;
                        let matches = match desired {
                            Some((bucket, ids, color)) => {
                                data.graph_pos != GraphPos::NONE
                                    && data.graph_pos.bucket() == bucket
                                    && data.solver_body_ids == ids
                                    && data.solver_color == color
                            }
                            None => data.graph_pos == GraphPos::NONE,
                        };
                        if !matches {
                            wrong = Some((ordinal, data.solver_body_ids));
                        }
                    },
                );
            }
            if let Some((ordinal, ids)) = wrong {
                return Err(format!(
                    "manifold {ordinal} of contact edge {edge} holds solver bodies {ids:?} and a \
                     place the active set of {} does not give it",
                    islands.active_bodies().count()
                ));
            }
        }
        Ok(())
    }
}

/// The solver graph is rebuilt from the manifolds' bodies, and the colours are checked against the
/// colliders' parents. `None` reads as a fixed body, which nobody writes.
fn check_manifold_bodies(
    id: usize,
    pair: &ContactPair,
    colliders: &ColliderSet,
) -> Result<(), String> {
    let (Some(co1), Some(co2)) = (colliders.get(pair.collider1), colliders.get(pair.collider2))
    else {
        return Ok(());
    };
    let parents = [co1.parent(), co2.parent()];
    for manifold in pair.solver_manifolds() {
        let stored = [manifold.data.rigid_body1, manifold.data.rigid_body2];
        for (body, parent) in stored.into_iter().zip(parents) {
            if body.is_some() && body != parent {
                return Err(format!(
                    "contact pair {id} names body {:?}, and its collider's parent is {:?}",
                    body.map(|h| h.into_raw_parts()),
                    parent.map(|h| h.into_raw_parts()),
                ));
            }
        }
    }
    Ok(())
}

/// The pair's contact cache keeps places in `manifolds`, the list the next update rebuilds from:
/// the clusters are built beside it.
fn check_cache(id: usize, pair: &ContactPair, colliders: &ColliderSet) -> Result<(), String> {
    let Some(cache) = &pair.workspace else {
        return Ok(());
    };
    let shaped = [pair.collider1, pair.collider2].map(|handle| colliders.get(handle));
    // The next update drops the cache of a changed shape before reading it.
    if shaped
        .into_iter()
        .flatten()
        .any(|co| co.changes.contains(ColliderChanges::SHAPE))
    {
        return Ok(());
    }
    // Only a pair with one mesh reads the mesh cache: two meshes use the composite one.
    let mut meshes = shaped
        .into_iter()
        .flatten()
        .filter_map(|co| co.shape().as_trimesh());
    let mesh = match (meshes.next(), meshes.next()) {
        (Some(mesh), None) => Some(mesh),
        _ => None,
    };
    cache
        .check_snapshot(pair.manifolds.len(), mesh.map(|m| m.indices().len()))
        .map_err(|why| format!("the cache of contact pair {id} does not fit it: {why}"))
}

fn bad_pair(what: &str, id: usize, pair: [ColliderHandle; 2]) -> String {
    format!(
        "{what} edge {id} joins colliders {} and {}, which its ends do not hold",
        pair[0].into_raw_parts().0,
        pair[1].into_raw_parts().0
    )
}
