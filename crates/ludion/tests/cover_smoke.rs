//! Facade smoke for cover: `.cover(..)` and `cover_update` find the places of a static wall, all
//! reachable through `use ludion::prelude::*` alone (the place types are `ludion::cover`).

use ludion::prelude::*;

const SCENE: &str = concat!(
    "format: 1\n",
    "physics:\n",
    "  space: free\n",
    "entities:\n",
    "  - name: floor\n",
    "    components:\n",
    "      Transform:\n",
    "        translation:\n",
    "          - 0.0\n",
    "          - -0.5\n",
    "          - 0.0\n",
    "      Collider:\n",
    "        shape:\n",
    "          box:\n",
    "            half_extents:\n",
    "              - 10.0\n",
    "              - 0.5\n",
    "              - 10.0\n",
    "        body: static\n",
    "  - name: wall\n",
    "    components:\n",
    "      Transform:\n",
    "        translation:\n",
    "          - 0.0\n",
    "          - 0.5\n",
    "          - 0.0\n",
    "      Collider:\n",
    "        shape:\n",
    "          box:\n",
    "            half_extents:\n",
    "              - 2.0\n",
    "              - 0.5\n",
    "              - 0.25\n",
    "        body: static\n",
);

#[test]
fn a_wall_becomes_cover_places_through_the_facade() {
    let config = CoverConfig {
        levels: vec![CoverLevel {
            name: "low".into(),
            height: 0.8,
        }],
        ..CoverConfig::default()
    };
    let mut engine = Engine::builder()
        .cover(config)
        .system("cover_update", cover_update)
        .build()
        .expect("the game builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    for _ in 0..2 {
        engine.advance_live();
    }
    let cover = engine.world().resource::<Cover>().unwrap();
    let spot: CoverSpot = cover.spot_at([0.0, 0.0, -0.7], 1.0).expect("a spot");
    let place = cover.place(spot.place).unwrap();
    assert_eq!(place.facing, [0.0, 1.0], "the side that faces -z");
    let moves: &ludion::cover::Moves = &place.moves;
    assert_ne!(
        moves,
        &ludion::cover::Moves::default(),
        "a low wall offers moves"
    );
    assert_eq!(cover.position(spot), Some(place.at(spot.along)));
}

/// The floor and wall of `SCENE`, a crate, a player in front of the wall and two hiding agents.
const AGENTS: &str = concat!(
    "  - name: crate\n",
    "    components:\n",
    "      Transform:\n",
    "        translation:\n",
    "          - 5.0\n",
    "          - 0.75\n",
    "          - -3.0\n",
    "      Collider:\n",
    "        shape:\n",
    "          box:\n",
    "            half_extents:\n",
    "              - 0.5\n",
    "              - 0.75\n",
    "              - 0.5\n",
    "        body: static\n",
    "  - name: player\n",
    "    components:\n",
    "      Transform:\n",
    "        translation:\n",
    "          - 0.0\n",
    "          - 0.0\n",
    "          - -1.5\n",
    "      Player: {}\n",
    "  - name: left\n",
    "    components:\n",
    "      Transform:\n",
    "        translation:\n",
    "          - -4.0\n",
    "          - 0.0\n",
    "          - -3.0\n",
    "      Hider:\n",
    "        threat:\n",
    "          - 0.0\n",
    "          - 1.6\n",
    "          - 8.0\n",
    "      CoverHolder: {}\n",
    "  - name: right\n",
    "    components:\n",
    "      Transform:\n",
    "        translation:\n",
    "          - 4.0\n",
    "          - 0.0\n",
    "          - -3.0\n",
    "      Hider:\n",
    "        threat:\n",
    "          - 0.0\n",
    "          - 1.6\n",
    "          - 8.0\n",
    "      CoverHolder: {}\n",
);

/// Every held spot, each with its holder; none may be closer than `spot_spacing` to another.
fn held_spots(world: &World) -> Vec<(EntityId, CoverSpot)> {
    let held: Vec<(EntityId, CoverSpot)> = world
        .entities()
        .filter_map(|id| {
            let holder = world.component::<CoverHolder>(id)?;
            (holder.state == CoverHoldState::Held).then(|| (id, holder.spot.expect("a spot")))
        })
        .collect();
    let spacing = CoverConfig::default().spot_spacing;
    for (i, (_, a)) in held.iter().enumerate() {
        for (_, b) in &held[i + 1..] {
            assert!(
                a.place != b.place || (a.along - b.along).abs() >= spacing,
                "conflicting holds {a:?} and {b:?}"
            );
        }
    }
    held
}

fn entity(world: &World, name: &str) -> EntityId {
    world
        .entities()
        .find(|&id| matches!(world.get::<Name>(id), Ok(Some(n)) if n.0 == name))
        .unwrap_or_else(|| panic!("no entity `{name}`"))
}

/// The examples of `docs/cover-places.md` ("Choosing a spot"), verbatim.
mod choosing {
    use ludion::prelude::*;
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    /// An agent that wants cover from the eye at `threat`; it also has a `CoverHolder`.
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Copy)]
    struct Hider {
        threat: [f32; 3],
    }

    fn choose_cover(world: &mut World, _ctx: &SystemCtx) {
        let hiders: Vec<(EntityId, Hider, CoverHoldState, [f32; 3])> = world
            .query_ids::<(&Hider, &CoverHolder, &Transform)>()
            .map(|(id, (hider, holder, transform))| {
                (id, *hider, holder.state, transform.translation)
            })
            .collect();
        let posture = |height: f32| {
            vec![SightPoint {
                offset: [0.0, height, 0.0],
                blocked_by: vec!["default".to_string()].into(),
            }]
        };
        for (id, hider, state, from) in hiders {
            let want = match state {
                CoverHoldState::Held => continue,
                // Refused or lost: let go, and choose again on the next tick.
                CoverHoldState::Refused | CoverHoldState::Lost => None,
                CoverHoldState::Idle => {
                    let threat = CoverThreat {
                        eye: hider.threat,
                        entity: None,
                    };
                    let mut request = CoverRequest::new(
                        from,
                        [from[0] - 15.0, from[1] - 1.0, from[2] - 15.0],
                        [from[0] + 15.0, from[1] + 2.0, from[2] + 15.0],
                        vec![threat],
                        vec![posture(0.7), posture(1.6)], // crouched, standing
                    );
                    request.body = Some(id);
                    request.class = Some(String::new()); // route costs, when there is a nav grid
                    request.max_results = 64;
                    let found = cover_candidates(world, &request).expect("a valid request");
                    // One threat: exposure 0 is crouched, 1 standing; each posture has one point.
                    let rank = |c: &CoverCandidate| {
                        let leans = c.exposure[1]
                            .lean
                            .iter()
                            .flatten()
                            .any(|&hidden| hidden == 0);
                        (!leans, c.cost.unwrap_or(c.distance))
                    };
                    found
                        .iter()
                        .filter(|c| c.held_by.is_none() && c.exposure[0].hidden == 1)
                        .min_by(|a, b| {
                            let (a, b) = (rank(a), rank(b));
                            a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
                        })
                        .map(|c| c.spot)
                }
            };
            if let Some(holder) = world.component_mut::<CoverHolder>(id) {
                holder.want = want;
            }
        }
    }

    fn scene() -> String {
        format!("{}{}", super::SCENE, super::AGENTS)
    }

    #[test]
    fn the_docs_example_holds_a_spot_it_can_lean_out_of() {
        let mut engine = Engine::builder()
            .cover(CoverConfig::default())
            .components(|reg| reg.register::<Hider>("Hider"))
            .system("cover_update", cover_update)
            .system("choose_cover", choose_cover)
            .build()
            .expect("the game builds");
        let scene = format!("{}{HIDER}", super::SCENE);
        engine.load_inline_scene(&scene).expect("the scene loads");
        for _ in 0..6 {
            engine.advance_live();
        }
        let world = engine.world();
        let id = super::entity(world, "hider");
        let holder = world.component::<CoverHolder>(id).unwrap();
        assert_eq!(holder.state, CoverHoldState::Held);
        let spot = holder.spot.expect("a spot was chosen");
        let cover = world.resource::<Cover>().unwrap();
        let place = cover.place(spot.place).unwrap();
        assert_eq!(
            place.facing,
            [0.0, 1.0],
            "the wall is between it and the eye"
        );
        assert!(place.moves.lean.contains(&true));
        let at_end = [(0, place.a), (1, place.b)]
            .iter()
            .any(|&(end, point)| place.moves.lean[end] && place.at(spot.along) == point);
        assert!(at_end, "a spot it can lean out of: {}", spot.along);
    }

    const HIDER: &str = concat!(
        "  - name: hider\n",
        "    components:\n",
        "      Transform:\n",
        "        translation:\n",
        "          - -3.0\n",
        "          - 0.0\n",
        "          - -3.0\n",
        "      Hider:\n",
        "        threat:\n",
        "          - 0.0\n",
        "          - 1.6\n",
        "          - 8.0\n",
        "      CoverHolder: {}\n",
    );

    /// The player example ("The loop"), verbatim, on the same scene.
    mod player {
        use super::{Hider, choose_cover, scene};

        use ludion::prelude::*;
        use schemars::JsonSchema;
        use serde::{Deserialize, Serialize};

        /// The body the player drives; its `Transform` is at the feet.
        #[derive(Serialize, Deserialize, JsonSchema, Clone, Copy)]
        struct Player {}

        /// Attaches the player to the nearest place and reads what `cover_update` made of the claim.
        fn take_cover(world: &mut World, _ctx: &SystemCtx) {
            let players: Vec<(EntityId, [f32; 3])> = world
                .query_ids::<(&Player, &Transform)>()
                .map(|(id, (_, transform))| (id, transform.translation))
                .collect();
            for (id, feet) in players {
                let holder = world.component::<CoverHolder>(id);
                let want = match holder.map(|holder| holder.state) {
                    Some(CoverHoldState::Held) => {
                        let spot = holder.and_then(|holder| holder.spot).expect("a held spot");
                        let cover = world.resource::<Cover>().expect("cover is on");
                        let stand = cover.position(spot).expect("the place exists");
                        let [x, z] = cover.place(spot.place).expect("the place exists").facing;
                        // A real game walks the body to `stand`; this one puts it there, facing the side.
                        if let Some(transform) = world.component_mut::<Transform>(id) {
                            transform.translation = stand;
                            transform.rotation = [0.0, math::atan2(-x, -z).to_degrees(), 0.0];
                        }
                        continue;
                    }
                    // `holder.reason` says why (`Taken`, `Moving`, ...). Let go: the next tick claims anew.
                    Some(CoverHoldState::Refused | CoverHoldState::Lost) => None,
                    Some(CoverHoldState::Idle) | None => world
                        .resource::<Cover>()
                        .and_then(|cover| cover.spot_at(feet, 2.0)),
                };
                if let Some(holder) = world.component_mut::<CoverHolder>(id) {
                    holder.want = want;
                } else {
                    let holder = CoverHolder {
                        want,
                        ..CoverHolder::default()
                    };
                    world.insert(id, holder).expect("the player is alive");
                }
            }
        }

        fn engine() -> Engine {
            let mut engine = Engine::builder()
                .cover(CoverConfig::default())
                .components(|reg| {
                    reg.register::<Player>("Player")?;
                    reg.register::<Hider>("Hider")
                })
                .system("cover_update", cover_update)
                .system("take_cover", take_cover)
                .system("choose_cover", choose_cover)
                .build()
                .expect("the game builds");
            engine.load_inline_scene(&scene()).expect("the scene loads");
            for _ in 0..8 {
                engine.advance_live();
            }
            engine
        }

        #[test]
        fn the_player_holds_the_wall_and_the_agents_their_own_spots() {
            let engine = engine();
            let world = engine.world();
            let player = super::super::entity(world, "player");
            let holder = world.component::<CoverHolder>(player).unwrap();
            assert_eq!(holder.state, CoverHoldState::Held);
            assert_eq!(holder.facing, Some([0.0, 1.0]), "behind the wall, on -z");
            let stand = holder.point.expect("a point");
            assert_eq!(
                world.component::<Transform>(player).unwrap().translation,
                stand
            );
            let held = super::super::held_spots(world);
            for name in ["left", "right"] {
                let agent = super::super::entity(world, name);
                assert!(held.iter().any(|&(id, _)| id == agent), "{name} holds");
            }
        }

        #[test]
        fn of_three_who_want_one_spot_one_holds() {
            let mut engine = engine();
            let spot = engine
                .world()
                .resource::<Cover>()
                .unwrap()
                .spot_at([0.0, 0.0, 0.7], 1.0)
                .expect("the other side of the wall");
            let world = engine.world_mut();
            let ids: Vec<EntityId> = (0..3)
                .map(|_| {
                    let id = world.spawn();
                    let holder = CoverHolder {
                        want: Some(spot),
                        ..CoverHolder::default()
                    };
                    world.insert(id, holder).unwrap();
                    id
                })
                .collect();
            engine.advance_live();
            let world = engine.world();
            let of = |id| {
                let holder = world.component::<CoverHolder>(id).unwrap();
                (holder.state, holder.reason)
            };
            let taken = (CoverHoldState::Refused, Some(CoverHoldReason::Taken));
            assert_eq!(of(ids[0]), (CoverHoldState::Held, None));
            assert_eq!(of(ids[1]), taken);
            assert_eq!(of(ids[2]), taken);
        }
    }

    /// The example of `docs/cover-places.md` ("Many agents at once"), verbatim.
    mod together {
        use super::Hider;
        use ludion::prelude::*;

        /// Rows per chunk: part of the determinism contract, so a constant, never the machine's thread count.
        const CHUNK: usize = 4;

        /// The nearest or cheapest spot that hides a crouched body from the hider's threat.
        fn pick(world: &World, id: EntityId, hider: &Hider, from: [f32; 3]) -> Option<CoverSpot> {
            let crouched = vec![SightPoint {
                offset: [0.0, 0.7, 0.0],
                blocked_by: vec!["default".to_string()].into(),
            }];
            let threat = CoverThreat {
                eye: hider.threat,
                entity: None,
            };
            let mut request = CoverRequest::new(
                from,
                [from[0] - 10.0, from[1] - 1.0, from[2] - 10.0],
                [from[0] + 10.0, from[1] + 2.0, from[2] + 10.0],
                vec![threat],
                vec![crouched],
            );
            request.body = Some(id);
            request.class = Some(String::new());
            let found = cover_candidates(world, &request).expect("a valid request");
            // Candidates come nearest first; `min_by` keeps the first of equal costs.
            found
                .iter()
                .filter(|c| c.held_by.is_none() && c.exposure[0].hidden == 1)
                .min_by(|a, b| {
                    let cost = |c: &CoverCandidate| c.cost.unwrap_or(c.distance);
                    cost(a).total_cmp(&cost(b))
                })
                .map(|c| c.spot)
        }

        fn choose_together(world: &mut World, _ctx: &SystemCtx) {
            type Wants = Vec<(EntityId, Option<CoverSpot>)>;
            // Read only: every hider's query, over the engine's worker threads.
            let read: &World = world;
            let wants = read.par_join_fold::<(&Hider, &CoverHolder, &Transform), Wants, Wants>(
                CHUNK,
                |rows| {
                    rows.filter_map(|(id, (hider, holder, transform))| match holder.state {
                        CoverHoldState::Held => None,
                        CoverHoldState::Refused | CoverHoldState::Lost => Some((id, None)),
                        CoverHoldState::Idle => {
                            Some((id, pick(read, id, hider, transform.translation)))
                        }
                    })
                    .collect()
                },
                Vec::new(),
                |mut all, part| {
                    all.extend(part);
                    all
                },
            );
            // Then write, one by one.
            for (id, want) in wants {
                if let Some(holder) = world.component_mut::<CoverHolder>(id) {
                    holder.want = want;
                }
            }
        }

        #[test]
        fn the_docs_example_chooses_as_one_query_at_a_time_would() {
            let mut engine = Engine::builder()
                .cover(CoverConfig::default())
                .components(|reg| reg.register::<Hider>("Hider"))
                .system("cover_update", cover_update)
                .system("choose_together", choose_together)
                .build()
                .expect("the game builds");
            engine
                .load_inline_scene(super::super::SCENE)
                .expect("the scene loads");
            for _ in 0..3 {
                engine.advance_live();
            }
            let ids: Vec<EntityId> = (0..9)
                .map(|i| {
                    let world = engine.world_mut();
                    let id = world.spawn();
                    let transform = Transform {
                        translation: [-4.0 + i as f32, 0.0, -3.0],
                        ..Transform::default()
                    };
                    let hider = Hider {
                        threat: [0.0, 1.6, 8.0],
                    };
                    world.insert(id, transform).unwrap();
                    world.insert(id, hider).unwrap();
                    world.insert(id, CoverHolder::default()).unwrap();
                    id
                })
                .collect();
            let world = engine.world();
            let serial: Vec<Option<CoverSpot>> = ids
                .iter()
                .map(|&id| {
                    let hider = world.component::<Hider>(id).unwrap();
                    let from = world.component::<Transform>(id).unwrap().translation;
                    pick(world, id, hider, from)
                })
                .collect();
            assert!(serial.iter().all(Option::is_some), "all behind the wall");
            engine.advance_live();
            let wants: Vec<Option<CoverSpot>> = ids
                .iter()
                .map(|&id| engine.world().component::<CoverHolder>(id).unwrap().want)
                .collect();
            assert_eq!(wants, serial);
            for _ in 0..12 {
                engine.advance_live();
            }
            let held = super::super::held_spots(engine.world());
            assert!(held.len() >= 3, "{held:?}");
        }
    }
}
