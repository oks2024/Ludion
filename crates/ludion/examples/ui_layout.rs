//! A 24-card grid and an order menu laid out by `UiLayout`: the copyable pattern for a panel whose
//! children sit in slots instead of each carrying its own offset.
//!
//! The grid is a `UiGroup` pinned top-left with `UiLayout { direction: grid, columns: 6, fit: both }`;
//! each card is a nested `UiGroup` whose `fill_group` rect is its backdrop. The menu is a column of five
//! buttons pinned bottom-right. `fit: both` sizes each panel to its content, so the anchors keep them in
//! their corners at any aspect. The headless `main` prints card 0, card 23 and the last button at 16:9
//! and 21:9 and three `ui_hit` results: inside card 23, in the gap beside it and on the button.
//!
//! ```text
//! cargo run -p ludion --example ui_layout
//! ```

use ludion::prelude::*;
use ludion_engine::components::ui::UiGroup;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

pub fn game() -> EngineBuilder {
    Engine::builder()
}

/// The panels' entities: every card's backdrop and every menu button, in spawn order.
pub struct Panels {
    pub backdrops: Vec<EntityId>,
    pub buttons: Vec<EntityId>,
}

fn spawn_with<C: Component>(world: &mut World, component: C) -> EntityId {
    let id = world.spawn_presentation();
    world.insert(id, component).unwrap();
    id
}

/// Spawns the card grid and the order menu.
pub fn spawn_panels(world: &mut World) -> Panels {
    let grid = spawn_with(
        world,
        UiGroup {
            anchor: Anchor::TopLeft,
            offset: [24.0, 24.0],
            ..UiGroup::default()
        },
    );
    world
        .insert(
            grid,
            UiLayout {
                direction: UiLayoutDirection::Grid,
                columns: 6,
                gap: 8.0,
                padding: 12.0,
                fit: UiLayoutFit::Both,
                ..UiLayout::default()
            },
        )
        .unwrap();
    let backdrops = (0..24)
        .map(|_| {
            let card = spawn_with(
                world,
                UiGroup {
                    size: [140.0, 180.0],
                    group: Some(grid),
                    ..UiGroup::default()
                },
            );
            spawn_with(
                world,
                UiRect {
                    color: [0.12, 0.14, 0.2, 0.9],
                    fill_group: true,
                    group: Some(card),
                    ..UiRect::default()
                },
            )
        })
        .collect();

    let menu = spawn_with(
        world,
        UiGroup {
            anchor: Anchor::BottomRight,
            offset: [-24.0, -24.0],
            ..UiGroup::default()
        },
    );
    world
        .insert(
            menu,
            UiLayout {
                gap: 4.0,
                padding: 12.0,
                fit: UiLayoutFit::Both,
                ..UiLayout::default()
            },
        )
        .unwrap();
    let buttons = (0..5)
        .map(|_| {
            spawn_with(
                world,
                UiRect {
                    size: [280.0, 48.0],
                    color: [0.3, 0.5, 0.9, 1.0],
                    group: Some(menu),
                    ..UiRect::default()
                },
            )
        })
        .collect();
    Panels { backdrops, buttons }
}

// --- Headless demo `main` ------------------------------------------------------------------------

/// What the demo measures at one viewport.
#[derive(Debug, PartialEq)]
pub struct Frame {
    pub viewport: (u32, u32),
    pub card_0: [f32; 4],
    pub card_23: [f32; 4],
    pub button_4: [f32; 4],
    /// `ui_hit` on card 23's backdrop at its centre.
    pub hit_card: bool,
    /// `ui_hit` on card 23's backdrop in the gap just left of it.
    pub hit_gap: bool,
    /// `ui_hit` on the last button at its centre.
    pub hit_button: bool,
}

/// Builds the panels and measures them at 1920×1080 and 2520×1080. The rects come from
/// `math::ui_layout` — the call extract makes for each laid-out group — placed with the groups'
/// anchors; `ui_hit` asks the extracted UI itself, so it confirms the two agree.
pub fn run() -> Result<Vec<Frame>, String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .map_err(|ds| format!("{ds:?}"))?;
    let panels = spawn_panels(engine.world_mut());
    let world = engine.world();
    let layout_of = |id: EntityId| world.get::<UiLayout>(id).ok().flatten().cloned();
    let group_of = |id: EntityId| world.get::<UiGroup>(id).ok().flatten().cloned();
    let parent = |id: EntityId| {
        world
            .get::<UiRect>(id)
            .ok()
            .flatten()
            .and_then(|rect| rect.group)
    };
    let card = parent(panels.backdrops[0]).ok_or("a backdrop has a card")?;
    let grid_id = group_of(card)
        .and_then(|g| g.group)
        .ok_or("a card has a grid")?;
    let menu_id = parent(panels.buttons[0]).ok_or("a button has a menu")?;
    let (grid, menu) = (
        group_of(grid_id).ok_or("the grid is a group")?,
        group_of(menu_id).ok_or("the menu is a group")?,
    );
    let grid_layout = math::ui_layout(
        &layout_of(grid_id).ok_or("the grid has a layout")?,
        grid.size,
        &[[140.0, 180.0]; 24],
        &[],
    );
    let menu_layout = math::ui_layout(
        &layout_of(menu_id).ok_or("the menu has a layout")?,
        menu.size,
        &[[280.0, 48.0]; 5],
        &[],
    );

    let now = SimTime::from_ticks(engine.frame().as_u64(), TickRate::DEFAULT);
    let mut frames = Vec::new();
    for viewport in [(1920, 1080), (2520, 1080)] {
        let scale = viewport.1 as f32 / 1080.0;
        let grid_px = math::resolve_ui_rect(grid.anchor, grid.offset, grid_layout.size, viewport);
        let menu_px = math::resolve_ui_rect(menu.anchor, menu.offset, menu_layout.size, viewport);
        let slot_px = |group: [f32; 4], s: [f32; 4]| {
            [
                group[0] + s[0] * scale,
                group[1] + s[1] * scale,
                s[2] * scale,
                s[3] * scale,
            ]
        };
        let card_23 = slot_px(grid_px, grid_layout.slots[23]);
        let button_4 = slot_px(menu_px, menu_layout.slots[4]);
        let centre = |r: [f32; 4]| [r[0] + r[2] * 0.5, r[1] + r[3] * 0.5];
        let hit = |id, at| math::ui_hit(world, id, viewport, at, now);
        frames.push(Frame {
            viewport,
            card_0: slot_px(grid_px, grid_layout.slots[0]),
            card_23,
            button_4,
            hit_card: hit(panels.backdrops[23], centre(card_23)),
            hit_gap: hit(panels.backdrops[23], [card_23[0] - 4.0, centre(card_23)[1]]),
            hit_button: hit(panels.buttons[4], centre(button_4)),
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
