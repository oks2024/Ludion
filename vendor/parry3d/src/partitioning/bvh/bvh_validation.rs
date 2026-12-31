use crate::partitioning::bvh::bvh_tree::{BvhNode, BvhNodeIndex};
use crate::partitioning::Bvh;
use crate::utils::hashset::HashSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;

/// The deepest tree a snapshot may hold: refit and traversal recurse, one frame a level, on a
/// worker's 2 MB stack. A level takes about 130 bytes optimized and 400 unoptimized, so this is a
/// fifth of the stack at worst, and some forty times the depth of a tree of 10,000 leaves.
const MAX_SNAPSHOT_DEPTH: u32 = 1024;

impl Bvh {
    /// Counts the number of leaves that can be reached from the node at index `id`.
    ///
    /// This is mostly a utility for debugging.
    pub fn reachable_leaf_count(&self, id: u32) -> u32 {
        if self.nodes.is_empty() {
            0
        } else if self.nodes[0].right.leaf_count() == 0 {
            (id == 0) as u32
        } else {
            let node = &self.nodes[id as usize];
            let left_count = if node.left.is_leaf() {
                1
            } else {
                self.reachable_leaf_count(node.left.children)
            };
            let right_count = if node.right.is_leaf() {
                1
            } else {
                self.reachable_leaf_count(node.right.children)
            };
            left_count + right_count
        }
    }

    /// Counts the number of leaves of `self`, starting with the subtree indexed at
    /// `id`, that are marked as changed.
    ///
    /// This mostly a utility for debugging.
    pub fn changed_leaf_count(&self, id: u32) -> u32 {
        if self.nodes.is_empty() {
            0
        } else if self.nodes[0].right.leaf_count() == 0 {
            (id == 0 && self.nodes[0].left.data.is_changed()) as u32
        } else {
            let node = &self.nodes[id as usize];
            let left_count = if node.left.is_leaf() {
                node.left.is_changed() as u32
            } else {
                self.changed_leaf_count(node.left.children)
            };
            let right_count = if node.right.is_leaf() {
                node.right.is_changed() as u32
            } else {
                self.changed_leaf_count(node.right.children)
            };
            left_count + right_count
        }
    }

    /// The leaves are exactly the ids below `count`, for a tree that indexes a shape's `count`
    /// triangles or parts. After [`check_snapshot`](Self::check_snapshot).
    pub(crate) fn check_leaf_ids(&self, count: usize) -> Result<(), String> {
        // The leaf map holds `len` distinct ids, so when it has no slot at or past `count` they are
        // the ids below it; a longer map (slots left by removals) is looked through.
        let map = &self.leaf_node_indices;
        if map.len() == count && (map.slots() <= count || (0..count).all(|id| map.contains_key(id)))
        {
            return Ok(());
        }
        Err(format!(
            "its tree holds {} leaves that are not the {count} it indexes",
            map.len()
        ))
    }

    /// Checks what stepping and querying a tree rely on without testing it, for a tree read from
    /// bytes. `Err` names the bad value and its bound.
    ///
    /// Change flags and whether a parent encloses its children are not checked: both are
    /// legitimately stale between steps.
    ///
    /// ```
    /// use parry3d::partitioning::Bvh;
    ///
    /// assert!(Bvh::new().check_snapshot().is_ok());
    /// ```
    pub fn check_snapshot(&self) -> Result<(), String> {
        if !self.leaf_node_indices.len_matches_contents() {
            return Err(format!(
                "the tree's leaf map counts {} leaves it does not hold",
                self.leaf_node_indices.len()
            ));
        }
        let nodes = self.nodes.len();
        let leaves = self.leaf_node_indices.len();
        if nodes == 0 {
            return match leaves {
                0 => Ok(()),
                _ => Err(format!("an empty tree maps {leaves} leaves")),
            };
        }
        if self.parents.len() < nodes {
            return Err(format!(
                "the tree has {} parent links for {nodes} nodes",
                self.parents.len()
            ));
        }
        let mut visited = vec![false; nodes];
        visited[0] = true;
        let mut reached = 0;
        let mut stack = vec![(0usize, 1u32)];
        let single_leaf = self.nodes[0].right.leaf_count() == 0;
        if single_leaf && (nodes != 1 || !self.nodes[0].left.is_leaf()) {
            return Err(format!(
                "a tree with one leaf has {nodes} nodes and a root side of {} leaves",
                self.nodes[0].left.leaf_count()
            ));
        }
        while let Some((id, depth)) = stack.pop() {
            let wide = &self.nodes[id];
            let sides: [(&BvhNode, BvhNodeIndex); 2] = [
                (&wide.left, BvhNodeIndex::left(id as u32)),
                (&wide.right, BvhNodeIndex::right(id as u32)),
            ];
            let count = if single_leaf { 1 } else { 2 };
            for (side, here) in sides.into_iter().take(count) {
                if side.is_leaf() {
                    let leaf = side.children;
                    if self.leaf_node_indices.get(leaf as usize) != Some(&here) {
                        return Err(format!(
                            "tree node {id} holds leaf {leaf}, which the leaf map does not place there"
                        ));
                    }
                    reached += 1;
                    continue;
                }
                let child = side.children as usize;
                if child >= nodes {
                    return Err(format!(
                        "tree node {id} names child {child}, and there are {nodes} nodes"
                    ));
                }
                if core::mem::replace(&mut visited[child], true) {
                    return Err(format!("tree node {child} is reached twice"));
                }
                if self.parents[child] != here {
                    return Err(format!(
                        "tree node {child} does not name node {id} as its parent"
                    ));
                }
                let below = &self.nodes[child];
                let sum = below
                    .left
                    .leaf_count()
                    .checked_add(below.right.leaf_count());
                if sum != Some(side.leaf_count())
                    || below.left.leaf_count() == 0
                    || below.right.leaf_count() == 0
                {
                    return Err(format!(
                        "tree node {id} counts {} leaves below node {child}, which holds {} and {}",
                        side.leaf_count(),
                        below.left.leaf_count(),
                        below.right.leaf_count()
                    ));
                }
                if depth >= MAX_SNAPSHOT_DEPTH {
                    return Err(format!("the tree is deeper than {MAX_SNAPSHOT_DEPTH}"));
                }
                stack.push((child, depth + 1));
            }
        }
        if reached != leaves {
            return Err(format!(
                "the tree reaches {reached} leaves and maps {leaves}"
            ));
        }
        let mut free = vec![false; nodes];
        for &slot in &self.free_wide_nodes {
            let slot = slot as usize;
            if slot >= nodes {
                return Err(format!(
                    "the tree frees node {slot}, and there are {nodes} nodes"
                ));
            }
            if visited[slot] || core::mem::replace(&mut free[slot], true) {
                return Err(format!(
                    "the tree frees node {slot}, which is in use or freed twice"
                ));
            }
        }
        Ok(())
    }

    /// Panics if the tree isn’t well-formed.
    ///
    /// The tree is well-formed if it is topologically correct (internal indices are all valid) and
    /// geometrically correct (node metadata of a parent bound the ones of the children).
    ///
    /// Returns the calculated leaf count.
    pub fn assert_well_formed(&self) {
        if self.is_empty() {
            return;
        } else if self.nodes[0].right.leaf_count() == 0 {
            assert_eq!(self.nodes[0].leaf_count(), 1);
            assert!(self.nodes[0].left.is_leaf());
            return;
        }

        let mut loop_detection = HashSet::default();
        let _ = self.assert_well_formed_recurse(0, &mut loop_detection);
    }

    fn assert_well_formed_recurse(&self, node_id: u32, loop_detection: &mut HashSet<u32>) -> u32 {
        let node = &self.nodes[node_id as usize];

        if !loop_detection.insert(node_id) {
            panic!("Detected loop. Node {} visited twice.", node_id);
        }

        let left_count = if node.left.is_leaf() {
            let leaf_data = self.leaf_node_indices[node.left.children as usize];
            assert_eq!(leaf_data, BvhNodeIndex::left(node_id));
            1
        } else {
            let calculated_leaf_count =
                self.assert_well_formed_recurse(node.left.children, loop_detection);
            let child = &self.nodes[node.left.children as usize];
            assert_eq!(
                self.parents[node.left.children as usize],
                BvhNodeIndex::left(node_id)
            );
            assert_eq!(
                child.right.is_changed() || child.left.is_changed(),
                node.left.is_changed()
            );
            assert!(node.left.contains(&child.left));
            assert!(node.left.contains(&child.right));
            assert_eq!(
                node.left.leaf_count(),
                child.left.leaf_count() + child.right.leaf_count()
            );
            assert_eq!(node.left.leaf_count(), calculated_leaf_count);
            calculated_leaf_count
        };

        let right_count = if node.right.is_leaf() {
            let leaf_data = self.leaf_node_indices[node.right.children as usize];
            assert_eq!(leaf_data, BvhNodeIndex::right(node_id));
            1
        } else {
            let calculated_leaf_count =
                self.assert_well_formed_recurse(node.right.children, loop_detection);
            let child = &self.nodes[node.right.children as usize];
            assert_eq!(
                self.parents[node.right.children as usize],
                BvhNodeIndex::right(node_id)
            );
            assert_eq!(
                child.right.is_changed() || child.left.is_changed(),
                node.right.is_changed()
            );
            assert!(node.right.contains(&child.left));
            assert!(node.right.contains(&child.right));
            assert_eq!(
                node.right.leaf_count(),
                child.left.leaf_count() + child.right.leaf_count()
            );
            assert_eq!(calculated_leaf_count, node.right.leaf_count());
            calculated_leaf_count
        };

        left_count + right_count
    }

    /// Similar to [`Self::assert_well_formed`] but doesn’t check the geometry (i.e. it won’t
    /// check that parent AABBs enclose child AABBs).
    ///
    /// This can be useful for checking intermediate states of the tree after topological changes
    /// but before refitting.
    pub fn assert_well_formed_topology_only(&self) {
        let _ = self.assert_well_formed_topology_only_recurse(0);
    }

    fn assert_well_formed_topology_only_recurse(&self, node_id: u32) -> u32 {
        let node = &self.nodes[node_id as usize];

        let left_count = if node.left.is_leaf() {
            assert!(self
                .leaf_node_indices
                .contains_key(node.left.children as usize));
            1
        } else {
            let calculated_leaf_count =
                self.assert_well_formed_topology_only_recurse(node.left.children);
            let child = &self.nodes[node.left.children as usize];
            assert_eq!(
                self.parents[node.left.children as usize],
                BvhNodeIndex::left(node_id)
            );
            assert_eq!(
                node.left.leaf_count(),
                child.left.leaf_count() + child.right.leaf_count()
            );
            assert_eq!(node.left.leaf_count(), calculated_leaf_count);
            calculated_leaf_count
        };

        let right_count = if node.right.is_leaf() {
            assert!(self
                .leaf_node_indices
                .contains_key(node.right.children as usize));
            1
        } else {
            let calculated_leaf_count =
                self.assert_well_formed_topology_only_recurse(node.right.children);
            let child = &self.nodes[node.right.children as usize];
            assert_eq!(
                self.parents[node.right.children as usize],
                BvhNodeIndex::right(node_id)
            );
            assert_eq!(
                node.right.leaf_count(),
                child.left.leaf_count() + child.right.leaf_count()
            );
            assert_eq!(calculated_leaf_count, node.right.leaf_count());
            calculated_leaf_count
        };

        left_count + right_count
    }

    /// Panics if the nodes of `self` are not stored in depth-first order on its internal storage.
    ///
    /// Depth-first ordering of `self`’s internals are guaranteed by [`Self::refit`].
    pub fn assert_is_depth_first(&self) {
        if self.is_empty() || self.nodes[0].right.leaf_count() == 0 {
            // Trivially correct and avoids special-cases afterward.
            return;
        }

        let mut stack = alloc::vec![0];
        let mut loop_id = 0;
        while let Some(id) = stack.pop() {
            assert_eq!(loop_id, id);
            loop_id += 1;
            let node = &self.nodes[id as usize];

            if !node.right.is_leaf() {
                stack.push(node.right.children);
            }

            if !node.left.is_leaf() {
                stack.push(node.left.children);
            }
        }
    }
}
