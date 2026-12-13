//! What a config may hold.

use ludion_cover::{CoverConfig, Level};

fn refused(change: impl Fn(&mut CoverConfig), field: &str) {
    let mut config = CoverConfig::default();
    change(&mut config);
    let fault = config.validate().expect_err(field);
    assert_eq!(fault.field, field, "{fault}");
}

fn allowed(change: impl Fn(&mut CoverConfig), what: &str) {
    let mut config = CoverConfig::default();
    change(&mut config);
    assert_eq!(config.validate(), Ok(()), "{what}");
}

fn level(name: &str, height: f32) -> Level {
    Level {
        name: name.to_owned(),
        height,
    }
}

type Set = fn(&mut CoverConfig, f32);

#[test]
fn r10_every_field_has_a_range() {
    allowed(|_| {}, "the default");
    let above_zero: [(&str, Set, f32); 8] = [
        ("radius", |c, v| c.radius = v, 0.1),
        ("height", |c, v| c.height = v, 2.0),
        ("min_width", |c, v| c.min_width = v, 0.01),
        ("step_height", |c, v| c.step_height = v, 0.01),
        ("min_opening", |c, v| c.min_opening = v, 0.01),
        ("depth", |c, v| c.depth = v, 0.01),
        ("station_spacing", |c, v| c.station_spacing = v, 0.01),
        ("sight_height", |c, v| c.sight_height = v, 0.01),
    ];
    for (field, set, good) in above_zero {
        allowed(|c| set(c, good), field);
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            refused(|c| set(c, bad), field);
        }
    }
    let zero_or_above: [(&str, Set); 9] = [
        ("floor_gap", |c, v| c.floor_gap = v),
        ("join_gap", |c, v| c.join_gap = v),
        ("join_offset", |c, v| c.join_offset = v),
        ("level_tolerance", |c, v| c.level_tolerance = v),
        ("lean_reach", |c, v| c.lean_reach = v),
        ("over_height", |c, v| c.over_height = v),
        ("vault_height", |c, v| c.vault_height = v),
        ("vault_depth", |c, v| c.vault_depth = v),
        ("vault_drop", |c, v| c.vault_drop = v),
    ];
    for (field, set) in zero_or_above {
        allowed(|c| set(c, 0.0), field);
        for bad in [-0.01, f32::NAN, f32::INFINITY] {
            refused(|c| set(c, bad), field);
        }
    }
    let angles: [(&str, Set); 3] = [
        ("max_face_tilt_deg", |c, v| c.max_face_tilt_deg = v),
        ("max_slope_deg", |c, v| c.max_slope_deg = v),
        ("join_angle_deg", |c, v| c.join_angle_deg = v),
    ];
    for (field, set) in angles {
        allowed(|c| set(c, 0.0), field);
        allowed(|c| set(c, 80.0), field);
        for bad in [-0.1, 80.1, f32::NAN] {
            refused(|c| set(c, bad), field);
        }
    }
}

#[test]
fn r10_the_fields_agree_with_each_other() {
    // `height >= 2 * radius`; a step must then also fit under what is left.
    allowed(
        |c| {
            c.radius = 0.4;
            c.height = 1.2;
            c.sight_height = 1.1;
        },
        "a short body",
    );
    refused(|c| c.height = 0.7, "height");
    allowed(|c| c.sight_height = 1.8, "sight_height");
    refused(|c| c.sight_height = 1.81, "sight_height");
    allowed(|c| c.step_height = 0.99, "step_height");
    refused(|c| c.step_height = 1.0, "step_height");
    allowed(|c| c.level_tolerance = 0.79, "level_tolerance");
    refused(|c| c.level_tolerance = 0.8, "level_tolerance");

    allowed(|c| c.levels = vec![level("only", 1.0)], "one level");
    let many = |n: u8| {
        (0..n)
            .map(|i| level(&format!("l{i}"), 0.5 + f32::from(i)))
            .collect::<Vec<_>>()
    };
    allowed(|c| c.levels = many(8), "eight levels");
    refused(|c| c.levels = many(9), "levels");
    refused(|c| c.levels.clear(), "levels");
    refused(|c| c.levels = vec![level("", 1.0)], "levels");
    refused(
        |c| c.levels = vec![level("a", 1.0), level("a", 2.0)],
        "levels",
    );
    refused(
        |c| c.levels = vec![level("a", 1.0), level("b", 1.0)],
        "levels",
    );
    refused(
        |c| c.levels = vec![level("a", 2.0), level("b", 1.0)],
        "levels",
    );
    for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        refused(|c| c.levels = vec![level("a", bad)], "levels");
    }
}
