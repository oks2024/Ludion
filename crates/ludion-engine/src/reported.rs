//! The session's list of what the engine reported, and the latch that keeps a repeating fault to one
//! line on stderr. Host bookkeeping: never hashed, snapshotted or recorded.

use ludion_core::codes::code;
use ludion_core::collections::StableSet;
use ludion_core::diagnostics::{Diagnostic, DiagnosticCode};

/// The most distinct diagnostics the list holds: the first ones, so the first cause stays.
const LIST_CAPACITY: usize = 256;

/// The most distinct keys each of the latch's two sets remembers.
const LATCH_CAPACITY: usize = 64;

/// One diagnostic the engine reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportedDiagnostic {
    /// Its place among all the entries of this engine. Numbers never restart, so a first entry
    /// numbered 7 means earlier ones were cleared.
    pub number: u64,
    /// How often an equal diagnostic has been listed.
    pub times: u64,
    /// What was reported.
    pub diagnostic: Diagnostic,
}

/// What the engine has reported since the current world was loaded or restored, oldest first; read
/// it with [`Engine::reported_diagnostics`](crate::Engine::reported_diagnostics).
///
/// An equal diagnostic raises [`times`](ReportedDiagnostic::times) instead of taking a place. The
/// list holds the first 256 distinct ones: an [`omitted`](ReportedDiagnostics::omitted) above zero
/// means later messages are not shown, so a full list is not a complete one.
///
/// # Example
///
/// ```
/// use ludion_core::codes::code;
/// use ludion_engine::diagnostics::report;
/// use ludion_engine::{EngineBuilder, ReportedDiagnostics};
/// use ludion_protocol::Command;
/// use ludion_protocol::command::SimStepParams;
///
/// let mut engine = EngineBuilder::new()
///     .system("check", |world, _| {
///         report(world, code::PROFILE_SAVE_FAILED, "slot", "the slot is missing");
///     })
///     .build()?;
/// engine
///     .load_inline_scene("format: 1\nentities: []\n")
///     .expect("the scene loads");
/// engine.execute(Command::SimStep(SimStepParams { ticks: 3, hash: false }))?;
///
/// let reported: &ReportedDiagnostics = engine.reported_diagnostics();
/// assert_eq!(reported.entries().len(), 1);
/// assert_eq!(reported.entries()[0].diagnostic.message, "the slot is missing");
/// assert_eq!(reported.omitted(), 0);
/// # Ok::<(), ludion_core::diagnostics::Diagnostic>(())
/// ```
#[derive(Debug, Default)]
pub struct ReportedDiagnostics {
    entries: Vec<ReportedDiagnostic>,
    omitted: u64,
    /// The last number given out.
    numbered: u64,
    /// The keys of the render failures already on stderr.
    latched: StableSet<String>,
    /// The keys of the panics and fatal render faults already on stderr.
    latched_faults: StableSet<String>,
    /// Whether the line saying `latched` is full has been asked for.
    overflowed: bool,
    /// How many worlds have replaced one another: it rises with each clear.
    world: u64,
}

/// Whether a fault goes to stderr.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FirstPrint {
    /// A new one: print it.
    Yes,
    /// No room for another render failure: print the one line saying that no more will be shown.
    LastLine,
    /// Already shown, or past the last line.
    No,
}

impl ReportedDiagnostics {
    /// The listed diagnostics, oldest first.
    pub fn entries(&self) -> &[ReportedDiagnostic] {
        &self.entries
    }

    /// How many reports found the list full.
    pub fn omitted(&self) -> u64 {
        self.omitted
    }

    /// Counts the worlds: it rises whenever this is cleared for a new one.
    pub(crate) fn world(&self) -> u64 {
        self.world
    }

    pub(crate) fn add(&mut self, diagnostic: Diagnostic) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.diagnostic == diagnostic)
        {
            entry.times += 1;
        } else if self.entries.len() < LIST_CAPACITY {
            self.numbered += 1;
            self.entries.push(ReportedDiagnostic {
                number: self.numbered,
                times: 1,
                diagnostic,
            });
        } else {
            self.omitted += 1;
        }
    }

    /// Lists `diagnostic` again after a clear: an entry that survived keeps its count.
    pub(crate) fn add_unless_listed(&mut self, diagnostic: Diagnostic) {
        if self
            .entries
            .iter()
            .all(|entry| entry.diagnostic != diagnostic)
        {
            self.add(diagnostic);
        }
    }

    /// Empties the list and the latch's sets for a new world. Numbering goes on.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.omitted = 0;
        self.latched = StableSet::new();
        self.latched_faults = StableSet::new();
        self.overflowed = false;
        self.world += 1;
    }

    /// Asks the latch whether the fault `key` goes to stderr, and remembers it. Panics and fatal
    /// render faults have a set of their own, so no number of render failures hides one; a new one
    /// is printed even when that set is full, as each pauses the sim or ends the rendering.
    pub(crate) fn first_print(&mut self, key: &str, fault: DiagnosticCode) -> FirstPrint {
        let fatal = [
            code::SYSTEM_PANICKED,
            code::RENDER_DEVICE_LOST,
            code::WINDOW_PRESENTATION_UNAVAILABLE,
        ]
        .contains(&fault);
        let latched = if fatal {
            &mut self.latched_faults
        } else {
            &mut self.latched
        };
        if latched.iter().any(|latched| latched == key) {
            FirstPrint::No
        } else if latched.len() < LATCH_CAPACITY {
            latched.insert(key.to_string());
            FirstPrint::Yes
        } else if fatal {
            FirstPrint::Yes
        } else if self.overflowed {
            FirstPrint::No
        } else {
            self.overflowed = true;
            FirstPrint::LastLine
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diagnostic(n: usize) -> Diagnostic {
        Diagnostic::new(code::PROFILE_SAVE_FAILED, format!("fault {n}"))
    }

    #[test]
    fn numbers_rise_across_a_clear() {
        let mut reported = ReportedDiagnostics::default();
        reported.add(diagnostic(0));
        reported.add(diagnostic(1));
        reported.clear();
        assert!(reported.entries().is_empty());
        reported.add(diagnostic(0));
        assert_eq!(reported.entries()[0].number, 3);
    }

    #[test]
    fn an_equal_diagnostic_raises_times() {
        let mut reported = ReportedDiagnostics::default();
        reported.add(diagnostic(0));
        reported.add(diagnostic(1));
        reported.add(diagnostic(0));
        let times: Vec<u64> = reported.entries().iter().map(|e| e.times).collect();
        assert_eq!(times, [2, 1]);
    }

    #[test]
    fn a_full_list_counts_what_it_leaves_out() {
        let mut reported = ReportedDiagnostics::default();
        for n in 0..LIST_CAPACITY {
            reported.add(diagnostic(n));
        }
        assert_eq!(reported.omitted(), 0);
        reported.add(diagnostic(LIST_CAPACITY));
        reported.add(diagnostic(0));
        assert_eq!(reported.omitted(), 1);
        assert_eq!(reported.entries().len(), 256);
        assert_eq!(reported.entries()[0].times, 2);
    }

    #[test]
    fn a_full_latch_says_so_once() {
        let mut reported = ReportedDiagnostics::default();
        let render = code::ASSET_FILE_IO;
        for n in 0..LATCH_CAPACITY {
            assert_eq!(
                reported.first_print(&n.to_string(), render),
                FirstPrint::Yes
            );
        }
        assert_eq!(reported.first_print("0", render), FirstPrint::No);
        assert_eq!(reported.first_print("64", render), FirstPrint::LastLine);
        assert_eq!(reported.first_print("65", render), FirstPrint::No);
        reported.clear();
        assert_eq!(reported.first_print("65", render), FirstPrint::Yes);
    }

    #[test]
    fn render_failures_never_hide_a_panic_or_a_fatal_fault() {
        let mut reported = ReportedDiagnostics::default();
        for n in 0..=LATCH_CAPACITY {
            reported.first_print(&n.to_string(), code::ASSET_FILE_IO);
        }
        for code in [
            code::SYSTEM_PANICKED,
            code::RENDER_DEVICE_LOST,
            code::WINDOW_PRESENTATION_UNAVAILABLE,
        ] {
            let key = code.as_str();
            assert_eq!(reported.first_print(key, code), FirstPrint::Yes, "{key}");
            assert_eq!(reported.first_print(key, code), FirstPrint::No, "{key}");
        }
    }

    #[test]
    fn a_panic_past_the_latch_still_prints() {
        let mut reported = ReportedDiagnostics::default();
        for n in 0..=LATCH_CAPACITY {
            let key = n.to_string();
            assert_eq!(
                reported.first_print(&key, code::SYSTEM_PANICKED),
                FirstPrint::Yes,
                "panic {n}"
            );
        }
        // The panics' set being full takes nothing from the render failures'.
        let render = code::ASSET_FILE_IO;
        assert_eq!(reported.first_print("texture", render), FirstPrint::Yes);
        reported.clear();
        assert!(reported.latched.is_empty() && reported.latched_faults.is_empty());
    }
}
