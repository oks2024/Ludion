//! What a system does so that a panic in it leaves no half-written state behind.

/// Runs `body` over `value`, and on a panic (one `par` raises again included) runs `reset` on it
/// before the panic goes on. A panic inside `reset` then comes during unwinding and aborts the
/// process.
pub(crate) fn reset_on_unwind<T, R>(
    value: &mut T,
    reset: fn(&mut T),
    body: impl FnOnce(&mut T) -> R,
) -> R {
    struct Guard<'a, T> {
        value: &'a mut T,
        reset: fn(&mut T),
    }
    impl<T> Drop for Guard<'_, T> {
        fn drop(&mut self) {
            if std::thread::panicking() {
                (self.reset)(self.value);
            }
        }
    }
    let guard = Guard { value, reset };
    body(&mut *guard.value)
}

#[cfg(test)]
thread_local! {
    static ARMED: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

/// Makes the next [`fail_point`] called `name` on this thread panic, once.
#[cfg(test)]
pub(crate) fn arm(name: &'static str) {
    ARMED.set(Some(name));
}

/// Where a test of the engine can make a system panic; nothing outside the crate's own tests.
#[inline]
pub(crate) fn fail_point(name: &'static str) {
    #[cfg(test)]
    if ARMED.get() == Some(name) {
        ARMED.set(None);
        panic!("armed fail point `{name}`");
    }
    #[cfg(not(test))]
    let _ = name;
}
