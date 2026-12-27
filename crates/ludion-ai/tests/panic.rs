//! A panic in a machine callback leaves the agent's `Mind` and blackboard in the world.

use std::panic::{AssertUnwindSafe, catch_unwind};

use ludion_ai::{AiRecord, AiTrace, Cx, Machine, Mind, Step, active_path, ai_tick};
use ludion_core::ids::EntityId;
use ludion_core::time::{FrameIndex, TickRate};
use ludion_ecs::{SystemCtx, World};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
struct Count {
    updates: u32,
}

/// The agent whose next update panics, once.
struct Fuse(Option<EntityId>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
enum Worker {
    Root,
    Idle,
    Busy,
}

impl Machine for Worker {
    type Blackboard = Count;
    type Event = ();
    const NAME: &'static str = "Worker";
    const ROOT: Self = Worker::Root;
    const ALL: &'static [Self] = &[Worker::Root, Worker::Idle, Worker::Busy];
    fn parent(s: Self) -> Option<Self> {
        (s != Worker::Root).then_some(Worker::Root)
    }
    fn initial(s: Self) -> Option<Self> {
        (s == Worker::Root).then_some(Worker::Idle)
    }
    fn update(cx: &mut Cx<'_, Self>, s: Self) -> Step<Self> {
        match s {
            Worker::Root => {
                cx.bb.updates += 1;
                let agent = Some(cx.agent);
                if let Some(fuse) = cx.world.resource_mut::<Fuse>()
                    && fuse.0 == agent
                {
                    fuse.0 = None;
                    panic!("the armed update");
                }
                Step::Stay
            }
            Worker::Idle => Step::Go(Worker::Busy),
            Worker::Busy => Step::Stay,
        }
    }
}

fn tick(world: &mut World, frame: u64) {
    ai_tick::<Worker>(
        world,
        &SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT),
    );
}

fn seen(world: &World, e: EntityId) -> (Worker, Vec<u64>, u32) {
    let mind = world.component::<Mind<Worker>>(e).expect("a mind");
    let count = world.component::<Count>(e).expect("a blackboard");
    (mind.state, mind.entered.clone(), count.updates)
}

#[test]
fn a_panic_in_a_callback_keeps_the_mind_and_the_blackboard() {
    let mut world = World::new();
    let [first, second] = [(); 2].map(|()| {
        let e = world.spawn();
        world.insert(e, Mind::<Worker>::default()).unwrap();
        e
    });
    for frame in 1..=3 {
        tick(&mut world, frame);
    }
    let (state, entered, updates) = seen(&world, first);
    assert_eq!((state, updates), (Worker::Busy, 3));
    let other = seen(&world, second);

    world.insert_resource(Fuse(Some(first)));
    catch_unwind(AssertUnwindSafe(|| tick(&mut world, 4))).expect_err("the armed tick panics");

    // What the callback left, the half-done update included.
    assert_eq!(seen(&world, first), (state, entered.clone(), updates + 1));
    // Not reached on that tick.
    assert_eq!(seen(&world, second), other);

    tick(&mut world, 5);
    assert_eq!(seen(&world, first), (state, entered, updates + 2));
    assert_eq!(seen(&world, second), (other.0, other.1, other.2 + 1));
}

/// The callback that panics, once, for the named state.
struct Trip(Option<(&'static str, Crew)>);

/// The state `Root`'s next update goes to.
struct Order(Option<Crew>);

/// `Root` over a leaf `Idle` and over `Busy`, which has the leaf `Work` below it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
enum Crew {
    Root,
    Idle,
    Busy,
    Work,
}

fn trip(cx: &mut Cx<'_, Crew>, callback: &'static str, s: Crew) {
    if let Some(armed) = cx.world.resource_mut::<Trip>()
        && armed.0 == Some((callback, s))
    {
        armed.0 = None;
        panic!("the armed {callback}");
    }
}

impl Machine for Crew {
    type Blackboard = Count;
    type Event = ();
    const NAME: &'static str = "Crew";
    const ROOT: Self = Crew::Root;
    const ALL: &'static [Self] = &[Crew::Root, Crew::Idle, Crew::Busy, Crew::Work];
    fn parent(s: Self) -> Option<Self> {
        match s {
            Crew::Root => None,
            Crew::Idle | Crew::Busy => Some(Crew::Root),
            Crew::Work => Some(Crew::Busy),
        }
    }
    fn initial(s: Self) -> Option<Self> {
        match s {
            Crew::Root => Some(Crew::Idle),
            Crew::Busy => Some(Crew::Work),
            _ => None,
        }
    }
    fn enter(cx: &mut Cx<'_, Self>, s: Self) {
        trip(cx, "enter", s);
    }
    fn exit(cx: &mut Cx<'_, Self>, s: Self) {
        trip(cx, "exit", s);
    }
    fn update(cx: &mut Cx<'_, Self>, s: Self) -> Step<Self> {
        if s != Crew::Root {
            return Step::Stay;
        }
        cx.bb.updates += 1;
        match cx.world.resource_mut::<Order>().and_then(|o| o.0.take()) {
            Some(to) => Step::Go(to),
            None => Step::Stay,
        }
    }
}

struct Run {
    world: World,
    agent: EntityId,
}

impl Run {
    fn new() -> Self {
        let mut world = World::new();
        let agent = world.spawn();
        world.insert(agent, Mind::<Crew>::default()).unwrap();
        world.insert_resource(Order(None));
        world.insert_resource(Trip(None));
        Run { world, agent }
    }

    fn tick(&mut self, frame: u64) {
        let ctx = SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT);
        ai_tick::<Crew>(&mut self.world, &ctx);
    }

    fn panics(&mut self, frame: u64, callback: &'static str, state: Crew) {
        self.world.insert_resource(Trip(Some((callback, state))));
        catch_unwind(AssertUnwindSafe(|| self.tick(frame))).expect_err("the armed tick panics");
    }

    fn order(&mut self, to: Crew) {
        self.world.insert_resource(Order(Some(to)));
    }

    /// The active path, the `entered` ticks and the update count.
    fn seen(&self) -> (Vec<Crew>, Vec<u64>, u32) {
        let mind = self.world.component::<Mind<Crew>>(self.agent).unwrap();
        let count = self.world.component::<Count>(self.agent).unwrap();
        (
            active_path::<Crew>(&self.world, self.agent),
            mind.entered.clone(),
            count.updates,
        )
    }
}

#[test]
fn a_panic_in_enter_on_a_transition_does_not_strand_the_agent() {
    use Crew::{Busy, Idle, Root, Work};
    let mut run = Run::new();
    run.world.insert_resource(AiTrace::new(true, false));
    run.tick(1);
    assert_eq!(run.seen(), (vec![Root, Idle], vec![1, 1], 1));

    run.order(Busy);
    run.panics(2, "enter", Busy);
    assert_eq!(run.seen(), (vec![Root, Busy], vec![1, 2], 2));
    run.world.resource_mut::<AiTrace>().unwrap().take();

    run.tick(3);
    assert_eq!(run.seen(), (vec![Root, Busy, Work], vec![1, 2, 3], 3));
    // The descent that was cut short is not a transition of its own.
    let records: Vec<AiRecord> = run.world.resource_mut::<AiTrace>().unwrap().take();
    assert!(records.is_empty(), "{records:?}");
}

#[test]
fn a_panic_in_enter_on_the_first_start_does_not_strand_the_agent() {
    use Crew::{Idle, Root};
    let mut run = Run::new();
    run.panics(1, "enter", Root);
    assert_eq!(run.seen(), (vec![Root], vec![1], 0));

    run.tick(2);
    assert_eq!(run.seen(), (vec![Root, Idle], vec![1, 2], 1));
}

#[test]
fn a_panic_in_a_parents_exit_does_not_strand_the_agent() {
    use Crew::{Busy, Idle, Root, Work};
    let mut run = Run::new();
    run.tick(1);
    run.order(Busy);
    run.tick(2);
    assert_eq!(run.seen(), (vec![Root, Busy, Work], vec![1, 2, 2], 2));

    // `Work` is left, then `Busy`'s exit panics.
    run.order(Idle);
    run.panics(3, "exit", Busy);
    assert_eq!(run.seen(), (vec![Root, Busy], vec![1, 2], 3));

    run.tick(4);
    assert_eq!(run.seen(), (vec![Root, Busy, Work], vec![1, 2, 4], 4));
}
