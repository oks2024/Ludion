//! A bar of nine equal buttons that fills the window beside a fixed corner panel: the copyable pattern
//! for `UiSpan` and `UiSlot.grow`.
//!
//! The bar is a `UiGroup` anchored bottom-left whose `UiSpan { x: [24, 320] }` stretches it between the
//! two insets, with `UiLayout { direction: row }`. Each button is a nested group of width 1 with
//! `UiSlot { grow: 1 }`, so the nine share what the row has left and stay equal, and its `fill_group`
//! rect is its backdrop. A 280×64 group pinned bottom-right sits in the space the span leaves free. The
//! headless `main` prints the first and last button and the corner panel at 16:9, 21:9 and 4:3, with
//! three `ui_hit` results: on button 4, in the gap after it and on the corner.
//!
//! ```text
//! cargo run -p ludion --example ui_bar
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

pub fn game() -> EngineBuilder {
    Engine::builder()
}

/// The bar's entities: the group, then every button's backdrop in slot order, then the corner's.
pub struct Bar {
    pub bar: EntityId,
    pub backdrops: Vec<EntityId>,
    pub corner: EntityId,
}

fn spawn_with<C: Component>(world: &mut World, component: C) -> EntityId {
    let id = world.spawn_presentation();
    world.insert(id, component).unwrap();
    id
}

fn backdrop(world: &mut World, group: EntityId, color: [f32; 4]) -> EntityId {
    spawn_with(
        world,
        UiRect {
            color,
            fill_group: true,
            group: Some(group),
            ..UiRect::default()
        },
    )
}

/// Spawns the bar and the corner panel.
pub fn spawn_bar(world: &mut World) -> Bar {
    let bar = spawn_with(
        world,
        UiGroup {
            anchor: Anchor::BottomLeft,
            offset: [0.0, -24.0],
            size: [1.0, 64.0],
            ..UiGroup::default()
        },
    );
    world
        .insert(
            bar,
            UiSpan {
                x: Some([24.0, 320.0]),
                y: None,
            },
        )
        .unwrap();
    world
        .insert(
            bar,
            UiLayout {
                direction: UiLayoutDirection::Row,
                gap: 8.0,
                ..UiLayout::default()
            },
        )
        .unwrap();
    let backdrops = (0..9)
        .map(|order| {
            let button = spawn_with(
                world,
                UiGroup {
                    size: [1.0, 64.0],
                    group: Some(bar),
                    ..UiGroup::default()
                },
            );
            world.insert(button, UiSlot { order, grow: 1.0 }).unwrap();
            backdrop(world, button, [0.3, 0.5, 0.9, 1.0])
        })
        .collect();

    let panel = spawn_with(
        world,
        UiGroup {
            anchor: Anchor::BottomRight,
            offset: [-24.0, -24.0],
            size: [280.0, 64.0],
            ..UiGroup::default()
        },
    );
    let corner = backdrop(world, panel, [0.12, 0.14, 0.2, 0.9]);
    Bar {
        bar,
        backdrops,
        corner,
    }
}

// --- Headless demo `main` ------------------------------------------------------------------------

/// What the demo measures at one viewport.
#[derive(Debug)]
pub struct Frame {
    pub viewport: (u32, u32),
    pub button_0: [f32; 4],
    pub button_8: [f32; 4],
    pub corner: [f32; 4],
    /// `ui_hit` on button 4's backdrop at its centre.
    pub hit_button: bool,
    /// `ui_hit` on button 4's backdrop in the gap just right of it.
    pub hit_gap: bool,
    /// `ui_hit` on the corner panel's backdrop at its centre.
    pub hit_corner: bool,
}

/// Builds the bar and measures it at 1920×1080, 2520×1080 and 1440×1080. The button rects come from
/// `math::ui_layout` over the spanned width, with the slots' weights; `ui_hit` asks the extracted UI
/// itself, so it confirms the two agree.
pub fn run() -> Result<Vec<Frame>, String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .map_err(|ds| format!("{ds:?}"))?;
    let spawned = spawn_bar(engine.world_mut());
    let world = engine.world();
    let group = world
        .get::<UiGroup>(spawned.bar)
        .ok()
        .flatten()
        .ok_or("the bar is a group")?;
    let layout = world
        .get::<UiLayout>(spawned.bar)
        .ok()
        .flatten()
        .ok_or("the bar has a layout")?;
    let [left, right] = world
        .get::<UiSpan>(spawned.bar)
        .ok()
        .flatten()
        .and_then(|span| span.x)
        .ok_or("the bar spans its width")?;

    let now = SimTime::from_ticks(engine.frame().as_u64(), TickRate::DEFAULT);
    let mut frames = Vec::new();
    for viewport in [(1920, 1080), (2520, 1080), (1440, 1080)] {
        let scale = viewport.1 as f32 / 1080.0;
        // The span replaces the group's x placement; its y still comes from the anchor.
        let size = [viewport.0 as f32 / scale - left - right, group.size[1]];
        let slots = math::ui_layout(layout, size, &[[1.0, 64.0]; 9], &[1.0; 9]).slots;
        let origin = math::resolve_ui_rect(group.anchor, [left, group.offset[1]], size, viewport);
        let slot_px = |s: [f32; 4]| {
            [
                origin[0] + s[0] * scale,
                origin[1] + s[1] * scale,
                s[2] * scale,
                s[3] * scale,
            ]
        };
        let corner =
            math::resolve_ui_rect(Anchor::BottomRight, [-24.0, -24.0], [280.0, 64.0], viewport);
        let button_4 = slot_px(slots[4]);
        let centre = |r: [f32; 4]| [r[0] + r[2] * 0.5, r[1] + r[3] * 0.5];
        let gap = [button_4[0] + button_4[2] + 4.0 * scale, centre(button_4)[1]];
        let hit = |id, at| math::ui_hit(world, id, viewport, at, now);
        frames.push(Frame {
            viewport,
            button_0: slot_px(slots[0]),
            button_8: slot_px(slots[8]),
            corner,
            hit_button: hit(spawned.backdrops[4], centre(button_4)),
            hit_gap: hit(spawned.backdrops[4], gap),
            hit_corner: hit(spawned.corner, centre(corner)),
        });
    }
    Ok(frames)
}

fn main() -> ExitCode {
    match run() {
        Ok(frames) => {
            for frame in frames {
                println!("{frame:?}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
