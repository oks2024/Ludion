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

/// The example of `docs/cover-places.md` ("Choosing a spot"), verbatim.
mod choosing {
    use ludion::prelude::*;
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    /// An agent that wants cover from the eye at `threat`; `place` stays 0 until it has chosen.
    #[derive(Serialize, Deserialize, JsonSchema, Clone, Copy)]
    struct Hider {
        threat: [f32; 3],
        place: u64,
        along: f32,
    }

    fn choose_cover(world: &mut World, _ctx: &SystemCtx) {
        let hiders: Vec<(EntityId, Hider, [f32; 3])> = world
            .query_ids::<(&Hider, &Transform)>()
            .map(|(id, (hider, transform))| (id, *hider, transform.translation))
            .collect();
        let posture = |height: f32| {
            vec![SightPoint {
                offset: [0.0, height, 0.0],
                blocked_by: vec!["default".to_string()].into(),
            }]
        };
        for (id, hider, from) in hiders {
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
            let best = found
                .iter()
                .filter(|c| c.exposure[0].hidden == 1)
                .min_by(|a, b| {
                    let (a, b) = (rank(a), rank(b));
                    a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
                });
            if let (Some(best), Some(hider)) = (best, world.component_mut::<Hider>(id)) {
                (hider.place, hider.along) = (best.spot.place, best.spot.along);
            }
        }
    }

    const SCENE: &str = concat!(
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
        "        place: 0\n",
        "        along: 0.0\n",
    );

    #[test]
    fn the_docs_example_picks_a_spot_it_can_lean_out_of() {
        let mut engine = Engine::builder()
            .cover(CoverConfig::default())
            .components(|reg| reg.register::<Hider>("Hider"))
            .system("cover_update", cover_update)
            .system("choose_cover", choose_cover)
            .build()
            .expect("the game builds");
        let scene = format!("{}{SCENE}", super::SCENE);
        engine.load_inline_scene(&scene).expect("the scene loads");
        for _ in 0..3 {
            engine.advance_live();
        }
        let id = engine
            .world_mut()
            .query_ids::<(&Hider,)>()
            .next()
            .expect("the hider")
            .0;
        let world = engine.world();
        let hider = world.component::<Hider>(id).unwrap();
        let cover = world.resource::<Cover>().unwrap();
        let place = cover.place(hider.place).expect("a spot was chosen");
        assert_eq!(
            place.facing,
            [0.0, 1.0],
            "the wall is between it and the eye"
        );
        assert!(place.moves.lean.contains(&true));
        let at_end = [(0, place.a), (1, place.b)]
            .iter()
            .any(|&(end, point)| place.moves.lean[end] && place.at(hider.along) == point);
        assert!(at_end, "a spot it can lean out of: {}", hider.along);
    }
}
