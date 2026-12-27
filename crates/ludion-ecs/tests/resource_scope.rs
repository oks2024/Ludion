//! `World::resource_scope`: what is put back, and when.

use std::panic::{AssertUnwindSafe, catch_unwind};

use ludion_ecs::World;

#[derive(Debug, PartialEq)]
struct Score(u32);

fn score(world: &World) -> Option<u32> {
    world.resource::<Score>().map(|score| score.0)
}

#[test]
fn a_panic_puts_the_resource_back_as_it_was_left_and_goes_on() {
    let mut world = World::new();
    world.insert_resource(Score(1));
    let caught = catch_unwind(AssertUnwindSafe(|| {
        world.resource_scope(|world, score: &mut Option<Score>| {
            assert!(world.resource::<Score>().is_none(), "taken while it runs");
            score.as_mut().unwrap().0 = 2;
            panic!("in the scope");
        });
    }));
    let payload = caught.expect_err("the panic goes on");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"in the scope"));
    assert_eq!(score(&world), Some(2));
}

#[test]
fn the_option_decides_what_is_there_afterwards() {
    let mut world = World::new();
    world.resource_scope(|_, score: &mut Option<Score>| assert!(score.is_none()));
    assert_eq!(score(&world), None);

    // Put into an empty option.
    world.resource_scope(|_, score| *score = Some(Score(1)));
    assert_eq!(score(&world), Some(1));

    // The value in the option replaces one inserted into the world meanwhile.
    world.resource_scope(|world, _: &mut Option<Score>| {
        world.insert_resource(Score(9));
    });
    assert_eq!(score(&world), Some(1));

    // Emptied, it is gone.
    world.resource_scope(|_, score: &mut Option<Score>| *score = None);
    assert_eq!(score(&world), None);

    // With nothing to put back, what the closure inserted stays.
    world.resource_scope(|world, _: &mut Option<Score>| {
        world.insert_resource(Score(3));
    });
    assert_eq!(score(&world), Some(3));
}
