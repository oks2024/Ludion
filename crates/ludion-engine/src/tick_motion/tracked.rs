//! The poses [`PostProcess::motion_blur`](crate::components::PostProcess) compares, kept across
//! ticks: only what the write journal names, and its descendants, is posed again, so a still mesh
//! costs nothing.

use std::any::TypeId;
use std::collections::BTreeSet;

use ludion_core::ids::EntityId;
use ludion_core::math::glam::Vec3;
use ludion_ecs::{Parent, World};

use super::Moved;
use crate::components::{
    Camera, CameraOffset, Mesh, MeshGrid, ParentJoint, Static, Transform, Visibility,
};
use crate::entity_list::EntityList;
use crate::extract::{RenderPose, render_pose_with, socket_key};
use crate::hierarchy::{InheritMemo, SlotTable, WorldAffines, parent_of, resolve_visibility};

/// The journal key: these dirty bits are no one else's.
pub(crate) struct MotionWatch;

/// Everything a stored pose, a candidate or the camera is read from, `ParentJoint` rest joints
/// apart.
pub(super) fn watched() -> [TypeId; 7] {
    [
        TypeId::of::<Transform>(),
        TypeId::of::<Parent>(),
        TypeId::of::<Visibility>(),
        TypeId::of::<Mesh>(),
        TypeId::of::<MeshGrid>(),
        TypeId::of::<Camera>(),
        TypeId::of::<CameraOffset>(),
    ]
}

/// One live entity's place in the hierarchy, as last seen.
#[derive(Clone, Copy, Default)]
struct Node {
    /// Its live parent.
    parent: Option<EntityId>,
    /// How many of `links` start here.
    children: u32,
    /// The last expansion that reached it.
    seen: u32,
}

pub(crate) struct Tracked {
    /// Each mesh entity that can move, to the entity whose pose moves it and that pose.
    pub(crate) poses: SlotTable<(EntityId, RenderPose)>,
    /// The memo behind the poses, around the origin they are relative to. Kept: a new one costs as
    /// much as the highest slot it touches.
    affines: WorldAffines,
    /// The memo behind who is hidden, kept for the same reason.
    visibility: InheritMemo<Visibility>,
    nodes: SlotTable<Node>,
    /// `(parent, child)`, read by range to find descendants.
    links: BTreeSet<(EntityId, EntityId)>,
    /// Live entities whose `Parent` names no live one. A spawn can issue that id without the
    /// journal naming the child, so these are revisited until it does.
    waiting: BTreeSet<EntityId>,
    stamp: u32,
    /// Ids posed again since the last reset.
    #[cfg(test)]
    pub(crate) visited: usize,
}

impl Tracked {
    pub(super) fn new() -> Self {
        Self {
            poses: SlotTable::new(),
            affines: WorldAffines::new(),
            visibility: InheritMemo::new(),
            nodes: SlotTable::new(),
            links: BTreeSet::new(),
            waiting: BTreeSet::new(),
            stamp: 0,
            #[cfg(test)]
            visited: 0,
        }
    }

    /// The render origin every stored pose is relative to.
    pub(crate) fn origin(&self) -> Vec3 {
        self.affines.origin()
    }

    /// Whether some `Parent` may start to hold with nothing written.
    pub(super) fn awaits_parents(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Brings the table to the world as it is: poses again what was written, calling `moved` for
    /// each pose that differs from the stored one. A new `origin` rebuilds the whole table and
    /// calls nothing, since shifting a stored pose would round it.
    pub(super) fn update(&mut self, world: &mut World, origin: Vec3, moved: impl FnMut(Moved)) {
        let changed = self.changed(world);
        if origin == self.origin() {
            self.refresh(world, &changed, moved);
            return;
        }
        self.affines = WorldAffines::at(origin);
        // The batch below is the mesh carriers: a written ancestor without one is not in it.
        self.visibility = InheritMemo::new();
        self.poses.clear();
        let types = [TypeId::of::<Mesh>(), TypeId::of::<MeshGrid>()];
        let carriers: Vec<EntityId> = EntityList::of(world)
            .with_any(world, &types)
            .into_iter()
            .map(|(_, id)| id)
            .collect();
        self.refresh(world, &carriers, |_| {});
    }

    /// Every id whose pose or eligibility may differ from the table's, dead ones included.
    fn changed(&mut self, world: &mut World) -> Vec<EntityId> {
        let mut ids = world.drain_written::<MotionWatch>();
        // A rest joint comes from a resource, which the journal never sees.
        if world.component_count::<ParentJoint>() != 0 {
            ids.extend_from_slice(&EntityList::carriers::<ParentJoint>(world));
        }
        ids.extend(&self.waiting);
        // The dead go first, so a recycled slot's old link is gone before the new owner's.
        for &id in &ids {
            if !world.is_alive(id) {
                self.unlink(id);
                self.nodes.remove(id);
                self.waiting.remove(&id);
            }
        }
        for &id in &ids {
            if world.is_alive(id) {
                self.relink(world, id);
            }
        }
        self.expand(ids)
    }

    fn unlink(&mut self, id: EntityId) {
        let Some(mut node) = self.nodes.get(id) else {
            return;
        };
        let Some(old) = node.parent.take() else {
            return;
        };
        self.nodes.set(id, node);
        self.links.remove(&(old, id));
        if let Some(mut parent) = self.nodes.get(old) {
            parent.children -= 1;
            self.nodes.set(old, parent);
        }
    }

    /// Makes the links of the live entity `id` match its `Parent`.
    fn relink(&mut self, world: &World, id: EntityId) {
        let named = parent_of(world, id).map(|Parent(parent)| parent);
        let parent = named.filter(|&parent| world.is_alive(parent));
        if named.is_some() && parent.is_none() {
            self.waiting.insert(id);
        } else if !self.waiting.is_empty() {
            self.waiting.remove(&id);
        }
        if self.nodes.get(id).and_then(|node| node.parent) == parent {
            return;
        }
        self.unlink(id);
        let Some(parent) = parent else {
            return;
        };
        let mut node = self.nodes.get(id).unwrap_or_default();
        node.parent = Some(parent);
        self.nodes.set(id, node);
        let mut above = self.nodes.get(parent).unwrap_or_default();
        above.children += 1;
        self.nodes.set(parent, above);
        self.links.insert((parent, id));
    }

    /// `ids` and all their descendants, each live one with a `Node` once. One without may appear
    /// twice, harmlessly: its second visit finds the pose just stored.
    fn expand(&mut self, mut stack: Vec<EntityId>) -> Vec<EntityId> {
        self.stamp = self.stamp.wrapping_add(1);
        stack.reverse();
        let mut out = Vec::with_capacity(stack.len());
        while let Some(id) = stack.pop() {
            let (first, last) = (EntityId::new(0, 0), EntityId::new(u32::MAX, u32::MAX));
            // A dead id keeps no node: writing one would overwrite the slot's new owner.
            if let Some(mut node) = self.nodes.get(id) {
                if node.seen == self.stamp {
                    continue;
                }
                node.seen = self.stamp;
                self.nodes.set(id, node);
                if node.children > 0 {
                    let below = self.links.range((id, first)..=(id, last));
                    stack.extend(below.map(|&(_, child)| child));
                }
            }
            out.push(id);
        }
        out
    }

    /// Stores the pose of each of `ids` that can move and drops the others.
    fn refresh(&mut self, world: &World, ids: &[EntityId], mut moved: impl FnMut(Moved)) {
        // All before the first pose: one entity's fold memoizes its ancestors'.
        for &id in ids {
            self.affines.forget(id);
            self.visibility.forget(id);
        }
        #[cfg(test)]
        {
            self.visited += ids.len();
        }
        let sockets = world.component_count::<ParentJoint>() != 0;
        let hides = world.component_count::<Visibility>() != 0;
        let transforms = world.read_column::<Transform>();
        for &id in ids {
            let candidate = world.is_alive(id)
                && (world.has::<Mesh>(id) || world.has::<MeshGrid>(id))
                && !world.has::<Static>(id)
                && (!hides || resolve_visibility(&mut self.visibility, world, id).visible);
            if !candidate {
                self.poses.remove(id);
                continue;
            }
            let key = if sockets { socket_key(world, id) } else { id };
            let now = render_pose_with(&transforms, world, &mut self.affines, key);
            if let Some((was, prev)) = self.poses.get(id)
                && was == key
                && now != prev
            {
                moved(Moved { id, key, prev, now });
            }
            self.poses.set(id, (key, now));
        }
    }
}
