//! Behavioral proof for the copyable bar example (`crates/ludion/examples/ui_bar.rs`): nine equal
//! buttons fill the spanned width beside the corner panel at 16:9, 21:9 and 4:3, and `ui_hit` agrees
//! with what is drawn.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/ui_bar.rs"]
#[allow(dead_code)]
mod example;

use example::run;

fn close(found: [f32; 4], expected: [f32; 4]) {
    assert!(
        found
            .iter()
            .zip(expected)
            .all(|(f, e)| (f - e).abs() < 1e-3),
        "{found:?} is not {expected:?}"
    );
}

#[test]
fn nine_equal_buttons_fill_the_width_beside_the_corner_panel() {
    let frames = run().expect("the example runs");
    // Canvas width, then the button width: the span leaves `width - 344`, less eight gaps of 8.
    let expected = [(1920, 168.0), (2520, 2112.0 / 9.0), (1440, 1032.0 / 9.0)];
    assert_eq!(frames.len(), expected.len());
    for (frame, (width, button)) in frames.iter().zip(expected) {
        assert_eq!(frame.viewport, (width, 1080));
        close(frame.button_0, [24.0, 992.0, button, 64.0]);
        close(
            frame.button_8,
            [24.0 + 8.0 * (button + 8.0), 992.0, button, 64.0],
        );
        close(frame.corner, [width as f32 - 304.0, 992.0, 280.0, 64.0]);
        assert!(frame.hit_button && !frame.hit_gap && frame.hit_corner);
    }
}
