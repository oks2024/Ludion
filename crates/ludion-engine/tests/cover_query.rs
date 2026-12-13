//! Runtime proof for the cover queries (`Plan/cover-places.md`): `cover_candidates` and
//! `cover_neighbours`, and the sight ray test they share with perception.

use ludion_components::{Perceiver, SightPoint, SightTarget};
use ludion_core::diagnostics::{Diagnostic, DiagnosticCode};
use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_core::rng::DeterministicRng;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    Cover, CoverCandidate, CoverNeighbour, CoverRequest, CoverSpot, CoverThreat, Engine,
    EngineBuilder, Name, Nav, NavClass, NavConfig, PathRequest, PerceptionConfig,
    PerceptionResults, TraceChannel, Transform, cover_candidates, cover_neighbours, nav_distance,
    nav_path, nav_update, perception_update, route_search_settled, trace,
};
use ludion_nav::{NodeId, PathStatus, RouteScratch, nearest_node, route_costs};
use ludion_sim::InputScript;
use ludion_spatial::{Body, Collider, Shape};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::xxh3_64;

use crate::cover::{
    Thing, builder, built, config, cover, empty_scene, entity, floor, names, settle, spawn, thing,
};

/// Block-style YAML for one static or bodiless box collider.
fn collider(name: &str, at: [f32; 3], half: [f32; 3], layer: &str) -> String {
    format!(
        "  - name: {name}\n    components:\n{}      Collider:\n        shape:\n          box:\n            half_extents:\n              - {:?}\n              - {:?}\n              - {:?}\n        body: static\n        layer: {layer}\n",
        transform(at),
        half[0],
        half[1],
        half[2],
    )
}

fn transform(at: [f32; 3]) -> String {
    format!(
        "      Transform:\n        translation:\n          - {:?}\n          - {:?}\n          - {:?}\n",
        at[0], at[1], at[2]
    )
}

/// A `SightTarget` with `points`: offset and `blocked_by`.
fn mark(name: &str, at: [f32; 3], points: &[([f32; 3], &[&str])]) -> String {
    let mut yaml = format!(
        "  - name: {name}\n    components:\n{}      SightTarget:\n        class: player\n        points:\n",
        transform(at)
    );
    for (offset, blocked) in points {
        yaml += &format!(
            "          - offset:\n              - {:?}\n              - {:?}\n              - {:?}\n",
            offset[0], offset[1], offset[2]
        );
        if !blocked.is_empty() {
            yaml += "            blocked_by:\n";
            for layer in *blocked {
                yaml += &format!("              - {layer}\n");
            }
        }
    }
    yaml
}

/// Two perceivers, the first with its eye inside its own `wall` collider and a `see_through` zone,
/// and targets whose points are blocked by different layer sets.
fn shared_ray_scene() -> String {
    let mut out = String::from(
        "format: 1\nseed: 1\nphysics:\n  space: free\n  layers:\n    - name: wall\n    - name: cover_low\n    - name: cover_overhead\nentities:\n",
    );
    out += &format!(
        "  - name: guard\n    components:\n{}      Collider:\n        shape:\n          box:\n            half_extents:\n              - 0.4\n              - 2.0\n              - 0.4\n        body: static\n        layer: wall\n      Perceiver:\n        eye:\n          - 0.0\n          - 1.6\n          - 0.0\n        sight:\n          - name: near\n            range: 14.0\n            half_angle_deg: 70.0\n            see_through:\n              - cover_low\n            see_through_max_range: 9.0\n          - name: far\n            range: 30.0\n            half_angle_deg: 40.0\n",
        transform([0.0; 3])
    );
    out += &format!(
        "  - name: watcher\n    components:\n{}      Perceiver:\n        eye:\n          - 0.0\n          - 1.6\n          - 0.0\n        sight:\n          - name: around\n            range: 40.0\n            half_angle_deg: 180.0\n",
        transform([6.0, 0.0, -20.0])
    );
    out += &mark(
        "mover",
        [-12.0, 0.0, -8.0],
        &[
            ([0.0, 1.6, 0.0], &["wall"]),
            ([0.0, 0.6, 0.0], &["wall", "cover_low"]),
            ([0.4, 1.0, 0.0], &["cover_low"]),
            ([0.0, 0.2, 0.0], &[]),
        ],
    );
    out += &mark(
        "still",
        [1.0, 0.0, -12.0],
        &[
            ([0.0, 1.5, 0.0], &["wall", "cover_overhead"]),
            ([0.0, 0.5, 0.0], &["cover_low", "wall"]),
        ],
    );
    out += &mark("open", [3.0, 0.0, -5.0], &[([0.0, 1.0, 0.0], &["wall"])]);
    out += &collider("low", [0.0, 0.4, -5.0], [3.0, 0.4, 0.1], "cover_low");
    out += &collider("pillar", [-3.0, 1.5, -6.0], [0.6, 1.5, 0.2], "wall");
    out += &collider("back", [3.0, 1.5, -10.0], [1.5, 1.5, 0.2], "wall");
    out += &collider("table", [0.5, 1.4, -9.0], [1.5, 0.1, 1.0], "cover_overhead");
    out
}

/// The mover walks across both perceivers' views.
fn walk(world: &mut World, ctx: &SystemCtx) {
    let x = -12.0 + 0.4 * ctx.frame.as_u64() as f32;
    let ids: Vec<EntityId> = world
        .query_ids::<(&Name,)>()
        .filter(|(_, (n,))| n.0 == "mover")
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        world.get_mut::<Transform>(id).unwrap().unwrap().translation = [x, 0.0, -8.0];
    }
}

fn perception_builder() -> EngineBuilder {
    Engine::builder()
        .perception(PerceptionConfig {
            classes: vec!["player".into()],
            ..Default::default()
        })
        .system("walk", walk)
        .system("perception_update", perception_update)
}

fn perception_engine() -> Engine {
    let mut engine = perception_builder().build().expect("boots");
    engine
        .load_inline_scene(&shared_ray_scene())
        .expect("the scene loads");
    engine
}

/// Per tick: rays cast, a digest of the samples, the world hash. A change that moves the world hash
/// re-records the 60 hashes here with the rest.
const PERCEPTION_TICKS: [(u32, u64, u64); 60] = [
    (0, 9955011658969135613, 10005918470538163058),
    (19, 14734302483824622976, 5895785726296602199),
    (23, 1711570582259184396, 2260338303587565856),
    (23, 5527420369958931160, 13108521629663453031),
    (23, 4486915161013483459, 14362283155724635375),
    (23, 10358165066050816450, 7793564572113838063),
    (23, 16465638199369775664, 5350641953846512314),
    (23, 1996050103946335115, 3912591560606059036),
    (23, 5634911892032274412, 1196631597858681830),
    (23, 4136276307174669036, 4985092246619632100),
    (23, 4142637321268624418, 15587192088678785556),
    (23, 7003682524898869102, 14917469314340777067),
    (23, 8638084983848759015, 9827382253449555912),
    (24, 12455977806611314867, 9349680665864444388),
    (28, 17193336927941969063, 8345065783449088729),
    (28, 5210235001052825902, 13579157867835148536),
    (28, 2691599909781361162, 12824195876973659224),
    (28, 13895046209501908328, 6756391658528736388),
    (28, 4854958835634994204, 18287763089511878546),
    (27, 12087534378028302094, 13528191260865395776),
    (27, 7319618844364411138, 18374298351048037600),
    (27, 10328137177918443923, 4555147026882714552),
    (27, 10758068946532970000, 12288408286666241289),
    (27, 16691626264454414802, 4457690860522814746),
    (27, 13882299606964462423, 11753546370108045132),
    (27, 13221304995391891847, 12675394999161922308),
    (27, 13213589269090819152, 722221381373459381),
    (27, 13595725823284967062, 17811069702732944039),
    (27, 16674404662441557073, 12299356980836877744),
    (27, 11791287653451155079, 1502771109404685364),
    (27, 9236738607221066353, 14715545979997532359),
    (27, 7649221405673476356, 10143521933770134087),
    (27, 13691591066336242193, 9102028382121332824),
    (27, 1837641313812418549, 10642614541684028435),
    (27, 10367661098212234108, 8931182973976062075),
    (27, 14189261517378067520, 3185731253365460760),
    (27, 12307860086861156341, 4596656423704425463),
    (27, 5062377457347104572, 7270351035989159659),
    (27, 14662403166045581517, 15958565737565404344),
    (27, 1308025166994509015, 731865547283983806),
    (28, 177842680219073509, 13944157230985383435),
    (28, 13993363235757816420, 2670301935876655808),
    (28, 4879045703981426654, 6424891057931223741),
    (28, 1945481648652950195, 15475914273444510791),
    (28, 12257095954085743841, 8907926669556404966),
    (28, 14031243354590222453, 17654421430349538041),
    (27, 8623558569266682143, 17391684500140032623),
    (23, 1983605169496655520, 1964411066351559519),
    (23, 15633201339178232066, 4139012561886735805),
    (23, 2021861978277127364, 7722047269847608557),
    (23, 1181194846808191441, 13220256903446319797),
    (23, 16396891452115484253, 15875911711811624811),
    (23, 3581780520614259440, 5452835543143708224),
    (23, 18054193594629158169, 3179361679952058974),
    (23, 12643861046677483196, 8018357850517197579),
    (23, 1820257359877666224, 8847777007736576173),
    (23, 15355351184695908517, 17898327134832788065),
    (23, 4104682704284418252, 18317727858915205148),
    (22, 10643474201678176647, 5009580845621746660),
    (18, 2281443898012574510, 9349386906079704606),
];

const PERCEPTION_TRACE: u64 = 17660104282965860590;

#[test]
fn perception_shared_ray_test_unchanged() {
    let mut engine = perception_engine();
    let ticks: Vec<(u32, u64, u64)> = (0..60)
        .map(|_| {
            engine.advance_live();
            let results = engine.world().resource::<PerceptionResults>().unwrap();
            let samples = format!("{:?}", results.samples());
            let rays = results.rays_cast();
            (
                rays,
                xxh3_64(samples.as_bytes()),
                engine.world_hash().unwrap().as_u64(),
            )
        })
        .collect();
    let lines: String = trace(
        &mut perception_engine(),
        &InputScript::new(),
        60,
        &[TraceChannel::Perception],
    )
    .expect("the trace runs")
    .iter()
    .map(|r| serde_json::to_string(r).unwrap() + "\n")
    .collect();
    assert!(lines.matches("\"sight\"").count() > 4, "{lines}");
    assert!(ticks.iter().any(|t| t.0 > 0));
    assert_eq!(ticks, PERCEPTION_TICKS);
    assert_eq!(xxh3_64(lines.as_bytes()), PERCEPTION_TRACE);
}

// --- the queries ----------------------------------------------------------------------------

fn solid_thing(name: &'static str, at: [f32; 3], half: [f32; 3], layer: &'static str) -> Thing {
    let mut thing = thing(name, at, half);
    thing.layer = Some(layer);
    thing
}

fn point(offset: [f32; 3], blocked_by: &[&str]) -> SightPoint {
    SightPoint {
        offset,
        blocked_by: names(blocked_by),
    }
}

/// One posture of one point at `height`, blocked by the default layer.
fn at_height(height: f32) -> Vec<SightPoint> {
    vec![point([0.0, height, 0.0], &["default"])]
}

fn eye(at: [f32; 3]) -> CoverThreat {
    CoverThreat {
        eye: at,
        entity: None,
    }
}

fn ask(engine: &Engine, request: &CoverRequest) -> Vec<CoverCandidate> {
    cover_candidates(engine.world(), request).expect("a valid request")
}

/// The candidates on a place that faces `+z`, the front of a wall along x as a body stands behind
/// it, checked to be there.
fn facing_plus_z(engine: &Engine, found: &[CoverCandidate]) -> Vec<CoverCandidate> {
    let list: Vec<CoverCandidate> = found
        .iter()
        .filter(|c| {
            let place = cover(engine).place(c.spot.place).expect("the place exists");
            place.facing[1] > 0.99 && c.position[1].abs() < 0.1
        })
        .cloned()
        .collect();
    assert!(!list.is_empty(), "no spot facing +z: {found:?}");
    list
}

/// A request over the front of a wall at `at` along x, its spots just behind it on the -z side.
fn front_request(
    at: [f32; 3],
    threats: Vec<CoverThreat>,
    postures: Vec<Vec<SightPoint>>,
) -> CoverRequest {
    let shift = |p: [f32; 3]| std::array::from_fn(|i| p[i] + at[i]);
    let threats = threats
        .into_iter()
        .map(|t| CoverThreat {
            eye: shift(t.eye),
            ..t
        })
        .collect();
    let mut request = CoverRequest::new(
        shift([1.3, 0.0, -3.7]),
        shift([-3.0, -1.0, -3.0]),
        shift([3.0, 3.0, -0.3]),
        threats,
        postures,
    );
    request.max_results = 64;
    request
}

fn low_wall(at: [f32; 3]) -> Vec<Thing> {
    let shift = |p: [f32; 3]| std::array::from_fn(|i| p[i] + at[i]);
    vec![
        thing("floor", shift([0.0, -0.5, 0.0]), [20.0, 0.5, 20.0]),
        thing("low", shift([0.0, 0.5, 0.0]), [2.0, 0.5, 0.25]),
    ]
}

/// What one spot shows, independent of where the world is: the place's facing, the spot along it to
/// the centimetre, whether it is over, and the exposure.
fn shape(engine: &Engine, found: &[CoverCandidate]) -> Vec<(i32, i32, i64, bool, Vec<u8>)> {
    found
        .iter()
        .map(|c| {
            let place = cover(engine).place(c.spot.place).expect("the place exists");
            (
                place.facing[0].round() as i32,
                place.facing[1].round() as i32,
                (f64::from(c.spot.along) * 100.0).round() as i64,
                c.over,
                c.exposure.iter().map(|e| e.hidden).collect(),
            )
        })
        .collect()
}

const CROUCHED: f32 = 0.7;
const STANDING: f32 = 1.6;

fn low_wall_threats() -> [(&'static str, [f32; 3]); 3] {
    [
        ("behind", [0.0, 1.6, 8.0]),
        ("beside", [10.0, 1.6, -0.7]),
        ("above", [0.0, 8.0, -0.7]),
    ]
}

#[test]
fn a_low_wall_hides_the_crouched_from_behind_only() {
    for origin in [[0.0; 3], [50_000.0, 0.0, 50_000.0]] {
        let engine = built(config(), &[], &low_wall(origin));
        for (name, at) in low_wall_threats() {
            let request = front_request(
                origin,
                vec![eye(at)],
                vec![at_height(CROUCHED), at_height(STANDING)],
            );
            let front = facing_plus_z(&engine, &ask(&engine, &request));
            assert!(front.len() >= 5, "{origin:?} {name}: {front:?}");
            for c in &front {
                let hidden: Vec<u8> = c.exposure.iter().map(|e| e.hidden).collect();
                let want = if name == "behind" { [1, 0] } else { [0, 0] };
                assert_eq!(hidden, want, "{origin:?} {name} {c:?}");
                assert!(c.over, "a standing body sees over the low wall: {c:?}");
                assert_eq!(c.held_by, None);
            }
        }
    }
}

#[test]
fn the_answer_is_the_same_far_from_the_origin() {
    let answer = |origin: [f32; 3]| {
        let engine = built(config(), &[], &low_wall(origin));
        let threats = low_wall_threats().map(|(_, at)| eye(at)).to_vec();
        let request = front_request(
            origin,
            threats,
            vec![at_height(CROUCHED), at_height(STANDING)],
        );
        let found = ask(&engine, &request);
        facing_plus_z(&engine, &found);
        shape(&engine, &found)
    };
    assert_eq!(answer([0.0; 3]), answer([50_000.0, 0.0, 50_000.0]));
}

#[test]
fn a_ledge_hides_by_how_far_below_the_eye_is() {
    // The wall stands on a deck whose edge is 0.25 m beyond it, over lower ground.
    for origin in [[0.0; 3], [50_000.0, 0.0, 50_000.0]] {
        ledge(origin);
    }
}

fn ledge(origin: [f32; 3]) {
    let shift = |p: [f32; 3]| std::array::from_fn(|i| p[i] + origin[i]);
    let things = [
        thing("deck", shift([0.0, -0.5, -1.5]), [3.0, 0.5, 2.0]),
        thing("low", shift([0.0, 0.5, 0.0]), [2.0, 0.5, 0.25]),
    ];
    let engine = built(config(), &[], &things);
    let hidden = |at: [f32; 3]| {
        let request = front_request(
            origin,
            vec![eye(at)],
            vec![at_height(CROUCHED), at_height(STANDING)],
        );
        let front = facing_plus_z(&engine, &ask(&engine, &request));
        let middle = front
            .iter()
            .min_by(|a, b| {
                (a.position[0] - origin[0])
                    .abs()
                    .total_cmp(&(b.position[0] - origin[0]).abs())
            })
            .unwrap();
        [middle.exposure[0].hidden, middle.exposure[1].hidden]
    };
    assert_eq!(
        hidden([0.0, -2.5, 8.0]),
        [1, 0],
        "only the crouched is hidden"
    );
    assert_eq!(
        hidden([0.0, -10.0, 8.0]),
        [1, 1],
        "from deeper, the standing too"
    );
}

#[test]
fn a_posture_reports_each_point_and_each_threat() {
    for origin in [[0.0; 3], [50_000.0, 0.0, 50_000.0]] {
        postures_and_threats(origin);
    }
}

fn postures_and_threats(origin: [f32; 3]) {
    let engine = built(config(), &[], &low_wall(origin));
    let two = vec![
        point([0.0, CROUCHED, 0.0], &["default"]),
        point([0.0, STANDING, 0.0], &["default"]),
    ];
    let open = vec![point([0.0, CROUCHED, 0.0], &[])];
    let threats = vec![eye([10.0, 1.6, -0.7]), eye([0.0, 1.6, 8.0])];
    let request = front_request(origin, threats, vec![two, open]);
    for c in facing_plus_z(&engine, &ask(&engine, &request)) {
        let hidden: Vec<u8> = c.exposure.iter().map(|e| e.hidden).collect();
        // Threat by posture; a point nothing blocks is never hidden.
        assert_eq!(hidden, [0, 0, 1, 0], "{c:?}");
    }
}

#[test]
fn a_bodys_own_collider_never_hides_it_nor_blinds_a_threat() {
    let layers = ["glass"];
    let posture = vec![point([0.0, STANDING, 0.0], &["default", "glass"])];
    let middle = |engine: &Engine, request: &CoverRequest| {
        facing_plus_z(engine, &ask(engine, request))
            .into_iter()
            .min_by(|a, b| a.position[0].abs().total_cmp(&b.position[0].abs()))
            .unwrap()
            .exposure[0]
            .hidden
    };
    // The asker's collider is around the spot.
    let mut things = low_wall([0.0; 3]);
    things.push(solid_thing(
        "asker",
        [0.0, 1.0, -0.7],
        [3.0, 1.0, 0.3],
        "glass",
    ));
    // Kinematic, off the cover layers, so that it takes no room from a place.
    let asker = things.last_mut().expect("the asker");
    asker.body = Body::new_kinematic();
    let engine = built(config(), &layers, &things);
    let mut request = front_request([0.0; 3], vec![eye([0.0, 1.6, 8.0])], vec![posture.clone()]);
    assert_eq!(middle(&engine, &request), 1);
    request.body = Some(entity(&engine, "asker"));
    assert_eq!(middle(&engine, &request), 0);
    // The threat's eye is inside its own collider.
    let mut things = low_wall([0.0; 3]);
    things.push(solid_thing(
        "helmet",
        [0.0, 1.6, 8.0],
        [0.3, 0.3, 0.3],
        "glass",
    ));
    let engine = built(config(), &layers, &things);
    let mut request = front_request([0.0; 3], vec![eye([0.0, 1.6, 8.0])], vec![posture]);
    assert_eq!(middle(&engine, &request), 1);
    request.threats[0].entity = Some(entity(&engine, "helmet"));
    assert_eq!(middle(&engine, &request), 0);
}

// --- leaning --------------------------------------------------------------------------------

/// A 2 m wall along x, and with `corner` a second one closing its `+x` end toward the standing side.
fn high_wall(corner: bool) -> Vec<Thing> {
    let mut things = vec![floor(), thing("high", [0.0, 1.0, 0.0], [2.0, 1.0, 0.25])];
    if corner {
        things.push(thing("side", [2.25, 1.0, -2.0], [0.25, 1.0, 2.0]));
    }
    things
}

fn front_of(engine: &Engine) -> ludion_cover::Place {
    let spot = cover(engine)
        .spot_at([0.0, 0.0, -0.7], 0.5)
        .expect("a spot");
    let place = cover(engine).place(spot.place).unwrap().clone();
    assert!(place.facing[1] > 0.99, "{place:?}");
    place
}

#[test]
fn a_lean_is_offered_at_the_end_spots_of_a_place_that_leans() {
    for corner in [false, true] {
        let engine = built(config(), &[], &high_wall(corner));
        let place = front_of(&engine);
        assert_eq!(place.moves.lean, [!corner, true], "{place:?}");
        let request = front_request(
            [0.0; 3],
            vec![eye([0.0, 1.6, 8.0])],
            vec![at_height(STANDING)],
        );
        let found: Vec<CoverCandidate> = ask(&engine, &request)
            .into_iter()
            .filter(|c| c.spot.place == place.id)
            .collect();
        let long = found.iter().map(|c| c.spot.along).fold(0.0, f32::max);
        assert!(
            found
                .iter()
                .any(|c| c.spot.along > 0.0 && c.spot.along < long)
        );
        for c in found {
            let exposure = c.exposure[0];
            assert_eq!(exposure.hidden, 1, "{c:?}");
            let at_a = (c.spot.along == 0.0 && !corner).then_some(0);
            let at_b = (c.spot.along == long).then_some(0);
            assert_eq!(exposure.lean, [at_a, at_b], "corner {corner}: {c:?}");
        }
    }
}

#[test]
fn a_lean_moves_the_sight_points_out_past_the_end() {
    let offset = [0.3, STANDING, 0.0];
    let posture = vec![point(offset, &["default", "glass"])];
    let reach = config().lean_reach;
    let engine = built(config(), &["glass"], &high_wall(false));
    let place = front_of(&engine);
    let spot = CoverSpot {
        place: place.id,
        along: 0.0,
    };
    let standing = cover(&engine).sight_point(spot, offset).unwrap();
    // Out past `a`, away from `b`.
    let out: [f32; 2] = [place.a[0] - place.b[0], place.a[2] - place.b[2]];
    let long = (out[0] * out[0] + out[1] * out[1]).sqrt();
    let leaned = [
        standing[0] + out[0] / long * reach,
        standing[1],
        standing[2] + out[1] / long * reach,
    ];
    let lean = |marker: Option<[f32; 3]>| {
        let mut things = high_wall(false);
        if let Some(at) = marker {
            let mut marker = solid_thing("marker", at, [0.04; 3], "glass");
            // Kinematic, off the cover layers, so that it takes no room from a place.
            marker.body = Body::new_kinematic();
            things.push(marker);
        }
        let engine = built(config(), &["glass"], &things);
        assert_eq!(front_of(&engine).id, place.id, "the marker moves no place");
        let request = front_request([0.0; 3], vec![eye([6.0, 1.6, 8.0])], vec![posture.clone()]);
        let found = ask(&engine, &request);
        found
            .iter()
            .find(|c| c.spot == spot)
            .expect("the end spot")
            .exposure[0]
    };
    assert_eq!(lean(None).lean[0], Some(0), "seen leaning");
    assert_eq!(
        lean(Some(leaned)).lean[0],
        Some(1),
        "the marker is on the leaned point"
    );
    assert_eq!(lean(Some(leaned)).hidden, 1);
    let beside = [leaned[0] + 0.2, leaned[1], leaned[2]];
    assert_eq!(lean(Some(beside)).lean[0], Some(0), "and only there");
}

// --- a door ---------------------------------------------------------------------------------

#[test]
fn a_door_hides_until_it_is_gone() {
    let door = || {
        let mut door = solid_thing("door", [0.0, 1.5, 4.0], [6.0, 1.5, 0.1], "glass");
        door.body = Body::new_kinematic();
        door
    };
    let mut things = low_wall([0.0; 3]);
    things.push(door());
    let mut engine = built(config(), &["glass"], &things);
    let posture = vec![point([0.0, STANDING, 0.0], &["glass"])];
    let request = front_request([0.0; 3], vec![eye([0.0, 1.6, 8.0])], vec![posture]);
    let hidden = |engine: &Engine| {
        let front = facing_plus_z(engine, &ask(engine, &request));
        front
            .iter()
            .map(|c| c.exposure[0].hidden)
            .collect::<Vec<_>>()
    };
    let rebuilds = cover(&engine).rebuilds();
    assert!(
        hidden(&engine).iter().all(|&h| h == 1),
        "{:?}",
        hidden(&engine)
    );
    let id = entity(&engine, "door");
    engine
        .world_mut()
        .get_mut::<Transform>(id)
        .unwrap()
        .unwrap()
        .translation = [30.0, 1.5, 4.0];
    engine.advance_live();
    assert!(hidden(&engine).iter().all(|&h| h == 0), "moved aside");
    engine
        .world_mut()
        .get_mut::<Transform>(id)
        .unwrap()
        .unwrap()
        .translation = [0.0, 1.5, 4.0];
    engine.advance_live();
    assert!(hidden(&engine).iter().all(|&h| h == 1), "closed again");
    engine.world_mut().despawn(id).unwrap();
    engine.advance_live();
    assert!(hidden(&engine).iter().all(|&h| h == 0), "despawned");
    assert_eq!(cover(&engine).rebuilds(), rebuilds);
}

// --- against perception ---------------------------------------------------------------------

fn random(rng: &mut DeterministicRng, low: f32, high: f32) -> f32 {
    low + (high - low) * rng.next_f32()
}

fn random_boxes(rng: &mut DeterministicRng, count: usize, layers: &[&'static str]) -> Vec<Thing> {
    let mut things = vec![floor()];
    for i in 0..count {
        let half = [
            random(rng, 0.2, 2.0),
            random(rng, 0.25, 1.2),
            random(rng, 0.2, 0.6),
        ];
        let at = [random(rng, -8.0, 8.0), half[1], random(rng, -8.0, 8.0)];
        let layer = layers[i % layers.len()];
        let mut box_ = solid_thing("box", at, half, layer);
        box_.yaw = random(rng, 0.0, 360.0);
        things.push(box_);
    }
    things
}

fn random_posture(rng: &mut DeterministicRng) -> Vec<SightPoint> {
    let count = 1 + rng.gen_range_u32(0..3);
    (0..count)
        .map(|_| {
            let offset = [
                random(rng, -0.5, 0.5),
                random(rng, 0.1, 1.8),
                random(rng, -0.5, 0.5),
            ];
            let layers: &[&str] = match rng.gen_range_u32(0..5) {
                0 => &[],
                1 => &["default"],
                2 => &["glass"],
                _ => &["glass", "default"],
            };
            point(offset, layers)
        })
        .collect()
}

#[test]
fn hidden_agrees_with_perception() {
    let (mut hidden_bits, mut seen_bits, mut leaned, mut helmets) = (0u32, 0u32, 0u32, 0u32);
    for seed in 0..30 {
        let mut rng = DeterministicRng::new(1000 + seed);
        let mut engine = builder(config())
            .perception(PerceptionConfig {
                classes: vec!["player".into()],
                ..Default::default()
            })
            .system("perception_update", perception_update)
            .build()
            .expect("boots");
        engine.load_inline_scene(&empty_scene(&["glass"])).unwrap();
        for thing in random_boxes(&mut rng, 14, &["default", "default", "glass"]) {
            spawn(&mut engine, &thing);
        }
        let mut threats = Vec::new();
        for t in 0..2 {
            let at = [
                random(&mut rng, -12.0, 12.0),
                random(&mut rng, 0.2, 4.0),
                random(&mut rng, -12.0, 12.0),
            ];
            let world = engine.world_mut();
            let id = world.spawn();
            let transform = Transform {
                translation: at,
                ..Transform::default()
            };
            world.insert(id, transform).unwrap();
            let perceiver: Perceiver = serde_json::from_value(serde_json::json!({
                "eye": [0.0, 0.0, 0.0],
                "sight": [{
                    "range": 500.0,
                    "half_angle_deg": 180.0,
                    "vertical_half_angle_deg": 90.0,
                }],
            }))
            .unwrap();
            world.insert(id, perceiver).unwrap();
            if (seed + t) % 2 == 0 {
                helmets += 1;
                let collider = Collider {
                    shape: Shape::Box {
                        half_extents: [0.3; 3],
                    },
                    body: Body::new_static(),
                    layer: Some("glass".into()),
                    sensor: false,
                };
                world.insert(id, collider).unwrap();
            }
            threats.push(CoverThreat {
                eye: at,
                entity: Some(id),
            });
        }
        settle(&mut engine);

        let postures = vec![random_posture(&mut rng), random_posture(&mut rng)];
        let mut request = CoverRequest::new(
            [
                random(&mut rng, -5.0, 5.0),
                0.0,
                random(&mut rng, -5.0, 5.0),
            ],
            [-15.0, -1.0, -15.0],
            [15.0, 3.0, 15.0],
            threats.clone(),
            postures.clone(),
        );
        request.max_results = 24;
        request.spacing = 0.8;
        let found = ask(&engine, &request);
        assert!(!found.is_empty(), "seed {seed}: no spot");

        // One target at the origin per (candidate, posture, stance), its points in the world.
        let reach = config().lean_reach;
        let mut targets = Vec::new();
        for (c, candidate) in found.iter().enumerate() {
            for (p, posture) in postures.iter().enumerate() {
                for (stance, shift) in [None, Some((0, -reach)), Some((1, reach))]
                    .into_iter()
                    .enumerate()
                {
                    let end = shift.map(|(end, _)| end);
                    if end.is_some_and(|e| candidate.exposure[p].lean[e].is_none()) {
                        continue;
                    }
                    let points: Vec<serde_json::Value> = posture
                        .iter()
                        .map(|point| {
                            let mut offset = point.offset;
                            offset[0] += shift.map_or(0.0, |(_, x)| x);
                            let at = cover(&engine).sight_point(candidate.spot, offset).unwrap();
                            serde_json::json!({
                                "offset": at,
                                "blocked_by": point.blocked_by.as_slice(),
                            })
                        })
                        .collect();
                    let target: SightTarget = serde_json::from_value(serde_json::json!({
                        "class": "player",
                        "points": points,
                    }))
                    .unwrap();
                    let world = engine.world_mut();
                    let id = world.spawn();
                    world.insert(id, Transform::default()).unwrap();
                    world.insert(id, target).unwrap();
                    targets.push((c, p, stance, posture.len(), id));
                }
            }
        }
        engine.advance_live();
        let results = engine.world().resource::<PerceptionResults>().unwrap();
        for (c, p, stance, points, target) in targets {
            for (t, threat) in threats.iter().enumerate() {
                let sample = results
                    .sight(threat.entity.unwrap())
                    .iter()
                    .find(|s| s.target == target)
                    .unwrap_or_else(|| panic!("seed {seed}: the target is not in the zone"));
                let mask = u8::MAX >> (8 - points);
                let exposure = found[c].exposure[t * postures.len() + p];
                let got = match stance {
                    0 => exposure.hidden,
                    s => exposure.lean[s - 1].unwrap(),
                };
                assert_eq!(
                    got,
                    !sample.points_visible & mask,
                    "seed {seed} candidate {c} threat {t} posture {p} stance {stance}"
                );
                hidden_bits += got.count_ones();
                seen_bits += (!got & mask).count_ones();
                leaned += u32::from(stance > 0);
            }
        }
    }
    assert!(
        hidden_bits > 200 && seen_bits > 200,
        "{hidden_bits} {seen_bits}"
    );
    assert!(leaned > 100 && helmets > 10, "{leaned} {helmets}");
}

// --- routes ---------------------------------------------------------------------------------

fn nav_config() -> NavConfig {
    NavConfig {
        origin: [-20.0, -20.0],
        cell_size: 0.5,
        nx: 80,
        nz: 80,
        ..NavConfig::default()
    }
}

/// An engine with cover and a nav grid, both built.
fn walking(things: &[Thing]) -> Engine {
    walking_on(nav_config(), things)
}

fn walking_on(nav: NavConfig, things: &[Thing]) -> Engine {
    let mut engine = builder(config())
        .nav(nav)
        .system("nav_update", nav_update)
        .build()
        .expect("boots");
    engine.load_inline_scene(&empty_scene(&["glass"])).unwrap();
    for thing in things {
        spawn(&mut engine, thing);
    }
    settle(&mut engine);
    engine
}

fn walked(engine: &Engine, from: [f32; 3], to: [f32; 3]) -> Option<f32> {
    let request = PathRequest {
        partial: false,
        max_expanded: 1_000_000,
        ..PathRequest::new(from, to)
    };
    let path = nav_path(engine.world(), &request).expect("a path request");
    (path.status == PathStatus::Complete).then_some(path.cost)
}

fn neighbours(
    engine: &Engine,
    spot: CoverSpot,
    max_distance: f32,
    class: Option<&str>,
) -> Vec<CoverNeighbour> {
    cover_neighbours(engine.world(), spot, max_distance, class).expect("a valid request")
}

fn ordered(list: &[CoverNeighbour]) {
    let keys: Vec<(f32, u64, f32)> = list
        .iter()
        .map(|n| (n.cost.unwrap_or(n.distance), n.spot.place, n.spot.along))
        .collect();
    assert!(
        keys.windows(2).all(|w| {
            w[0].0
                .total_cmp(&w[1].0)
                .then(w[0].1.cmp(&w[1].1))
                .then(w[0].2.total_cmp(&w[1].2))
                .is_lt()
        }),
        "{keys:?}"
    );
}

fn long_of(place: &ludion_cover::Place) -> f32 {
    let [x, z] = [place.b[0] - place.a[0], place.b[2] - place.a[2]];
    ludion_core::math::sqrt(x * x + z * z)
}

#[test]
fn neighbours_match_a_path_to_every_sample() {
    let (mut compared, mut dropped) = (0, 0);
    for seed in 0..4 {
        let mut rng = DeterministicRng::new(77 + seed);
        let engine = walking(&random_boxes(&mut rng, 9, &["default"]));
        let places = cover(&engine).places().to_vec();
        assert!(places.len() > 4);
        let cell = nav_config().cell_size;
        for own in places.iter().step_by(places.len() / 3) {
            let spot = CoverSpot {
                place: own.id,
                along: long_of(own) * 0.5,
            };
            let origin = own.at(spot.along);
            let max = 9.0;
            let found = neighbours(&engine, spot, max, Some(""));
            ordered(&found);
            for place in &places {
                if place.id == own.id {
                    assert!(found.iter().all(|n| n.spot.place != own.id));
                    continue;
                }
                let long = long_of(place);
                let samples: Vec<(f32, f32)> = (0..)
                    .map(|k| k as f32 * cell)
                    .take_while(|&a| a < long)
                    .chain([long])
                    .filter_map(|a| walked(&engine, origin, place.at(a)).map(|c| (a, c)))
                    .collect();
                let least = samples.iter().map(|s| s.1).fold(f32::INFINITY, f32::min);
                let answer = found.iter().find(|n| n.spot.place == place.id);
                if (least - max).abs() < 1e-3 {
                    continue;
                }
                if least > max {
                    assert_eq!(answer, None, "seed {seed}: {least} over {max}");
                    dropped += 1;
                    continue;
                }
                let answer = answer.unwrap_or_else(|| panic!("seed {seed}: missing, {least}"));
                let cost = answer.cost.expect("a route cost");
                assert!(
                    (cost - least).abs() < 1e-4,
                    "seed {seed}: {cost} vs {least}"
                );
                let first = samples.iter().find(|s| s.1 <= least + 1e-4).unwrap().0;
                assert_eq!(answer.spot.along, first, "seed {seed}: {samples:?}");
                assert_eq!(answer.position, place.at(first));
                compared += 1;
            }
            // Without a class: the straight distance to the line.
            let straight = neighbours(&engine, spot, max, None);
            ordered(&straight);
            for place in places.iter().filter(|p| p.id != own.id) {
                let long = long_of(place);
                let scan = (0..=2000)
                    .map(|k| {
                        let at = place.at(long * k as f32 / 2000.0);
                        let d: [f32; 3] = std::array::from_fn(|i| at[i] - origin[i]);
                        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
                    })
                    .fold(f32::INFINITY, f32::min);
                match straight.iter().find(|n| n.spot.place == place.id) {
                    Some(n) => {
                        assert_eq!(n.cost, None);
                        assert!((n.distance - scan).abs() < 0.01, "{} vs {scan}", n.distance);
                    }
                    None => assert!(scan > max - 0.01, "seed {seed}: missing at {scan}"),
                }
            }
        }
    }
    assert!(compared > 30 && dropped > 5, "{compared} {dropped}");
}

/// A crate inside a closed ring of walls, and a wall outside it.
fn ringed() -> Vec<Thing> {
    let mut things = vec![
        floor(),
        thing("crate", [0.0, 0.5, 0.0], [1.0, 0.5, 0.5]),
        thing("outer", [0.0, 0.5, 12.0], [2.0, 0.5, 0.25]),
    ];
    for (at, half) in [
        ([0.0, 1.5, 5.0], [5.3, 1.5, 0.3]),
        ([0.0, 1.5, -5.0], [5.3, 1.5, 0.3]),
        ([5.0, 1.5, 0.0], [0.3, 1.5, 5.3]),
        ([-5.0, 1.5, 0.0], [0.3, 1.5, 5.3]),
    ] {
        things.push(thing("ring", at, half));
    }
    things
}

fn on_crate(engine: &Engine, place: u64) -> bool {
    let id = entity(engine, "crate");
    cover(engine).place(place).unwrap().sources.contains(&id)
}

#[test]
fn a_walled_off_place_is_not_a_neighbour_on_a_grid() {
    let engine = walking(&ringed());
    let spot = cover(&engine)
        .spot_at([0.0, 0.0, 11.3], 1.0)
        .expect("beside the outer wall");
    let without = neighbours(&engine, spot, 40.0, None);
    assert!(without.iter().any(|n| on_crate(&engine, n.spot.place)));
    let with = neighbours(&engine, spot, 40.0, Some(""));
    assert!(!with.is_empty());
    assert!(
        with.iter().all(|n| !on_crate(&engine, n.spot.place)),
        "{with:?}"
    );
}

fn outside_request() -> CoverRequest {
    let mut request = CoverRequest::new(
        [0.0, 0.0, 9.0],
        [-15.0, -1.0, -15.0],
        [15.0, 3.0, 15.0],
        vec![eye([0.0, 1.6, 20.0])],
        vec![at_height(CROUCHED)],
    );
    request.max_results = 256;
    request.spacing = 1.5;
    request
}

#[test]
fn a_candidates_cost_is_the_walking_distance() {
    let engine = walking(&ringed());
    let mut request = outside_request();
    let all = ask(&engine, &request);
    assert!(all.iter().any(|c| on_crate(&engine, c.spot.place)));
    assert!(all.iter().all(|c| c.cost.is_none()));

    request.class = Some(String::new());
    let walkable = ask(&engine, &request);
    assert!(walkable.len() > 10, "{}", walkable.len());
    assert!(walkable.iter().all(|c| !on_crate(&engine, c.spot.place)));
    for c in &walkable {
        let want = nav_distance(engine.world(), request.from, c.position, "")
            .unwrap()
            .expect("reachable");
        let cost = c.cost.expect("a cost");
        assert!((cost - want).abs() < 1e-3, "{cost} vs {want}");
    }
    let reachable = all
        .iter()
        .filter(|c| {
            nav_distance(engine.world(), request.from, c.position, "")
                .unwrap()
                .is_some()
        })
        .count();
    assert_eq!(walkable.len(), reachable);

    let mut costs: Vec<f32> = walkable.iter().filter_map(|c| c.cost).collect();
    costs.sort_by(f32::total_cmp);
    request.max_cost = costs[costs.len() / 2];
    let cheap = ask(&engine, &request);
    let want: Vec<&CoverCandidate> = walkable
        .iter()
        .filter(|c| c.cost.unwrap() <= request.max_cost)
        .collect();
    assert!(!cheap.is_empty() && cheap.len() < walkable.len());
    assert_eq!(cheap.iter().collect::<Vec<_>>(), want);

    // No grid: no cost and nothing dropped.
    let engine = built(config(), &["glass"], &ringed());
    let mut request = outside_request();
    let plain = ask(&engine, &request);
    request.class = Some(String::new());
    let gridless = ask(&engine, &request);
    assert!(!gridless.is_empty());
    assert_eq!(gridless, plain);
    assert!(gridless.iter().all(|c| c.cost.is_none()));
}

// --- the early stop and the scratch ---------------------------------------------------------

/// A crate at `at` inside a closed ring of walls, `half` from its centre to each wall.
fn ring(at: [f32; 2], half: f32) -> Vec<Thing> {
    let [x, z] = at;
    let mut things = vec![thing("crate", [x, 0.5, z], [0.3, 0.5, 0.3])];
    for (dx, dz, sx, sz) in [
        (0.0, half, half + 0.2, 0.2),
        (0.0, -half, half + 0.2, 0.2),
        (half, 0.0, 0.2, half + 0.2),
        (-half, 0.0, 0.2, half + 0.2),
    ] {
        things.push(thing("ring", [x + dx, 1.5, z + dz], [sx, 1.5, sz]));
    }
    things
}

#[test]
fn a_costed_answer_is_the_first_reachable_spots_by_distance() {
    let (mut answered, mut unreachable, mut costly, mut cut) = (0, 0, 0, 0);
    for seed in 0..30 {
        let mut rng = DeterministicRng::new(500 + seed);
        let mut things = vec![floor()];
        // Every third scene has no ring, so nothing unreachable keeps its search from stopping early.
        for _ in 0..if seed % 3 == 1 { 0 } else { 2 } {
            let at = [random(&mut rng, -10.0, 10.0), random(&mut rng, -10.0, 10.0)];
            things.extend(ring(at, random(&mut rng, 1.5, 2.5)));
        }
        things.extend(random_boxes(&mut rng, 4, &["default"]).into_iter().skip(1));
        let engine = walking(&things);

        let from = [
            random(&mut rng, -12.0, 12.0),
            0.0,
            random(&mut rng, -12.0, 12.0),
        ];
        let mut request = CoverRequest::new(
            from,
            [-15.0, -1.0, -15.0],
            [15.0, 3.0, 15.0],
            vec![eye([0.0, 1.6, 18.0])],
            vec![at_height(CROUCHED)],
        );
        request.spacing = 2.5;
        request.max_results = 256;
        let all = ask(&engine, &request);
        assert!(
            !all.is_empty() && all.len() < 256,
            "seed {seed}: {}",
            all.len()
        );

        request.class = Some(String::new());
        request.max_results = if seed % 2 == 0 {
            1 + rng.gen_range_u32(0..6)
        } else {
            1 + rng.gen_range_u32(0..60)
        };
        if seed % 3 != 0 {
            request.max_cost = random(&mut rng, 4.0, 30.0);
        }
        let found = ask(&engine, &request);

        let mut want: Vec<(CoverCandidate, f32)> = Vec::new();
        for candidate in &all {
            if want.len() == request.max_results as usize {
                cut += 1;
                break;
            }
            match nav_distance(engine.world(), from, candidate.position, "").unwrap() {
                Some(cost) if cost <= request.max_cost => want.push((candidate.clone(), cost)),
                Some(_) => costly += 1,
                None => unreachable += 1,
            }
        }
        assert_eq!(found.len(), want.len(), "seed {seed}");
        for (got, (candidate, cost)) in found.into_iter().zip(want) {
            let had = got.cost.expect("a cost");
            assert!((had - cost).abs() < 1e-4, "seed {seed}: {had} vs {cost}");
            assert_eq!(
                CoverCandidate { cost: None, ..got },
                candidate,
                "seed {seed}"
            );
            answered += 1;
        }
    }
    assert!(answered > 300, "{answered}");
    assert!(
        unreachable > 50 && costly > 50 && cut > 5,
        "{unreachable} {costly} {cut}"
    );
}

#[test]
fn a_near_spot_behind_a_long_wall_is_not_lost_to_cheaper_far_ones() {
    // The crate just behind the wall is the nearest spot and needs a detour; the crate past the
    // wall's end is farther, cheaper, and earlier among the places (lower x).
    let engine = walking(&[
        floor(),
        thing("wall", [7.0, 1.5, 2.0], [13.0, 1.5, 0.2]),
        thing("behind", [3.0, 0.5, 4.5], [0.5, 0.5, 0.5]),
        thing("open", [-12.0, 0.5, 4.5], [0.5, 0.5, 0.5]),
    ]);
    // The region leaves the wall's own spots out.
    let mut request = CoverRequest::new(
        [0.0; 3],
        [-20.0, -1.0, 3.0],
        [20.0, 3.0, 20.0],
        vec![eye([0.0, 1.6, 18.0])],
        vec![at_height(CROUCHED)],
    );
    request.max_results = 256;
    let all = ask(&engine, &request);
    let cost = |c: &CoverCandidate| {
        nav_distance(engine.world(), [0.0; 3], c.position, "")
            .unwrap()
            .expect("reachable")
    };
    let nearest = cost(&all[0]);
    assert!(all[0].position[0] > 0.0);
    assert!(
        all.iter()
            .any(|c| c.position[0] < 0.0 && cost(c) < nearest - 1.0)
    );

    request.class = Some(String::new());
    for max_results in [1, 2] {
        request.max_results = max_results;
        let found = ask(&engine, &request);
        assert_eq!(found.len(), max_results as usize);
        for (got, want) in found.into_iter().zip(&all) {
            assert!((got.cost.expect("a cost") - cost(want)).abs() < 1e-4);
            assert_eq!(&CoverCandidate { cost: None, ..got }, want);
        }
    }
}

/// The nodes a search from `from` can reach on the engine's grid.
fn reachable_nodes(engine: &Engine, from: [f32; 3]) -> u32 {
    let nav = engine.world().resource::<Nav>().expect("nav is on");
    let grid = nav.grid().expect("a grid");
    let start = nearest_node(grid, from, 1.0).expect("on the grid");
    let all: Vec<NodeId> = (0..grid.node_count() as u32).map(NodeId).collect();
    let mut scratch = RouteScratch::default();
    route_costs(
        grid,
        nav.links(),
        start,
        &all,
        all.len() + 1,
        f32::INFINITY,
        &mut scratch,
    );
    scratch.settled()
}

/// An 80 m grid at 0.5 m.
fn wide_config() -> NavConfig {
    NavConfig {
        origin: [-40.0, -40.0],
        nx: 160,
        nz: 160,
        ..nav_config()
    }
}

/// A costed query among crates near `from` and `extra`: whether a spot with no route sorts before
/// the cut, the nodes the search settled and the nodes it could reach.
fn settled_among(from: [f32; 3], extra: Vec<Thing>, max_results: u32) -> (bool, u32, u32) {
    let mut things = vec![thing("floor", [0.0, -0.5, 0.0], [45.0, 0.5, 45.0])];
    for [x, z] in [[0.0, 4.0], [0.0, -4.0], [-4.0, 0.0], [-7.0, 6.0]] {
        things.push(thing(
            "near",
            [from[0] + x, 0.5, from[2] + z],
            [0.5, 0.5, 0.5],
        ));
    }
    things.extend(extra);
    let engine = walking_on(wide_config(), &things);
    let mut request = CoverRequest::new(
        from,
        [-44.0, -1.0, -44.0],
        [44.0, 3.0, 44.0],
        vec![eye([0.0, 1.6, 20.0])],
        vec![at_height(CROUCHED)],
    );
    request.max_results = max_results;
    let plain = ask(&engine, &request);
    request.class = Some(String::new());
    let found = ask(&engine, &request);
    let settled = route_search_settled();
    assert_eq!(found.len(), max_results as usize);
    let blocked = plain.iter().any(|p| found.iter().all(|c| c.spot != p.spot));
    (blocked, settled, reachable_nodes(&engine, from))
}

#[test]
fn the_route_search_stops_once_the_answer_is_known() {
    // A ringed crate far past the cut: its spots never hold the search (207 of 25392 nodes
    // settled when written).
    let (blocked, settled, reachable) = settled_among([0.0; 3], ring([22.0, 22.0], 2.5), 8);
    assert!(!blocked);
    assert!(reachable > 20_000, "{reachable}");
    assert!(settled * 20 < reachable, "{settled} of {reachable}");

    // The same ring among the near crates: a spot with no route before the cut floods.
    let (blocked, settled, reachable) = settled_among([0.0; 3], ring([4.0, 0.0], 2.5), 30);
    assert!(blocked);
    assert_eq!(settled, reachable);

    // A crate beyond the grid's edge, nearer than the cut: its spots snap to no node, so they are
    // known to have no route and hold nothing.
    let outside = vec![thing("outside", [42.5, 0.5, 0.0], [0.4, 0.5, 0.4])];
    let (blocked, settled, reachable) = settled_among([38.0, 0.0, 0.0], outside, 16);
    assert!(blocked);
    assert!(settled * 10 < reachable, "{settled} of {reachable}");
}

#[test]
fn a_reused_scratch_never_changes_an_answer() {
    let nav = |nx: u32| NavConfig {
        nx,
        nz: nx,
        classes: vec![
            NavClass {
                name: "small".into(),
                radius: 0.3,
                ..NavClass::default()
            },
            NavClass {
                name: "big".into(),
                radius: 0.9,
                ..NavClass::default()
            },
        ],
        ..nav_config()
    };
    let things = ringed();
    let run = |threads: usize| {
        par::with_threads(threads, || {
            let engine = walking_on(nav(80), &things);
            let other = walking_on(nav(64), &things);
            let mut request = outside_request();
            request.max_results = 12;
            request.class = Some("small".into());
            let first = ask(&engine, &request);
            assert!(first.len() == 12, "{}", first.len());
            let spot = first[0].spot;
            let around = neighbours(&engine, spot, 30.0, Some("big"));
            assert!(!around.is_empty());
            let elsewhere = ask(&other, &request);
            assert!(!elsewhere.is_empty());
            for _ in 0..3 {
                assert_eq!(ask(&engine, &request), first);
                assert_eq!(neighbours(&engine, spot, 30.0, Some("big")), around);
                assert_eq!(ask(&other, &request), elsewhere);
            }

            // Sixteen askers at once, each on a thread with a scratch of its own history.
            let requests: Vec<CoverRequest> = (0..16)
                .map(|i| {
                    let mut one = request.clone();
                    one.from = [-8.0 + i as f32, 0.0, 9.0];
                    one.max_results = 1 + i;
                    one
                })
                .collect();
            let alone: Vec<_> = requests.iter().map(|r| ask(&engine, r)).collect();
            let world = engine.world();
            let together = par::par_map_chunks(&requests, 1, |_, one| {
                cover_candidates(world, &one[0]).expect("a valid request")
            });
            assert_eq!(together, alone);
            (first, around, elsewhere, alone)
        })
    };
    assert_eq!(run(8), run(1));
}

// --- many agents at once --------------------------------------------------------------------

/// What an asking agent holds besides where it stands: its two threats' eyes.
#[derive(Serialize, Deserialize, JsonSchema)]
pub(crate) struct Asker {
    pub(crate) threats: [[f32; 3]; 2],
}

pub(crate) type Answers = Vec<(EntityId, Result<Vec<CoverCandidate>, Diagnostic>)>;

/// Rows per chunk, so part of the determinism contract.
const CHUNK: usize = 4;

/// Every [`Asker`]'s query, issued over `par` and folded back in agent order.
pub(crate) fn ask_all(
    world: &World,
    request: impl Fn([f32; 3], &Asker) -> CoverRequest + Sync,
) -> Answers {
    world.par_join_fold::<(&Asker, &Transform), Answers, Answers>(
        CHUNK,
        |rows| {
            rows.map(|(id, (asker, at))| {
                let request = request(at.translation, asker);
                (id, cover_candidates(world, &request))
            })
            .collect()
        },
        Vec::new(),
        |mut all, part| {
            all.extend(part);
            all
        },
    )
}

pub(crate) fn spawn_asker(engine: &mut Engine, from: [f32; 3], asker: Asker) -> EntityId {
    let world = engine.world_mut();
    let id = world.spawn();
    let at = Transform {
        translation: from,
        ..Transform::default()
    };
    world.insert(id, at).unwrap();
    world.insert(id, asker).unwrap();
    id
}

#[test]
fn queries_issued_in_parallel_answer_as_the_serial_ones() {
    let mut rng = DeterministicRng::new(41);
    let mut engine = walking(&random_boxes(&mut rng, 12, &["default"]));
    let request = |from: [f32; 3], asker: &Asker| {
        let mut request = CoverRequest::new(
            from,
            [-15.0, -1.0, -15.0],
            [15.0, 3.0, 15.0],
            asker.threats.map(eye).to_vec(),
            vec![at_height(CROUCHED), at_height(STANDING)],
        );
        request.class = Some(String::new());
        request
    };
    let mut alone = Answers::new();
    for _ in 0..12 {
        let from = [
            random(&mut rng, -12.0, 12.0),
            0.0,
            random(&mut rng, -12.0, 12.0),
        ];
        let threats = std::array::from_fn(|_| {
            [
                random(&mut rng, -15.0, 15.0),
                1.6,
                random(&mut rng, -15.0, 15.0),
            ]
        });
        let asked = request(from, &Asker { threats });
        let id = spawn_asker(&mut engine, from, Asker { threats });
        alone.push((id, cover_candidates(engine.world(), &asked)));
    }
    for (_, answer) in &alone {
        let found = answer.as_ref().expect("a valid request");
        assert!(!found.is_empty() && found.iter().all(|c| c.cost.is_some()));
    }
    for threads in [1, 8] {
        par::with_threads(threads, || {
            // Twice, so the second runs on warm route scratches.
            for _ in 0..2 {
                assert_eq!(ask_all(engine.world(), request), alone, "{threads} threads");
            }
        });
    }
}

// --- determinism, order and bounds ----------------------------------------------------------

#[test]
fn the_answers_do_not_depend_on_threads_or_spawn_order() {
    let run = |threads: usize, shuffle: bool| {
        par::with_threads(threads, || {
            let mut things = ringed();
            if shuffle {
                things[1..].reverse();
                things.swap(1, 3);
            }
            let engine = walking(&things);
            let mut request = outside_request();
            request.class = Some(String::new());
            let found = ask(&engine, &request);
            assert!(!found.is_empty());
            let spot = found[0].spot;
            (found, neighbours(&engine, spot, 30.0, Some("")))
        })
    };
    let one = run(1, false);
    assert!(!one.1.is_empty());
    assert_eq!(run(8, false), one);
    assert_eq!(run(8, true), one);
}

#[test]
fn candidates_are_the_nearest_by_distance_place_and_along() {
    let things = [
        floor(),
        thing("long", [0.0, 0.75, 0.0], [10.4, 0.75, 0.25]),
        thing("short", [0.0, 0.75, 8.0], [0.55, 0.75, 0.25]),
    ];
    let engine = built(config(), &[], &things);
    let mut request = CoverRequest::new(
        [0.0, 0.0, -3.0],
        [-20.0, -1.0, -20.0],
        [20.0, 3.0, 20.0],
        vec![eye([0.0, 1.6, 8.0])],
        vec![at_height(CROUCHED)],
    );
    request.max_results = 256;
    let all = ask(&engine, &request);
    let keys: Vec<(f32, u64, f32)> = all
        .iter()
        .map(|c| (c.distance, c.spot.place, c.spot.along))
        .collect();
    assert!(
        keys.windows(2).all(|w| w[0]
            .0
            .total_cmp(&w[1].0)
            .then(w[0].1.cmp(&w[1].1))
            .then(w[0].2.total_cmp(&w[1].2))
            .is_lt()),
        "{keys:?}"
    );
    assert!(all.len() > 30 && all.len() < 256, "{}", all.len());
    // The order is not the order of the places.
    assert!(all.windows(2).any(|w| w[0].spot.place > w[1].spot.place));
    request.max_results = 3;
    assert_eq!(ask(&engine, &request), all[..3]);

    let of = |at: [f32; 3]| {
        let spot = cover(&engine).spot_at(at, 0.5).expect("a place");
        let place = cover(&engine).place(spot.place).unwrap();
        let mut alongs: Vec<f32> = all
            .iter()
            .filter(|c| c.spot.place == spot.place)
            .map(|c| c.spot.along)
            .collect();
        alongs.sort_by(f32::total_cmp);
        (long_of(place), alongs)
    };
    let (long, alongs) = of([0.0, 0.0, -0.7]);
    assert!((long - 20.0).abs() < 1e-3, "{long}");
    assert_eq!(alongs.len(), 21, "{alongs:?}");
    assert_eq!((alongs[0], alongs[20]), (0.0, long));
    let (long, alongs) = of([0.0, 0.0, 7.3]);
    assert!((long - 0.3).abs() < 1e-3, "{long}");
    assert_eq!(alongs, [0.0, long]);
}

// --- what cannot be asked -------------------------------------------------------------------

#[test]
fn each_unusable_field_is_reported_at_its_pointer() {
    let engine = walking(&low_wall([0.0; 3]));
    let good = || {
        let mut request = front_request(
            [0.0; 3],
            vec![eye([0.0, 1.6, 8.0])],
            vec![at_height(CROUCHED)],
        );
        request.class = Some(String::new());
        request
    };
    assert!(!ask(&engine, &good()).is_empty());
    let infinite = |mut r: CoverRequest| {
        (r.min, r.max) = ([-f32::INFINITY; 3], [f32::INFINITY; 3]);
        r.max_cost = f32::INFINITY;
        r
    };
    assert!(!ask(&engine, &infinite(good())).is_empty());
    let mut finest = good();
    finest.spacing = 0.05;
    assert!(!ask(&engine, &finest).is_empty());

    let failed = |engine: &Engine, request: &CoverRequest| {
        let error = cover_candidates(engine.world(), request).expect_err("refused");
        assert_eq!(error.code, DiagnosticCode::new("L4153"), "{error:?}");
        assert!(error.help.is_some(), "{error:?}");
        error.path.unwrap_or_default()
    };
    type Break = fn(&mut CoverRequest);
    let cases: [(&str, Break); 23] = [
        ("/from/1", |r| r.from[1] = f32::NAN),
        ("/from/0", |r| r.from[0] = f32::INFINITY),
        ("/min/2", |r| r.min[2] = f32::NAN),
        ("/max/0", |r| r.max[0] = f32::NAN),
        ("/max/1", |r| r.max[1] = r.min[1] - 1.0),
        ("/threats", |r| r.threats.clear()),
        ("/threats", |r| r.threats = vec![r.threats[0]; 9]),
        ("/threats/0/eye/2", |r| r.threats[0].eye[2] = f32::NAN),
        ("/postures", |r| r.postures.clear()),
        ("/postures", |r| r.postures = vec![r.postures[0].clone(); 9]),
        ("/postures/0", |r| r.postures[0].clear()),
        ("/postures/0", |r| {
            r.postures[0] = vec![r.postures[0][0].clone(); 9]
        }),
        ("/postures/0/0/offset/1", |r| {
            r.postures[0][0].offset[1] = f32::INFINITY
        }),
        ("/postures/0/0/blocked_by/1", |r| {
            r.postures[0][0].blocked_by = names(&["default", "glas"]);
        }),
        ("/spacing", |r| r.spacing = 0.0),
        ("/spacing", |r| r.spacing = 0.04),
        ("/spacing", |r| r.spacing = f32::NAN),
        ("/spacing", |r| r.spacing = f32::INFINITY),
        ("/max_cost", |r| r.max_cost = -1.0),
        ("/max_cost", |r| r.max_cost = f32::NAN),
        ("/max_results", |r| r.max_results = 0),
        ("/max_results", |r| r.max_results = 257),
        ("/class", |r| r.class = Some("giant".into())),
    ];
    for (path, spoil) in cases {
        let mut request = good();
        spoil(&mut request);
        assert_eq!(failed(&engine, &request), path);
    }
    let mut request = good();
    request.class = Some("giant".into());
    let help = cover_candidates(engine.world(), &request)
        .unwrap_err()
        .help
        .unwrap();
    assert!(help.contains("the nav config defines no class"), "{help}");
    assert!(help.contains("`NavConfig.classes`"), "{help}");

    let mut request = good();
    request.postures[0][0].blocked_by = names(&["glas"]);
    let error = cover_candidates(engine.world(), &request).unwrap_err();
    assert!(error.help.unwrap().contains("glass"));

    let spot = cover(&engine)
        .spot_at([0.0, 0.0, -0.7], 0.5)
        .expect("a spot");
    assert!(!neighbours(&engine, spot, f32::INFINITY, Some("")).is_empty());
    for (path, spot, max, class) in [
        (
            "/spot/place",
            CoverSpot {
                place: 1,
                along: 0.0,
            },
            5.0,
            None,
        ),
        (
            "/spot/along",
            CoverSpot {
                along: f32::NAN,
                ..spot
            },
            5.0,
            None,
        ),
        ("/max_distance", spot, -1.0, None),
        ("/max_distance", spot, f32::NAN, None),
        ("/class", spot, 5.0, Some("giant")),
    ] {
        let error = cover_neighbours(engine.world(), spot, max, class).expect_err(path);
        assert_eq!(error.code, DiagnosticCode::new("L4153"));
        assert_eq!(error.path.as_deref(), Some(path));
    }

    let bare = Engine::builder().build().expect("boots");
    assert!(bare.world().resource::<Cover>().is_none());
    assert_eq!(failed(&bare, &good()), "");
    let error = cover_neighbours(bare.world(), spot, 5.0, None).unwrap_err();
    assert_eq!(error.path.as_deref(), Some(""));
}
