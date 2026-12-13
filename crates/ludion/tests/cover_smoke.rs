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
