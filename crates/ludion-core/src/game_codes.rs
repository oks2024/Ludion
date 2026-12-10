//! The diagnostic codes a game registers for itself.
//!
//! Game codes live in `L9000`–`L9999`; the engine's table in [`crate::codes`] never uses that
//! range. The registry is **process-wide**, because [`Diagnostic::new`] reads a code's severity with
//! no world or engine in hand. Registering a code again with the same severity and text is a no-op,
//! so one game can be built many times in a process; a different row for a held code is refused.
//!
//! Games register through `EngineBuilder::diagnostic`; [`register`] is what it calls.
//!
//! # Example
//!
//! ```
//! use ludion_core::codes;
//! use ludion_core::diagnostics::{Diagnostic, DiagnosticCode, Severity};
//! use ludion_core::game_codes;
//!
//! const RAGGED_ROW: DiagnosticCode = DiagnosticCode::new("L9100");
//! game_codes::register(RAGGED_ROW, Severity::Warning, "A map row is ragged.").unwrap();
//!
//! let d = Diagnostic::new(RAGGED_ROW, "row 3 is 7 wide, row 0 is 8");
//! assert_eq!(d.severity, Severity::Warning);
//! assert!(d.related.is_empty());
//! assert_eq!(codes::explain("L9100").unwrap().title, "A map row is ragged.");
//! ```

use std::collections::BTreeMap;
use std::sync::{PoisonError, RwLock};

use crate::codes::{CodeEntry, code};
use crate::diagnostics::{Diagnostic, DiagnosticCode, Severity};

// Entries are leaked, once per code per process, so lookups hand out `&'static` like the table.
static GAME_CODES: RwLock<BTreeMap<DiagnosticCode, &'static CodeEntry>> =
    RwLock::new(BTreeMap::new());

/// Whether `code` is in the game range, `L9000`–`L9999`.
pub fn in_range(code: DiagnosticCode) -> bool {
    code.domain_digit() == b'9'
}

/// Registers a game code with its severity and explain text; the title is the text's first line.
///
/// Refuses a code outside the game range (`L0039`), and one already held with a different severity
/// or text (`L0040`).
pub fn register(
    code: DiagnosticCode,
    severity: Severity,
    text: &'static str,
) -> Result<(), Diagnostic> {
    if !in_range(code) {
        return Err(Diagnostic::new(
            code::GAME_CODE_OUT_OF_RANGE,
            format!("game diagnostic code {code} is outside L9000-L9999"),
        )
        .with_help("number a game's codes from L9000 to L9999"));
    }
    let mut codes = GAME_CODES.write().unwrap_or_else(PoisonError::into_inner);
    if let Some(held) = codes.get(&code).copied() {
        if held.severity == severity && held.explanation == text {
            return Ok(());
        }
        // Released first: `Diagnostic::new` may read the registry.
        drop(codes);
        return Err(Diagnostic::new(
            code::GAME_CODE_DUPLICATE,
            format!("game diagnostic code {code} is already registered with a different row"),
        )
        .with_help(format!(
            "{code} is held as {}: {:?}; give the new rule its own code",
            held.severity, held.explanation
        )));
    }
    let entry = Box::leak(Box::new(CodeEntry {
        code,
        severity,
        title: text.split('\n').next().unwrap_or(text),
        explanation: text,
    }));
    codes.insert(code, entry);
    Ok(())
}

/// The registered row for `code`, if a game registered one.
pub fn lookup(code: DiagnosticCode) -> Option<&'static CodeEntry> {
    if !in_range(code) {
        return None;
    }
    GAME_CODES
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&code)
        .copied()
}

/// Every registered game code, in code order.
pub fn all() -> Vec<&'static CodeEntry> {
    GAME_CODES
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .copied()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes;

    #[test]
    fn a_code_outside_the_game_range_is_refused() {
        let err = register(DiagnosticCode::new("L1001"), Severity::Error, "no").unwrap_err();
        assert_eq!(err.code, code::GAME_CODE_OUT_OF_RANGE);
    }

    #[test]
    fn the_same_row_registers_twice() {
        let c = DiagnosticCode::new("L9901");
        register(c, Severity::Error, "Same.").unwrap();
        register(c, Severity::Error, "Same.").unwrap();
        assert_eq!(all().iter().filter(|entry| entry.code == c).count(), 1);
    }

    #[test]
    fn a_conflicting_row_is_refused() {
        let c = DiagnosticCode::new("L9902");
        register(c, Severity::Error, "First.").unwrap();
        for (severity, text) in [(Severity::Warning, "First."), (Severity::Error, "Second.")] {
            let err = register(c, severity, text).unwrap_err();
            assert_eq!(err.code, code::GAME_CODE_DUPLICATE);
            assert!(err.help.unwrap().contains("First."));
        }
    }

    #[test]
    fn the_code_table_lookups_see_a_registered_code() {
        let c = DiagnosticCode::new("L9903");
        register(c, Severity::Warning, "Title line.\nThe long form.").unwrap();
        assert_eq!(codes::severity(c), Severity::Warning);
        let entry = codes::explain("L9903").unwrap();
        assert_eq!(entry.title, "Title line.");
        assert_eq!(entry.explanation, "Title line.\nThe long form.");
        assert_eq!(codes::explain_code(c).unwrap().code, c);
    }
}
