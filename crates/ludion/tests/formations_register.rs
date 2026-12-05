//! `ludion::formations::register` composes with `ai::register_machine` in either order, shares one
//! `Group` registration, and leaves a game that does not opt in with its registration order.

use ludion::ai::{Machine, register_machine};
use ludion_ecs::Registry;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
enum Guard {
    Root,
    Idle,
}

impl Machine for Guard {
    type Blackboard = ();
    type Event = ();
    const NAME: &'static str = "Guard";
    const ROOT: Self = Guard::Root;
    const ALL: &'static [Self] = &[Guard::Root, Guard::Idle];

    fn parent(s: Self) -> Option<Self> {
        (s != Guard::Root).then_some(Guard::Root)
    }
}

fn names(registry: &Registry) -> Vec<String> {
    registry
        .iter()
        .map(|info| info.name().to_string())
        .collect()
}

fn tail(registry: &Registry, base: usize) -> Vec<String> {
    names(registry)[base..].to_vec()
}

#[test]
fn machine_then_formations_appends_formations_last() {
    let mut registry = ludion_engine::components::builtin_registry();
    let base = registry.len();
    register_machine::<Guard>(&mut registry).unwrap();
    ludion::formations::register(&mut registry).unwrap();
    assert_eq!(
        tail(&registry, base),
        [
            "Group",
            "GroupMember",
            "GroupRoster",
            "AiRate",
            "GuardMind",
            "Formation",
            "FormationSlot",
            "FormationState",
            "NavGroup",
            "NavGroupRoute"
        ]
    );
}

#[test]
fn formations_then_machine_appends_the_mind_last() {
    let mut registry = ludion_engine::components::builtin_registry();
    let base = registry.len();
    ludion::formations::register(&mut registry).unwrap();
    register_machine::<Guard>(&mut registry).unwrap();
    assert_eq!(
        tail(&registry, base),
        [
            "Group",
            "GroupMember",
            "GroupRoster",
            "Formation",
            "FormationSlot",
            "FormationState",
            "NavGroup",
            "NavGroupRoute",
            "AiRate",
            "GuardMind"
        ]
    );
}

#[test]
fn a_game_that_does_not_opt_in_keeps_its_order() {
    let mut machine_only = ludion_engine::components::builtin_registry();
    register_machine::<Guard>(&mut machine_only).unwrap();
    let mut both = ludion_engine::components::builtin_registry();
    register_machine::<Guard>(&mut both).unwrap();
    ludion::formations::register(&mut both).unwrap();
    let prefix = names(&machine_only);
    assert_eq!(names(&both)[..prefix.len()], prefix[..]);
}

#[test]
fn a_second_register_is_a_duplicate_registration() {
    let mut registry = Registry::new();
    ludion::formations::register(&mut registry).unwrap();
    let error = ludion::formations::register(&mut registry).unwrap_err();
    assert_eq!(
        error.code,
        ludion_core::codes::code::DUPLICATE_COMPONENT_REGISTRATION
    );
}
