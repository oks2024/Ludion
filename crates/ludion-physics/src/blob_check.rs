//! What a decoded physics blob must hold before a world is built from it: a damaged one is
//! refused here rather than crashing, hanging or exhausting memory in a later step. Only what a
//! later step relies on without testing it is checked: a blob a live world wrote is never
//! refused, and a possible but wrong value loads. So does a NaN or an infinity in a pose, a
//! velocity, a box or the tree: the step contains it.

use crate::joints::JointEntry;
use crate::world::BodyEntry;
use rapier3d::dynamics::{IntegrationParameters, MultibodyJointSet};
use rapier3d::parry::shape::{Shape, TypedShape};
use rapier3d::pipeline::PhysicsWorld as RapierWorld;

/// `Err` says what is wrong: the list, the bad value and its bound.
pub(crate) fn check(
    rapier: &RapierWorld,
    table: &[BodyEntry],
    joints: &[JointEntry],
    last_step_dt: f32,
) -> Result<(), String> {
    rapier.check_snapshot()?;
    check_tunables(rapier)?;
    check_table(rapier, table, joints)?;
    check_shapes(rapier, table)?;
    if !(last_step_dt.is_finite() && last_step_dt >= 0.0) {
        return Err(format!(
            "the last step's length is {last_step_dt} s, not zero or more"
        ));
    }
    Ok(())
}

/// The settings this crate never changes: a damaged one can loop for hours.
fn check_tunables(rapier: &RapierWorld) -> Result<(), String> {
    let stored = &rapier.integration_parameters;
    // The three this crate writes, each tick or at every restore.
    let expected = IntegrationParameters {
        dt: stored.dt,
        num_solver_iterations: stored.num_solver_iterations,
        num_internal_stabilization_iterations: stored.num_internal_stabilization_iterations,
        ..IntegrationParameters::default()
    };
    // `dt` is overwritten before any step, and a NaN there would not equal itself.
    let expected = IntegrationParameters {
        dt: 0.0,
        ..expected
    };
    let found = IntegrationParameters { dt: 0.0, ..*stored };
    if found != expected {
        return Err(format!(
            "the integration parameters are {found:?}, not the {expected:?} this engine runs with"
        ));
    }
    for (handle, body) in rapier.bodies.iter() {
        let extra = body.additional_solver_iterations();
        if extra != 0 {
            return Err(format!(
                "body {} asks for {extra} extra solver iterations, and none does",
                handle.into_raw_parts().0
            ));
        }
    }
    for (handle, collider) in rapier.colliders.iter() {
        let skin = collider.contact_skin();
        if skin != 0.0 {
            return Err(format!(
                "collider {} has a contact skin of {skin}, and none has one",
                handle.into_raw_parts().0
            ));
        }
    }
    for (handle, joint) in rapier.impulse_joints.iter() {
        let coupled = joint.data.coupled_axes;
        if !coupled.is_empty() {
            return Err(format!(
                "joint {} couples the axes {coupled:?}, and no joint couples any",
                handle.into_raw_parts().0
            ));
        }
    }
    let empty = bincode::serialize(&MultibodyJointSet::new()).map_err(|why| why.to_string())?;
    if bincode::serialize(&rapier.multibody_joints).map_err(|why| why.to_string())? != empty {
        return Err("the multibody joint set is not empty, and this engine adds none".to_string());
    }
    Ok(())
}

fn check_table(
    rapier: &RapierWorld,
    table: &[BodyEntry],
    joints: &[JointEntry],
) -> Result<(), String> {
    let mut entities: Vec<_> = table
        .iter()
        .enumerate()
        .map(|(row, e)| (e.entity, row))
        .collect();
    entities.sort_unstable();
    if let Some(twice) = entities.windows(2).find(|w| w[0].0 == w[1].0) {
        let (entity, row) = twice[1];
        return Err(format!(
            "table row {row} lists entity {entity} a second time"
        ));
    }
    for (row, entry) in table.iter().enumerate() {
        let (body, _) = entry.body.into_raw_parts();
        let (collider, _) = entry.collider.into_raw_parts();
        let parent = rapier
            .colliders
            .get(entry.collider)
            .and_then(|c| c.parent());
        if rapier.bodies.get(entry.body).is_none() || parent != Some(entry.body) {
            return Err(format!(
                "table row {row} pairs body {body} with collider {collider}, and there is no such \
                 pair ({} bodies, {} colliders)",
                rapier.bodies.len(),
                rapier.colliders.len()
            ));
        }
    }
    for (row, entry) in joints.iter().enumerate() {
        if let Some(handle) = entry.handle
            && rapier.impulse_joints.get(handle).is_none()
        {
            return Err(format!(
                "joint row {row} names joint {}, and there are {} joints",
                handle.into_raw_parts().0,
                rapier.impulse_joints.len()
            ));
        }
    }
    Ok(())
}

/// The insides of every collider's shape. This crate builds balls, cuboids, capsules, cylinders,
/// convex hulls, compounds of those, triangle meshes and heightfields, and accepts no other kind.
fn check_shapes(rapier: &RapierWorld, table: &[BodyEntry]) -> Result<(), String> {
    for (handle, collider) in rapier.colliders.iter() {
        // Searched only for a refusal's message.
        let owner = || match table.iter().find(|e| e.collider == handle) {
            Some(entry) => format!("entity {}", entry.entity),
            None => format!("collider {}", handle.into_raw_parts().0),
        };
        match collider.shape().as_typed_shape() {
            TypedShape::Compound(compound) => {
                compound
                    .check_snapshot()
                    .map_err(|why| format!("the compound of {}: {why}", owner()))?;
                for (number, (_, part)) in compound.shapes().iter().enumerate() {
                    check_convex(part.as_ref()).map_err(|why| {
                        format!("part {number} of the compound of {}: {why}", owner())
                    })?;
                }
            }
            TypedShape::TriMesh(mesh) => mesh
                .check_snapshot()
                .map_err(|why| format!("the mesh of {}: {why}", owner()))?,
            TypedShape::HeightField(field) => field
                .check_snapshot()
                .map_err(|why| format!("the heightfield of {}: {why}", owner()))?,
            _ => {
                check_convex(collider.shape())
                    .map_err(|why| format!("the shape of {}: {why}", owner()))?;
            }
        }
    }
    Ok(())
}

/// A shape that holds no other: what a collider or a compound part may be.
fn check_convex(shape: &dyn Shape) -> Result<(), String> {
    match shape.as_typed_shape() {
        TypedShape::Ball(_)
        | TypedShape::Cuboid(_)
        | TypedShape::Capsule(_)
        | TypedShape::Cylinder(_) => Ok(()),
        TypedShape::ConvexPolyhedron(hull) => hull.check_snapshot(),
        _ => Err(format!(
            "it is a {:?}, which this engine does not build here",
            shape.shape_type()
        )),
    }
}

#[cfg(test)]
mod tests {
    use ludion_core::ids::EntityId;
    use ludion_core::time::{FrameIndex, TickRate};
    use ludion_ecs::{Schedule, SystemCtx, World};
    use ludion_spatial::{
        Body, Collider, CompoundPart, Joint, JointKind, NoParent, RigidBody, Shape, Velocity,
    };
    use rapier3d::dynamics::{FixedJointBuilder, ImpulseJointHandle, JointAxesMask};
    use rapier3d::geometry::ColliderHandle;
    use rapier3d::math::Pose as Pose3;
    use rapier3d::math::Vector;
    use rapier3d::parry::bounding_volume::Aabb;
    use rapier3d::parry::partitioning::{Bvh, BvhBuildStrategy};
    use rapier3d::parry::shape::{SharedShape, TriMeshFlags};
    use schemars::JsonSchema;
    use serde::de::DeserializeOwned;
    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};

    use crate::meshes::{ColliderMeshes, TriangleMesh};
    use crate::pose::PhysicsPose;
    use crate::systems::{PhysicsSpace, install};
    use crate::world::{PhysicsError, PhysicsWorld};

    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Pose {
        translation: [f32; 3],
        rotation: [f32; 4],
    }

    impl PhysicsPose for Pose {
        fn translation(&self) -> [f32; 3] {
            self.translation
        }
        fn set_translation(&mut self, translation: [f32; 3]) {
            self.translation = translation;
        }
        fn rotation_quat(&self) -> [f32; 4] {
            self.rotation
        }
        fn set_rotation_quat(&mut self, rotation: [f32; 4]) {
            self.rotation = rotation;
        }
    }

    fn spawn(
        world: &mut World,
        at: [f32; 3],
        half: [f32; 3],
        body: Body,
    ) -> ludion_core::ids::EntityId {
        let entity = world.spawn();
        let pose = Pose {
            translation: at,
            rotation: [0.0, 0.0, 0.0, 1.0],
        };
        world.insert(entity, pose).unwrap();
        let collider = Collider {
            shape: Shape::Box { half_extents: half },
            body,
            layer: None,
            sensor: false,
        };
        world.insert(entity, collider).unwrap();
        world.insert(entity, Velocity::default()).unwrap();
        entity
    }

    /// A floor, two joined boxes stacked on it, a third apart (a second island), a sensor, and a
    /// box removed again (so the free lists hold something). Entities and bodies are in this order.
    fn healthy() -> PhysicsWorld {
        let mut world = World::new();
        let rigid = || Body::Rigid(RigidBody::default());
        let cube = [0.5; 3];
        spawn(
            &mut world,
            [0.0, -0.5, 0.0],
            [20.0, 0.5, 20.0],
            Body::new_static(),
        );
        let a = spawn(&mut world, [0.0, 0.5, 0.0], cube, rigid());
        let b = spawn(&mut world, [0.0, 1.5, 0.0], cube, rigid());
        spawn(&mut world, [8.0, 0.5, 0.0], cube, rigid());
        let zone = spawn(&mut world, [0.0, 1.0, 0.0], cube, Body::new_static());
        world.get_mut::<Collider>(zone).unwrap().unwrap().sensor = true;
        let gone = spawn(&mut world, [-8.0, 0.5, 0.0], cube, rigid());
        let joint = Joint {
            a,
            b,
            kind: JointKind::Fixed {},
            anchor: [0.0, 0.5, 0.0],
            break_impulse: None,
            collide: true,
            zero: None,
        };
        world.insert(b, joint).unwrap();
        let mut schedule = Schedule::new();
        install::<Pose, NoParent>(&mut schedule, PhysicsSpace::Free);
        for frame in 0..20 {
            if frame == 10 {
                world.despawn(gone).unwrap();
            }
            schedule.run(
                &mut world,
                &SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT),
            );
        }
        world.remove_resource::<PhysicsWorld>().unwrap()
    }

    /// Damages a healthy world and returns what loading its bytes says.
    fn refused(damage: impl FnOnce(&mut PhysicsWorld)) -> String {
        let mut world = healthy();
        damage(&mut world);
        let bytes = world.to_bytes().unwrap();
        match PhysicsWorld::from_bytes(&bytes, TickRate::DEFAULT) {
            Err(PhysicsError::Damaged(why)) => why,
            Err(other) => panic!("refused as {other}"),
            Ok(_) => panic!("accepted"),
        }
    }

    #[track_caller]
    fn expect(why: String, phrase: &str) {
        assert!(why.contains(phrase), "`{why}` lacks `{phrase}`");
    }

    /// Edits the private fields of a solver object through its serialized form. The colour masks
    /// are wider than a JSON number here, so they pass round the edit as text.
    fn edit<T: Serialize + DeserializeOwned>(object: &mut T, change: impl FnOnce(&mut Value)) {
        let text = serde_json::to_string(object).unwrap();
        let key = "\"body_solver_color_masks\":[";
        let (text, masks) = match text.find(key) {
            Some(at) => {
                let start = at + key.len();
                let end = start + text[start..].find(']').unwrap();
                let masks = text[start..end].to_string();
                (format!("{}{}", &text[..start], &text[end..]), masks)
            }
            None => (text, String::new()),
        };
        let mut value: Value = serde_json::from_str(&text).unwrap();
        change(&mut value);
        let text = value.to_string().replace(key, &format!("{key}{masks}"));
        *object = serde_json::from_str(&text).unwrap();
    }

    fn slot(world: &PhysicsWorld, row: usize) -> (usize, usize) {
        let entry = &world.table[row];
        (
            entry.body.into_raw_parts().0 as usize,
            entry.collider.into_raw_parts().0 as usize,
        )
    }

    fn handle(index: usize) -> Value {
        json!({"index": index, "generation": 0})
    }

    fn body(bodies: &mut Value, at: usize) -> &mut Value {
        &mut bodies["bodies"]["items"][at]["Occupied"]["value"]
    }

    fn end() -> u32 {
        u32::MAX
    }

    /// The first contact pair with solver contacts between two moving bodies, and its edge.
    fn pair_of(narrow: &mut Value, bodies: usize) -> (usize, &mut Value) {
        let edges = narrow["contact_graph"]["graph"]["edges"]
            .as_array_mut()
            .unwrap();
        edges
            .iter_mut()
            .enumerate()
            .map(|(id, edge)| (id, &mut edge["weight"]))
            .find(|(_, pair)| {
                let moving = pair["solver_color_bodies"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|b| b.as_u64() != Some(u64::from(u32::MAX)))
                    .count();
                moving == bodies && pair["solver_color"].as_u64() < Some(128)
            })
            .expect("such a pair")
    }

    #[test]
    fn a_healthy_world_loads_and_the_edit_alone_changes_nothing() {
        let mut world = healthy();
        let before = world.to_bytes().unwrap();
        edit(&mut world.rapier.narrow_phase, |_| {});
        edit(&mut world.rapier.islands, |_| {});
        assert!(PhysicsWorld::from_bytes(&before, TickRate::DEFAULT).is_ok());
        let after = world.to_bytes().unwrap();
        assert!(PhysicsWorld::from_bytes(&after, TickRate::DEFAULT).is_ok());
    }

    #[test]
    fn an_arena_with_a_false_count_or_free_list_is_refused() {
        let why = refused(|w| edit(&mut w.rapier.bodies, |v| v["bodies"]["len"] = json!(99)));
        expect(why, "the body arena counts 99 entries and holds 5");
        let why = refused(|w| {
            let (b, _) = slot(w, 1);
            edit(&mut w.rapier.bodies, |v| {
                v["bodies"]["free_list_head"] = json!(b)
            });
        });
        expect(why, "which is in use");
        let why = refused(|w| {
            edit(&mut w.rapier.colliders, |v| {
                v["colliders"]["free_list_head"] = json!(1000);
            });
        });
        expect(why, "names slot 1000, and there are");
        let why = refused(|w| {
            edit(&mut w.rapier.bodies, |v| {
                let head = v["bodies"]["free_list_head"].as_u64().unwrap() as usize;
                v["bodies"]["items"][head] = json!({"Free": {"next_free": head}});
            });
        });
        expect(why, "twice");
    }

    #[test]
    fn a_flag_or_list_the_sets_disagree_on_is_refused() {
        let why = refused(|w| {
            let (a, _) = slot(w, 1);
            edit(&mut w.rapier.bodies, |v| {
                body(v, a)["changes"] = json!("IN_MODIFIED_SET");
            });
        });
        expect(why, "is flagged modified and is not in the modified list");
        let why = refused(|w| {
            let ((a, _), (_, floor)) = (slot(w, 1), slot(w, 0));
            edit(&mut w.rapier.bodies, |v| {
                body(v, a)["colliders"][0] = handle(floor)
            });
        });
        expect(why, "which does not name it as its parent");
        let why = refused(|w| {
            let (a, co) = slot(w, 1);
            edit(&mut w.rapier.bodies, |v| {
                body(v, a)["colliders"] = json!([handle(co), handle(co)]);
            });
        });
        expect(why, "twice");
        let why = refused(|w| {
            let (a, _) = slot(w, 1);
            edit(&mut w.rapier.bodies, |v| {
                body(v, a)["colliders"] = json!([])
            });
        });
        expect(why, "names a parent body that does not list it");
        let why = refused(|w| {
            let (_, co) = slot(w, 1);
            edit(&mut w.rapier.colliders, |v| {
                v["removed_colliders"] = json!([handle(co)]);
            });
        });
        expect(why, "is listed as removed and is live");
    }

    /// The first side of a tree node that is (`leaf`) or is not a leaf: node, side.
    fn side(tree: &Value, leaf: bool) -> (usize, &'static str) {
        let nodes = tree["nodes"].as_array().unwrap();
        nodes
            .iter()
            .enumerate()
            .flat_map(|(id, node)| ["left", "right"].map(|s| (id, s, node)))
            .find(|(_, s, node)| {
                let count = node[s]["data"].as_u64().unwrap() & 0x3fff_ffff;
                (count == 1) == leaf && count != 0
            })
            .map(|(id, s, _)| (id, s))
            .expect("such a side")
    }

    fn tree(damage: impl FnOnce(&mut Value)) -> String {
        refused(|w| edit(&mut w.rapier.broad_phase, |v| damage(&mut v["tree"])))
    }

    #[test]
    fn a_tree_that_does_not_hang_together_is_refused() {
        expect(
            tree(|t| t["leaf_node_indices"]["n"] = json!(99)),
            "the tree's leaf map counts 99 leaves",
        );
        expect(tree(|t| t["nodes"] = json!([])), "an empty tree maps");
        expect(
            tree(|t| t["nodes"][0]["right"]["data"] = json!(0)),
            "a tree with one leaf has",
        );
        expect(tree(|t| t["parents"] = json!([0])), "parent links for");
        expect(
            tree(|t| {
                let (id, s) = side(t, false);
                t["nodes"][id][s]["children"] = json!(1000);
            }),
            "names child 1000, and there are",
        );
        expect(
            tree(|t| {
                let (id, s) = side(t, false);
                t["nodes"][id][s]["children"] = json!(0);
            }),
            "is reached twice",
        );
        expect(
            tree(|t| {
                let (id, s) = side(t, false);
                let child = t["nodes"][id][s]["children"].as_u64().unwrap() as usize;
                t["parents"][child] = json!(999);
            }),
            "as its parent",
        );
        expect(
            tree(|t| {
                let (id, s) = side(t, true);
                t["nodes"][id][s]["children"] = json!(1000);
            }),
            "holds leaf 1000, which the leaf map does not place there",
        );
        expect(
            tree(|t| {
                let (id, s) = side(t, false);
                let data = t["nodes"][id][s]["data"].as_u64().unwrap();
                t["nodes"][id][s]["data"] = json!(data + 1);
            }),
            "leaves below node",
        );
        expect(
            tree(|t| t["free_wide_nodes"] = json!([1000])),
            "frees node 1000, and there are",
        );
        expect(
            tree(|t| t["free_wide_nodes"] = json!([0])),
            "which is in use or freed twice",
        );
    }

    fn contacts(damage: impl FnOnce(&mut Value)) -> String {
        refused(|w| edit(&mut w.rapier.narrow_phase, damage))
    }

    #[test]
    fn a_graph_with_broken_links_is_refused() {
        let graph = |damage: fn(&mut Value)| contacts(|v| damage(&mut v["contact_graph"]["graph"]));
        expect(
            graph(|g| g["edges"][0]["node"][0] = json!(1000)),
            "names node 1000, and there are",
        );
        expect(
            graph(|g| g["nodes"][0]["next"][0] = json!(1000)),
            "chain names edge 1000, and there are",
        );
        expect(
            graph(|g| g["edges"][0]["prev"][0] = json!(1000)),
            "is out of place in the chain",
        );
        expect(
            graph(|g| {
                for node in g["nodes"].as_array_mut().unwrap() {
                    node["next"][0] = json!(end());
                }
            }),
            "graph chains 0 of its",
        );
        expect(
            graph(|g| g["nodes"][0]["weight"] = handle(1000)),
            "whose entry does not name it",
        );
        expect(
            contacts(|v| {
                let entries = v["graph_indices"]["data"].as_array_mut().unwrap();
                let unused = entries
                    .iter_mut()
                    .find(|e| e[1]["contact_graph_index"].as_u64() == Some(u64::from(end())))
                    .expect("a collider with no contact");
                unused[1]["contact_graph_index"] = json!(0);
            }),
            "which does not hold it",
        );
        expect(
            contacts(|v| {
                v["contact_graph"]["graph"]["edges"][0]["weight"]["collider1"] = handle(1000);
            }),
            "which its ends do not hold",
        );
    }

    fn joints(damage: impl FnOnce(&mut Value)) -> String {
        refused(|w| edit(&mut w.rapier.impulse_joints, damage))
    }

    #[test]
    fn a_joint_set_that_disagrees_with_itself_is_refused() {
        expect(
            joints(|v| {
                v["joint_ids"]["items"][0] = json!({"Free": {"next_free": null}});
                v["joint_ids"]["len"] = json!(0);
            }),
            "there are 0 joint handles and 1 joint edges",
        );
        expect(
            joints(|v| v["joint_ids"]["items"][0]["Occupied"]["value"] = json!(5)),
            "names edge 5, which does not hold it",
        );
        expect(
            joints(|v| v["joint_graph"]["graph"]["edges"][0]["weight"]["body1"] = handle(1000)),
            "which its ends do not hold",
        );
    }

    fn islands(damage: impl FnOnce(&mut Value)) -> String {
        refused(|w| edit(&mut w.rapier.islands, damage))
    }

    #[test]
    fn an_active_set_that_disagrees_with_the_bodies_is_refused() {
        expect(
            islands(|v| v["awake_island"] = json!(9)),
            "the awake island is 9",
        );
        expect(
            islands(|v| v["islands"]["v"][0]["bodies"][0] = handle(1000)),
            "which the body does not record",
        );
        expect(
            islands(|v| {
                v["islands"]["v"][0]["bodies"].as_array_mut().unwrap().pop();
            }),
            "which does not hold it",
        );
        expect(
            islands(|v| v["islands"]["n"] = json!(5)),
            "the island table counts 5 islands",
        );
        expect(
            islands(|v| v["free_islands"] = json!([50])),
            "free island id 50 is not below",
        );
        expect(
            islands(|v| v["free_islands"] = json!([0])),
            "is in use or listed twice",
        );
        expect(
            islands(|v| {
                let table = v["islands"]["v"].as_array_mut().unwrap();
                let island = table[0].take();
                table.resize(8, Value::Null);
                table[7] = island;
            }),
            "island id 7 is not below",
        );
    }

    fn persistent(damage: impl FnOnce(&mut Value)) -> String {
        islands(|v| damage(&mut v["persistent"]))
    }

    /// The persistent island that holds the two joined boxes.
    fn stack(persistent: &Value) -> usize {
        let table = persistent["islands"]["v"].as_array().unwrap();
        table
            .iter()
            .position(|i| i["joint_links"].as_array().is_some_and(|l| !l.is_empty()))
            .unwrap()
    }

    #[test]
    fn persistent_islands_that_disagree_are_refused() {
        expect(
            persistent(|p| p["contact_link_locs"] = json!(vec![[end(), end()]; 500])),
            "there are 500 contact link places and",
        );
        let in_stack = |damage: fn(&mut Value)| {
            persistent(|p| {
                let id = stack(p);
                damage(&mut p["islands"]["v"][id]);
            })
        };
        expect(
            in_stack(|i| i["bodies"][0] = handle(1000)),
            "names body 1000",
        );
        expect(
            in_stack(|i| {
                let bodies = i["bodies"].as_array_mut().unwrap();
                bodies.swap(0, 1);
            }),
            "which the body does not record",
        );
        expect(in_stack(|i| i["sleeping"] = json!(true)), "sleeps and body");
        expect(
            in_stack(|i| i["contact_links"][0]["edge_id"] = json!(1000)),
            "links contact edge 1000, which is not placed there",
        );
        expect(
            in_stack(|i| {
                i["contact_links"].as_array_mut().unwrap().pop();
            }),
            "the link tables place",
        );
        expect(
            in_stack(|i| {
                i["bodies"].as_array_mut().unwrap().pop();
            }),
            "records persistent island",
        );
        expect(
            persistent(|p| p["joint_link_locs"][0][1] = json!([0, 9])),
            "a joint link at place 0 that is not placed there",
        );
        for (list, phrase) in [
            ("contact_links", "between bodies of another"),
            ("joint_links", "between bodies of another"),
        ] {
            let why = refused(|w| {
                let apart = slot(w, 3).0;
                edit(&mut w.rapier.islands, |v| {
                    let p = &mut v["persistent"];
                    let id = stack(p);
                    let link = &mut p["islands"]["v"][id][list][0];
                    link["body1"] = handle(apart);
                    link["body2"] = handle(apart);
                });
            });
            expect(why, phrase);
        }
    }

    #[test]
    fn colours_that_would_race_are_refused() {
        expect(
            contacts(|v| pair_of(v, 2).1["solver_color"] = json!(200)),
            "has colour 200, and colours end at 128",
        );
        expect(
            contacts(|v| pair_of(v, 2).1["solver_color_bodies"] = json!([5, 6])),
            "colours bodies [5, 6] and joins",
        );
        expect(
            contacts(|v| pair_of(v, 2).1["solver_color"] = json!(77)),
            "whose mask does not hold it",
        );
        expect(
            contacts(|v| {
                let shared = pair_of(v, 2).1["solver_color"].clone();
                pair_of(v, 1).1["solver_color"] = shared;
            }),
            "two contact pairs take colour",
        );
    }

    #[test]
    fn a_manifold_body_that_is_not_its_colliders_parent_is_refused() {
        // Either way the next step rebuilds the solver graph from the manifold's bodies.
        let invalid: fn(&mut Value) = |v| v["solver_graph_valid"] = json!(false);
        let stale: fn(&mut Value) = |v| {
            let epoch = v["solver_graph_epoch"].as_u64().unwrap();
            v["solver_graph_epoch"] = json!(epoch + 1);
        };
        for (rebuild, field, other) in [
            (invalid, "rigid_body1", "rigid_body2"),
            (stale, "rigid_body2", "rigid_body1"),
        ] {
            let why = contacts(|v| {
                rebuild(v);
                let data = &mut pair_of(v, 2).1["manifolds"][0]["data"];
                assert_ne!(data[field], data[other]);
                data[field] = data[other].clone();
            });
            expect(why, "and its collider's parent is");
        }
    }

    #[test]
    fn a_contact_naming_a_missing_point_is_refused() {
        let why = contacts(|v| {
            let manifold = &mut pair_of(v, 2).1["manifolds"][0];
            manifold["data"]["solver_contacts"][0]["contact_id"] = json!([99]);
        });
        expect(why, "names point 99, and its manifold has");
        let why = contacts(|v| {
            let pair = pair_of(v, 2).1;
            let mut cluster = pair["manifolds"][0].clone();
            cluster["data"]["solver_contacts"][0]["contact_id"] = json!([98]);
            pair["solver_clusters"] = json!([cluster]);
        });
        expect(why, "names point 98, and its manifold has");
    }

    #[test]
    fn force_event_lists_that_disagree_are_refused() {
        expect(
            contacts(|v| v["pair_solver_hints"] = json!(vec![0; 500])),
            "there are 500 solver hints and",
        );
        expect(
            contacts(|v| v["force_event_pairs"] = json!([0])),
            "force-event place 0 names edge 0, which does not name it",
        );
        expect(
            contacts(|v| v["force_event_pos"] = json!([0])),
            "1 edges claim a force-event place, and there are 0",
        );
    }

    fn occupied_bucket(narrow: &mut Value) -> &mut Vec<Value> {
        narrow["solver_contact_graph"]["buckets"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .filter_map(Value::as_array_mut)
            .find(|b| !b.is_empty())
            .expect("a used bucket")
    }

    #[test]
    fn a_solver_graph_that_disagrees_with_its_manifolds_is_refused() {
        expect(
            contacts(|v| {
                v["solver_contact_graph"]["buckets"]
                    .as_array_mut()
                    .unwrap()
                    .pop();
            }),
            "the solver graph has 129 buckets, not 130",
        );
        expect(
            contacts(|v| occupied_bucket(v)[0]["edge"] = json!(1000)),
            "of edge 1000, which is not placed there",
        );
        expect(
            contacts(|v| {
                occupied_bucket(v).pop();
            }),
            "manifolds claim a solver place, and the buckets hold",
        );
        expect(
            contacts(|v| {
                let manifold = &mut pair_of(v, 2).1["manifolds"][0];
                manifold["data"]["solver_body_ids"] = json!([7, 8]);
            }),
            "holds solver bodies [7, 8]",
        );
    }

    #[test]
    fn settings_this_engine_never_changes_are_refused() {
        let why = refused(|w| w.rapier.integration_parameters.max_ccd_substeps = 1000);
        expect(why, "max_ccd_substeps: 1000");
        let why = refused(|w| {
            let body = w.table[1].body;
            w.rapier.bodies[body].set_additional_solver_iterations(3);
        });
        expect(why, "asks for 3 extra solver iterations");
        let why = refused(|w| {
            let collider = w.table[1].collider;
            w.rapier.colliders[collider].set_contact_skin(0.25);
        });
        expect(why, "has a contact skin of 0.25");
        let why = refused(|w| {
            let joint: ImpulseJointHandle = w.joints[0].handle.unwrap();
            let joint = w.rapier.impulse_joints.get_mut(joint, false).unwrap();
            joint.data.coupled_axes = JointAxesMask::LIN_X;
        });
        expect(why, "couples the axes");
        let why = refused(|w| {
            let (a, b) = (w.table[1].body, w.table[3].body);
            let joint = FixedJointBuilder::new();
            w.rapier.multibody_joints.insert(a, b, joint, false);
        });
        expect(why, "the multibody joint set is not empty");
    }

    #[test]
    fn a_quarantined_collider_is_disabled_and_its_world_loads() {
        let mut world = World::new();
        let huge = spawn(
            &mut world,
            [0.0; 3],
            [2.4e38; 3],
            Body::Rigid(RigidBody::default()),
        );
        // 45 degrees about (1, 1, 1): too large for its bounding box once turned.
        let turn = std::f32::consts::FRAC_PI_8;
        let axis = ludion_core::math::sin(turn) / ludion_core::math::sqrt(3.0);
        world.get_mut::<Pose>(huge).unwrap().unwrap().rotation =
            [axis, axis, axis, ludion_core::math::cos(turn)];
        let mut schedule = Schedule::new();
        install::<Pose, NoParent>(&mut schedule, PhysicsSpace::Free);
        schedule.run(
            &mut world,
            &SystemCtx::new(FrameIndex::new(0), TickRate::DEFAULT),
        );
        let w = world.remove_resource::<PhysicsWorld>().unwrap();

        let handle_of_huge = w.table[0].collider;
        assert!(
            !w.rapier.colliders[handle_of_huge].is_enabled(),
            "the collider was not quarantined"
        );
        let colliders = serde_json::to_value(&w.rapier.colliders).unwrap();
        let (_, at) = slot(&w, 0);
        let changes = &colliders["colliders"]["items"][at]["Occupied"]["value"]["changes"];
        assert!(
            changes.as_str().unwrap().contains("IN_MODIFIED_SET"),
            "changes are {changes}"
        );
        let listed = colliders["modified_colliders"][0].as_array().unwrap();
        assert!(!listed.contains(&handle(at)), "listed: {listed:?}");

        let bytes = w.to_bytes().unwrap();
        PhysicsWorld::from_bytes(&bytes, TickRate::DEFAULT).unwrap();
    }

    #[test]
    fn a_table_that_names_nothing_is_refused() {
        let why = refused(|w| w.table[1].collider = w.table[2].collider);
        expect(why, "table row 1 pairs body");
        let why = refused(|w| w.table[2].entity = w.table[1].entity);
        expect(why, "table row 2 lists entity");
        let why = refused(|w| {
            w.joints[0].handle = Some(ImpulseJointHandle::from_raw_parts(1000, 0));
        });
        expect(why, "joint row 0 names joint 1000, and there are 1 joints");
        let why = refused(|w| w.last_step_dt = -1.0);
        expect(why, "the last step's length is -1 s");
    }

    fn grid_mesh() -> TriangleMesh {
        let vertices = (0..9u32)
            .map(|i| [(i % 3) as f32 * 2.0 - 2.0, 0.0, (i / 3) as f32 * 2.0 - 2.0])
            .collect();
        let triangles = [0, 1, 3, 4]
            .into_iter()
            .flat_map(|a: u32| [[a, a + 3, a + 1], [a + 1, a + 3, a + 4]])
            .collect();
        TriangleMesh {
            vertices,
            triangles,
            hash: 1,
            ..Default::default()
        }
    }

    /// Where each entity of [`shaped`] is in its list.
    const MESH: usize = 0;
    const FIELD: usize = 2;
    const HULL: usize = 4;
    const COMPOUND: usize = 5;

    /// A mesh, a heightfield and a compound that stand, each with a box on it, a hull, and a
    /// moving compound on the heightfield and on the standing one.
    fn shaped() -> (PhysicsWorld, Vec<EntityId>) {
        shaped_with(true)
    }

    /// [`shaped`], or without its moving compounds: their contact caches have tuple keys, which
    /// JSON cannot write, so a narrow phase that holds one cannot pass through [`edit`].
    fn shaped_with(movers: bool) -> (PhysicsWorld, Vec<EntityId>) {
        let mut world = World::new();
        world.insert_resource(ColliderMeshes::new(Box::new(|_| Ok(grid_mesh()))));
        let cube = |half| Shape::Box {
            half_extents: [half; 3],
        };
        let corners = (0..8)
            .map(|i| std::array::from_fn(|k| if i >> k & 1 == 0 { -0.5 } else { 0.5 }))
            .collect();
        let part = |x| CompoundPart {
            shape: cube(0.5),
            translation: [x, 0.0, 0.0],
            rotation: [0.0; 3],
        };
        let pair = || {
            let part = |x| CompoundPart {
                shape: cube(0.25),
                translation: [x, 0.0, 0.0],
                rotation: [0.0; 3],
            };
            Shape::Compound {
                parts: vec![part(-0.25), part(0.25)],
            }
        };
        let ground = Shape::Mesh {
            path: "ground.mesh.yaml".into(),
        };
        let field = Shape::Heightfield {
            rows: 3,
            cols: 3,
            heights: vec![0.0; 9],
            scale: [4.0, 1.0, 4.0],
        };
        let rigid = || Body::Rigid(RigidBody::default());
        let mut put = |shape: Shape, body, at| {
            let entity = spawn(&mut world, at, [0.5; 3], body);
            world.get_mut::<Collider>(entity).unwrap().unwrap().shape = shape;
            entity
        };
        let mut entities = vec![
            put(ground, Body::new_static(), [0.0; 3]),
            put(cube(0.3), rigid(), [0.5, 0.29, 0.5]),
            put(field, Body::new_static(), [8.0, 0.0, 0.0]),
            put(cube(0.3), rigid(), [8.5, 0.29, 0.5]),
            put(
                Shape::Convex { points: corners },
                Body::new_static(),
                [16.0, 0.0, 0.0],
            ),
            put(
                Shape::Compound {
                    parts: vec![part(-0.5), part(0.5)],
                },
                Body::new_static(),
                [24.0, 0.0, 0.0],
            ),
            put(cube(0.3), rigid(), [24.0, 0.79, 0.0]),
        ];
        if movers {
            entities.push(put(pair(), rigid(), [7.3, 0.24, -1.0]));
            entities.push(put(pair(), rigid(), [23.3, 0.74, 0.0]));
        }
        let mut schedule = Schedule::new();
        install::<Pose, NoParent>(&mut schedule, PhysicsSpace::Free);
        for frame in 0..3 {
            schedule.run(
                &mut world,
                &SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT),
            );
        }
        (world.remove_resource::<PhysicsWorld>().unwrap(), entities)
    }

    /// What loading `world`'s bytes says.
    fn refusal(world: &PhysicsWorld) -> String {
        match PhysicsWorld::from_bytes(&world.to_bytes().unwrap(), TickRate::DEFAULT) {
            Err(PhysicsError::Damaged(why)) => why,
            Err(other) => panic!("refused as {other}"),
            Ok(_) => panic!("accepted"),
        }
    }

    fn collider_of(world: &PhysicsWorld, entity: EntityId) -> ColliderHandle {
        let entry = world.table.iter().find(|e| e.entity == entity);
        entry.unwrap().collider
    }

    /// Damages the serialized shape of one entity of [`shaped`] and expects the refusal to name
    /// it and hold `phrase`.
    #[track_caller]
    fn refused_shape(of: usize, damage: impl FnOnce(&mut Value), phrase: &str) {
        refused_shape_in(shaped(), of, damage, phrase);
    }

    /// [`refused_shape`] on a world built from [`shaped`].
    #[track_caller]
    fn refused_shape_in(
        (mut world, entities): (PhysicsWorld, Vec<EntityId>),
        of: usize,
        damage: impl FnOnce(&mut Value),
        phrase: &str,
    ) {
        let handle = collider_of(&world, entities[of]);
        let mut shape = world.rapier.colliders[handle].shared_shape().clone();
        edit(&mut shape, damage);
        world
            .rapier
            .colliders
            .get_mut(handle)
            .unwrap()
            .set_shape(shape);
        let why = refusal(&world);
        expect(why.clone(), &format!("of entity {}", entities[of]));
        expect(why, phrase);
    }

    #[test]
    fn a_healthy_world_of_every_shape_loads() {
        let (mut world, entities) = shaped();
        for of in [MESH, FIELD, HULL, COMPOUND] {
            let handle = collider_of(&world, entities[of]);
            let mut shape = world.rapier.colliders[handle].shared_shape().clone();
            edit(&mut shape, |_| {});
            world
                .rapier
                .colliders
                .get_mut(handle)
                .unwrap()
                .set_shape(shape);
        }
        let bytes = world.to_bytes().unwrap();
        PhysicsWorld::from_bytes(&bytes, TickRate::DEFAULT).unwrap();
    }

    #[test]
    fn a_mesh_that_does_not_hang_together_is_refused() {
        refused_shape(
            MESH,
            |v| v["TriMesh"]["indices"][0][1] = json!(900),
            "a triangle names vertex 900, and it has 9",
        );
        refused_shape(
            MESH,
            |v| {
                v["TriMesh"]["indices"].as_array_mut().unwrap().pop();
            },
            "its tree holds 8 leaves that are not the 7 it indexes",
        );
        refused_shape(
            MESH,
            |v| v["TriMesh"]["bvh"]["nodes"][0]["left"]["children"] = json!(1000),
            "names child 1000",
        );
        refused_shape(
            MESH,
            |v| {
                let normals = &mut v["TriMesh"]["pseudo_normals"]["edges_pseudo_normal"];
                normals.as_array_mut().unwrap().pop();
            },
            "9 vertex and 7 triangle pseudo-normals",
        );
    }

    /// [`shaped`] with half-edges and connected components on its mesh, which this engine builds
    /// for none.
    fn with_topology() -> (PhysicsWorld, Vec<EntityId>) {
        let (mut world, entities) = shaped();
        let mesh = grid_mesh();
        let vertices = mesh
            .vertices
            .iter()
            .copied()
            .map(Vector::from_array)
            .collect();
        let flags = TriMeshFlags::HALF_EDGE_TOPOLOGY | TriMeshFlags::CONNECTED_COMPONENTS;
        let shape = SharedShape::trimesh_with_flags(vertices, mesh.triangles, flags).unwrap();
        let handle = collider_of(&world, entities[MESH]);
        let collider = world.rapier.colliders.get_mut(handle).unwrap();
        collider.set_shape(shape);
        (world, entities)
    }

    #[test]
    fn a_mesh_with_broken_topology_or_components_is_refused() {
        let bytes = with_topology().0.to_bytes().unwrap();
        PhysicsWorld::from_bytes(&bytes, TickRate::DEFAULT).unwrap();
        let topology = |damage: fn(&mut Value)| {
            refused_shape_in(
                with_topology(),
                MESH,
                |v| damage(&mut v["TriMesh"]["topology"]["half_edges"][0]),
                "its half-edge topology does not hang together",
            );
        };
        topology(|edge| edge["next"] = json!(1000));
        topology(|edge| edge["twin"] = json!(1000));
        topology(|edge| edge["face"] = json!(7));
        let components = |damage: fn(&mut Value)| {
            refused_shape_in(
                with_topology(),
                MESH,
                |v| damage(&mut v["TriMesh"]["connected_components"]),
                "its connected components do not fit its triangles",
            );
        };
        components(|c| c["grouped_faces"][0] = json!(1000));
        components(|c| {
            let ranges = c["ranges"].as_array_mut().unwrap();
            *ranges.last_mut().unwrap() = json!(1000);
        });
    }

    #[test]
    fn a_heightfield_of_the_wrong_size_is_refused() {
        refused_shape(
            FIELD,
            |v| v["HeightField"]["heights"]["nrows"] = json!(1000),
            "a grid of 1000 by 3 holds 9 values",
        );
        refused_shape(
            FIELD,
            |v| v["HeightField"]["num_triangles"] = json!(800),
            "it counts 800 triangles over 2 by 2 cells",
        );
        refused_shape(
            FIELD,
            |v| v["HeightField"]["status"] = json!({"nrows": 1, "ncols": 1, "data": [0]}),
            "1 by 1 cells under 3 by 3 heights",
        );
    }

    #[test]
    fn a_hull_that_names_what_it_has_not_is_refused() {
        refused_shape(
            HULL,
            |v| v["ConvexPolyhedron"]["vertices_adj_to_face"][0] = json!(99),
            "names point 99, and there are 8",
        );
        refused_shape(
            HULL,
            |v| v["ConvexPolyhedron"]["faces"][0]["num_vertices_or_edges"] = json!(1000),
            "a face holds 1000 entries",
        );
        refused_shape(
            HULL,
            |v| v["ConvexPolyhedron"]["edges"][0]["faces"][1] = json!(1000),
            "an edge names face 1000",
        );
    }

    #[test]
    fn a_compound_that_does_not_hang_together_is_refused() {
        refused_shape(
            COMPOUND,
            |v| {
                v["Compound"]["aabbs"].as_array_mut().unwrap().pop();
            },
            "it has 1 boxes for 2 parts",
        );
        // A sound tree, over one box more than there are parts.
        let boxes = [0.0, 1.0, 2.0].map(|x| Aabb::new(Vector::splat(x), Vector::splat(x + 1.0)));
        let tree = Bvh::from_leaves(BvhBuildStrategy::Binned, &boxes);
        refused_shape(
            COMPOUND,
            |v| v["Compound"]["bvh"] = serde_json::to_value(tree).unwrap(),
            "its tree holds 3 leaves that are not the 2 it indexes",
        );
        // Parts of a kind a load does not take, nested as parry's builder forbids.
        let inner = json!({"Compound": {"shapes": [], "bvh": Bvh::new(), "aabbs": [],
            "aabb": {"mins": [0.0, 0.0, 0.0], "maxs": [0.0, 0.0, 0.0]}}});
        refused_shape(
            COMPOUND,
            |v| v["Compound"]["shapes"][1][1] = inner,
            "it is a Compound, which this engine does not build here",
        );
        refused_shape(
            COMPOUND,
            |v| v["Compound"]["shapes"][1][1] = json!({"HalfSpace": {"normal": [0.0, 1.0, 0.0]}}),
            "part 1 of the compound",
        );
    }

    /// Every `manifold_id` under `value` becomes `id`.
    fn renumber(value: &mut Value, id: u64) {
        match value {
            Value::Object(fields) => {
                for (key, field) in fields {
                    if key == "manifold_id" {
                        *field = json!(id);
                    } else {
                        renumber(field, id);
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| renumber(item, id)),
            _ => {}
        }
    }

    #[test]
    fn a_cache_that_names_no_manifold_of_its_pair_is_refused() {
        // The cache of the first pair that has one of `kind`, damaged.
        let damaged = |kind: &'static str, damage: fn(&mut Value)| {
            let (mut world, _) = shaped_with(false);
            edit(&mut world.rapier.narrow_phase, |v| {
                let edges = v["contact_graph"]["graph"]["edges"].as_array_mut().unwrap();
                let cache = edges
                    .iter_mut()
                    .find_map(|edge| edge["weight"]["workspace"].get_mut(kind))
                    .unwrap_or_else(|| panic!("no pair with a {kind}"));
                damage(cache);
            });
            refusal(&world)
        };
        for kind in [
            "HeightfieldShapeContactManifoldsWorkspace",
            "CompositeShapeShapeContactManifoldsWorkspace",
        ] {
            let why = damaged(kind, |cache| renumber(cache, 1000));
            expect(why.clone(), "the cache of contact pair");
            expect(why, "it names manifold 1000, and there are");
        }
        let why = damaged("TriMeshShapeContactManifoldsWorkspace", |cache| {
            cache["interferences"] = json!(vec![0; 40]);
        });
        expect(why, "it names manifold");
        // HeightfieldCompositeShape and CompositeShapeComposite, by their variant numbers.
        for (kind, variant) in [("heightfield-composite", 2), ("composite-composite", 3)] {
            let why = refused_pair_keyed_cache(kind, variant);
            expect(why.clone(), "the cache of contact pair");
            expect(why, "it names manifold 1000, and there are");
        }
    }

    /// Damages, in the bytes, the first manifold number of a cache keyed by pairs of parts.
    fn refused_pair_keyed_cache(kind: &str, variant: u32) -> String {
        let (world, _) = shaped();
        let mut blob = world.to_bytes().unwrap();
        let pair = world
            .rapier
            .narrow_phase
            .contact_pairs()
            .find(|p| p.workspace_kind() == Some(kind) && !p.manifolds.is_empty())
            .unwrap_or_else(|| panic!("no pair with a {kind} cache"));
        let bytes = bincode::serialize(pair).unwrap();
        let start = only(blob.windows(bytes.len()).map(|w| w == bytes));
        // Some, the variant, the workspace's stamp, the entry count, then per entry two part
        // numbers, the manifold number and a stamp.
        let head = [&[1][..], &variant.to_le_bytes()].concat();
        let number = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let cache = only(bytes.windows(31).enumerate().map(|(at, w)| {
            w.starts_with(&head)
                && number(at + 6) > 0
                && number(at + 22) < pair.manifolds.len() as u64
        }));
        let id = start + cache + 22;
        blob[id..id + 8].copy_from_slice(&1000_u64.to_le_bytes());
        match PhysicsWorld::from_bytes(&blob, TickRate::DEFAULT) {
            Err(PhysicsError::Damaged(why)) => why,
            Err(other) => panic!("refused as {other}"),
            Ok(_) => panic!("accepted"),
        }
    }

    /// The position of the only `true`.
    fn only(hits: impl Iterator<Item = bool>) -> usize {
        let found: Vec<usize> = hits
            .enumerate()
            .filter_map(|(at, hit)| hit.then_some(at))
            .collect();
        assert_eq!(found.len(), 1, "found at {found:?}");
        found[0]
    }

    /// A compound `levels` deep around a ball, as bytes: the decoder is the only way to build one.
    fn nested(levels: usize) -> Vec<u8> {
        let ball = SharedShape::ball(0.5);
        let one = SharedShape::compound(vec![(Pose3::IDENTITY, ball.clone())]);
        let one = bincode::serialize(&one).unwrap();
        let ball = bincode::serialize(&ball).unwrap();
        let at = one.windows(ball.len()).position(|w| w == ball).unwrap();
        let mut bytes = one[..at].repeat(levels);
        bytes.extend(&ball);
        bytes.extend(one[at + ball.len()..].repeat(levels));
        bytes
    }

    #[test]
    fn shapes_nested_past_the_limit_are_refused_by_the_decoder() {
        let decode = |levels| bincode::deserialize::<SharedShape>(&nested(levels));
        // The ball is a level of its own.
        assert!(decode(15).is_ok());
        let why = decode(16).map(|_| ()).unwrap_err().to_string();
        expect(why, "shapes are nested more than 16 deep");
        // A refusal gives its levels back.
        assert!(decode(15).is_ok());
    }
}
