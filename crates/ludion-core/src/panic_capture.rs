//! Turning an in-boundary panic into a record instead of stderr.
//!
//! A boundary that catches panics (the schedule's unwind boundary in `ludion-ecs`) wants the panic
//! *site* — file, line, backtrace — which only the panic hook sees, and wants the default hook's
//! stderr output suppressed, since the boundary reports the same failure as a structured diagnostic.
//! The hook is process-global; a thread-local capture flag keeps its *effect* local. Inside a
//! [`scoped`]`(true, …)` region the hook prints nothing and stores a [`PanicSite`] for the caller to
//! [`take_site`]; everywhere else it delegates to the hook it replaced, so a panic on a server,
//! audio, or window thread prints exactly as it did before.
//!
//! The flag is inherited into [`par`](crate::par) workers, and `par` carries the site of the chunk
//! whose panic it re-raises back to the calling thread ([`put_site`]), so a panic inside a parallel
//! region reports the same way a sequential one does.
//!
//! A pool this module does not run (a physics solver's) captures for good with [`capture_thread`];
//! whoever re-raises its panic collects the sites and passes them to [`hand_over`].

use std::any::Any;
use std::backtrace::{Backtrace, BacktraceStatus};
use std::cell::{Cell, RefCell};
use std::panic;
use std::sync::Once;

use crate::console;

/// Where a captured panic happened.
#[derive(Debug)]
pub struct PanicSite {
    /// `file:line:column` of the panic, if the hook was given one.
    pub location: Option<String>,
    /// The captured backtrace, present only when `RUST_BACKTRACE` asked for one.
    pub backtrace: Option<String>,
    /// The panic's message, if its payload was text.
    pub message: Option<String>,
}

thread_local! {
    /// Whether this thread is inside a capturing scope.
    static CAPTURING: Cell<bool> = const { Cell::new(false) };
    /// The site the hook recorded for the panic now unwinding on this thread.
    static SITE: RefCell<Option<PanicSite>> = const { RefCell::new(None) };
}

/// Guards the one-time installation of the panic hook.
static HOOK: Once = Once::new();

/// Installs, once per process, the panic hook that records a capturing thread's panic instead of
/// printing it. Idempotent.
pub fn install_hook() {
    HOOK.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if !CAPTURING.get() {
                previous(info);
                return;
            }
            let location = info.location().map(ToString::to_string);
            let message = message_of(info.payload()).map(str::to_owned);
            let backtrace = Backtrace::capture();
            let backtrace =
                (backtrace.status() == BacktraceStatus::Captured).then(|| backtrace.to_string());
            SITE.with_borrow_mut(|site| {
                *site = Some(PanicSite {
                    location,
                    backtrace,
                    message,
                });
            });
        }));
    });
}

fn message_of(payload: &(dyn Any + Send)) -> Option<&str> {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
}

/// Captures the calling thread's panics from now on: for a pool thread whose panics are reported by
/// whoever re-raises them ([`hand_over`]).
pub fn capture_thread() {
    install_hook();
    CAPTURING.set(true);
}

/// Whether the calling thread is inside a capturing scope.
pub fn is_capturing() -> bool {
    CAPTURING.get()
}

/// Runs `f` with the capture flag set to `capturing`, restoring the previous value on return and on
/// unwind alike. The hook fires before unwinding starts, so the flag is still set when it reads it.
pub fn scoped<R>(capturing: bool, f: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            CAPTURING.set(self.0);
        }
    }
    let _restore = Restore(CAPTURING.replace(capturing));
    f()
}

/// Takes the site the hook recorded on this thread, leaving the slot empty.
pub fn take_site() -> Option<PanicSite> {
    SITE.with_borrow_mut(Option::take)
}

/// Puts `site` in this thread's slot — what `par` uses to hand a worker's site to the calling
/// thread just before it re-raises that worker's panic.
pub fn put_site(site: Option<PanicSite>) {
    SITE.with_borrow_mut(|slot| *slot = site);
}

/// Takes the `sites` recorded on a pool's threads for the panic `payload` this thread is about to
/// re-raise. The site with the payload's message (else the first) becomes this thread's when it is
/// capturing. Every other site is printed, and the chosen one too when this thread is not capturing.
///
/// # Example
/// ```
/// use ludion_core::panic_capture;
///
/// // A pool's threads had recorded nothing, so nothing is reported.
/// let payload: Box<dyn std::any::Any + Send> = Box::new("a worker failed");
/// panic_capture::hand_over([None, None], payload.as_ref());
/// assert!(panic_capture::take_site().is_none());
/// ```
pub fn hand_over(sites: impl IntoIterator<Item = Option<PanicSite>>, payload: &(dyn Any + Send)) {
    hand_over_with(sites, payload, console::error_line);
}

fn hand_over_with(
    sites: impl IntoIterator<Item = Option<PanicSite>>,
    payload: &(dyn Any + Send),
    mut print: impl FnMut(String),
) {
    let mut sites: Vec<PanicSite> = sites.into_iter().flatten().collect();
    if sites.is_empty() {
        return;
    }
    let message = message_of(payload);
    let chosen = sites
        .iter()
        .position(|site| site.message.as_deref() == message)
        .unwrap_or(0);
    let chosen = sites.remove(chosen);
    if is_capturing() {
        put_site(Some(chosen));
    } else {
        print(describe("a physics worker panicked", &chosen));
    }
    for site in &sites {
        print(describe("another physics worker panicked", site));
    }
}

fn describe(what: &str, site: &PanicSite) -> String {
    let location = site.location.as_deref().unwrap_or("an unknown location");
    let message = site
        .message
        .as_deref()
        .unwrap_or("a panic without a message");
    let mut line = format!("{what} at {location}: {message}");
    if let Some(backtrace) = &site.backtrace {
        line.push('\n');
        line.push_str(backtrace);
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(message: &str, location: &str) -> Option<PanicSite> {
        Some(PanicSite {
            location: Some(location.to_owned()),
            backtrace: None,
            message: Some(message.to_owned()),
        })
    }

    fn handed_over(
        capturing: bool,
        sites: Vec<Option<PanicSite>>,
        message: &'static str,
    ) -> (Option<String>, Vec<String>) {
        let mut printed = Vec::new();
        let taken = scoped(capturing, || {
            hand_over_with(sites, &message, |line| printed.push(line));
            take_site()
        });
        (taken.and_then(|site| site.location), printed)
    }

    #[test]
    fn the_site_with_the_payloads_message_is_chosen() {
        let sites = vec![site("other", "a.rs:1:1"), None, site("raised", "b.rs:2:2")];
        let (location, printed) = handed_over(true, sites, "raised");
        assert_eq!(location.as_deref(), Some("b.rs:2:2"));
        assert_eq!(
            printed,
            ["another physics worker panicked at a.rs:1:1: other"]
        );
    }

    #[test]
    fn the_first_site_is_chosen_when_no_message_matches() {
        let sites = vec![site("one", "a.rs:1:1"), site("two", "b.rs:2:2")];
        let (location, printed) = handed_over(true, sites, "raised");
        assert_eq!(location.as_deref(), Some("a.rs:1:1"));
        assert_eq!(
            printed,
            ["another physics worker panicked at b.rs:2:2: two"]
        );
    }

    #[test]
    fn a_caller_that_does_not_capture_prints_the_site() {
        let (location, printed) = handed_over(false, vec![site("raised", "a.rs:1:1")], "raised");
        assert_eq!(location, None);
        assert_eq!(printed, ["a physics worker panicked at a.rs:1:1: raised"]);
    }

    #[test]
    fn no_site_says_nothing() {
        let (location, printed) = handed_over(false, vec![None], "raised");
        assert_eq!(location, None);
        assert!(printed.is_empty());
    }

    #[test]
    fn the_hook_records_the_message_on_a_thread_that_captures() {
        install_hook();
        let message = scoped(true, || {
            let caught = panic::catch_unwind(|| panic!("told {}", 1));
            assert!(caught.is_err());
            take_site().and_then(|site| site.message)
        });
        assert_eq!(message.as_deref(), Some("told 1"));
    }
}
