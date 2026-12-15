//! The [`CursorLock`] resource: the pointer-grab switch a game system asks the window host for, the
//! [`Shutdown`](crate::Shutdown) mold.
//!
//! Host state: never hashed, snapshotted, recorded or on the wire. Write-only, like `Settings`.
//! The boundary drain stores the request on the [`Engine`](crate::Engine) and forwards each change to
//! an armed host channel; headless, the request is a silent no-op.

use ludion_core::cursor::CursorGrab;

/// An ECS resource: a pointer lock, confine or release a game system requests, honored at the next
/// frame boundary.
///
/// The engine installs one (empty) into every world it builds. The last call in a tick wins. The
/// request lives on the [`Engine`](crate::Engine): it survives world rebuilds and an
/// `engine.restore` does not roll it back, but a `ludion dev` restart forgets it, so a game
/// re-requests from its own state. A plain resource: excluded from the `WorldHash` and from snapshots.
///
/// # Example
/// ```
/// use ludion_engine::{CursorGrab, CursorLock, Engine};
///
/// fn confine(world: &mut ludion_ecs::World, _ctx: &ludion_ecs::SystemCtx) {
///     if let Some(lock) = world.resource_mut::<CursorLock>() {
///         lock.confine();
///     }
/// }
///
/// let mut engine = Engine::builder().system("confine", confine).build().unwrap();
/// assert_eq!(engine.cursor_lock_request(), None);
/// engine.advance_live();
/// assert_eq!(engine.cursor_lock_request(), Some(CursorGrab::Confined));
/// ```
#[derive(Default, Debug)]
pub struct CursorLock {
    request: Option<CursorGrab>,
}

impl CursorLock {
    /// Asks the window host to lock the pointer. The last call in a tick wins.
    pub fn lock(&mut self) {
        self.request = Some(CursorGrab::Locked);
    }

    /// Asks the window host to keep the visible pointer inside the window. The last call in a tick
    /// wins.
    pub fn confine(&mut self) {
        self.request = Some(CursorGrab::Confined);
    }

    /// Asks the window host to release the pointer. The last call in a tick wins.
    pub fn release(&mut self) {
        self.request = Some(CursorGrab::Released);
    }

    /// Whether a request is waiting for the next frame boundary.
    pub fn is_pending(&self) -> bool {
        self.request.is_some()
    }

    /// Takes the pending request, leaving none (the engine's drain path).
    pub(crate) fn take(&mut self) -> Option<CursorGrab> {
        self.request.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn the_last_request_wins_and_take_empties() {
        let mut lock = CursorLock::default();
        assert!(!lock.is_pending());
        lock.lock();
        lock.release();
        assert!(lock.is_pending());
        assert_eq!(lock.take(), Some(CursorGrab::Released));
        assert_eq!(lock.take(), None);
        lock.confine();
        lock.lock();
        assert_eq!(lock.take(), Some(CursorGrab::Locked));
    }

    fn confine_then_lock(world: &mut ludion_ecs::World, _ctx: &ludion_ecs::SystemCtx) {
        if let Some(lock) = world.resource_mut::<CursorLock>() {
            lock.confine();
            lock.lock();
        }
    }

    #[test]
    fn a_tick_sends_only_its_last_request() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut engine = Engine::builder()
            .system("confine_then_lock", confine_then_lock)
            .build()
            .unwrap();
        engine.set_cursor_lock_sender(tx);
        engine.advance_live();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [CursorGrab::Locked]);
    }

    static RELEASING: AtomicBool = AtomicBool::new(false);

    fn drive(world: &mut ludion_ecs::World, _ctx: &ludion_ecs::SystemCtx) {
        if let Some(lock) = world.resource_mut::<CursorLock>() {
            if RELEASING.load(Ordering::SeqCst) {
                lock.release();
            } else {
                lock.lock();
            }
        }
    }

    #[test]
    fn only_a_change_is_sent_and_no_sender_is_a_no_op() {
        RELEASING.store(false, Ordering::SeqCst);
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut engine = Engine::builder().system("drive", drive).build().unwrap();
        engine.set_cursor_lock_sender(tx);
        for _ in 0..3 {
            engine.advance_live();
        }
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [CursorGrab::Locked]);

        RELEASING.store(true, Ordering::SeqCst);
        for _ in 0..3 {
            engine.advance_live();
        }
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [CursorGrab::Released]);

        RELEASING.store(false, Ordering::SeqCst);
        let mut bare = Engine::builder().system("drive", drive).build().unwrap();
        for _ in 0..3 {
            bare.advance_live();
        }
        assert_eq!(bare.cursor_lock_request(), Some(CursorGrab::Locked));
    }
}
