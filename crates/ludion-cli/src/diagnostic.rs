//! The one place the CLI turns a [`Diagnostic`] into terminal output.
//!
//! Every verb that surfaces diagnostics — `check-scene`, `import`, `map-check` — renders through
//! here, so a lint's JSON Pointer reaches the reader no matter which verb raised it. Severity comes
//! from the diagnostic itself (the code table decides, `ludion-core`'s `codes`), so there is nothing
//! per-verb left to get wrong: `Display` already leads with `error[...]` or `warning[...]`, and only
//! an error fails the verb.

use ludion_core::codes::code;
use ludion_core::diagnostics::{Diagnostic, render_report};
use std::path::Path;
use std::process::ExitCode;

/// Prints one diagnostic to stderr, rustc-style, followed by a blank separator line.
pub(crate) fn print(diagnostic: &Diagnostic) {
    eprintln!("{diagnostic}");
    eprintln!();
}

/// The `--json` object every verb that prints one shares: `ok`, then `fields` (an object; anything
/// else adds nothing), then `diagnostics` — every diagnostic the verb rendered, in order.
pub(crate) fn json_envelope(
    ok: bool,
    fields: serde_json::Value,
    diagnostics: &[Diagnostic],
) -> serde_json::Map<String, serde_json::Value> {
    let mut object = serde_json::Map::new();
    object.insert("ok".into(), ok.into());
    if let serde_json::Value::Object(fields) = fields {
        object.extend(fields);
    }
    object.insert(
        "diagnostics".into(),
        serde_json::to_value(diagnostics).expect("diagnostics serialize"),
    );
    object
}

/// What one verb has said so far: the diagnostics it rendered to stderr, in order, which
/// [`Reporter::finish`] puts in the `--json` object.
pub(crate) struct Reporter {
    json: bool,
    diagnostics: Vec<Diagnostic>,
}

impl Reporter {
    pub(crate) fn new(json: bool) -> Self {
        Reporter {
            json,
            diagnostics: Vec::new(),
        }
    }

    pub(crate) fn print(&mut self, diagnostic: &Diagnostic) {
        print(diagnostic);
        self.diagnostics.push(diagnostic.clone());
    }

    pub(crate) fn print_all(&mut self, diagnostics: &[Diagnostic]) {
        for diagnostic in diagnostics {
            self.print(diagnostic);
        }
    }

    /// Ends the verb: under `--json`, prints the one object (`fields` between `ok` and
    /// `diagnostics`) compact on one stdout line; the exit code is success exactly when `ok`.
    pub(crate) fn finish(self, ok: bool, fields: serde_json::Value) -> ExitCode {
        if self.json {
            let object = serde_json::Value::Object(json_envelope(ok, fields, &self.diagnostics));
            println!(
                "{}",
                serde_json::to_string(&object).unwrap_or_else(|_| "null".to_string())
            );
        }
        if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }
}

/// Refuses to write, or to compare with what it would write, a file that a link takes out of the
/// project it is spelled in. `instead` ends the help: what else the verb can be given.
pub(crate) fn check_output(path: &Path, instead: &str) -> Result<(), Box<Diagnostic>> {
    ludion_assets::check_output(path).map_err(|error| {
        let refused = Diagnostic::new(
            code::OUTPUT_IO,
            format!("`{}` is not written: {error}", path.display()),
        )
        .with_help(format!(
            "replace the link by the real file or folder{instead}"
        ));
        Box::new(refused)
    })
}

/// Prints a usage error — a bad flag or argument combination only; anything about files, the
/// environment or the engine is a coded [`Diagnostic`] — and returns the failure exit code.
pub(crate) fn usage_error(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::FAILURE
}

/// Prints every diagnostic plus, when any is an error, the `<source>: N errors found` tail. Returns
/// the failure exit code iff an error was among them — warnings alone print and succeed.
pub(crate) fn report(source: &Path, diagnostics: &[Diagnostic]) -> ExitCode {
    fail_on_errors(source, diagnostics).unwrap_or(ExitCode::SUCCESS)
}

/// [`report`] for a verb with passes left to run: prints every diagnostic and returns
/// `Some(FAILURE)` iff one is an error, `None` when only warnings (or nothing) were raised so the
/// caller carries on.
pub(crate) fn fail_on_errors(source: &Path, diagnostics: &[Diagnostic]) -> Option<ExitCode> {
    let rendered = render_report(source, diagnostics);
    eprint!("{}", rendered.text);
    (rendered.errors > 0).then_some(ExitCode::FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ludion_core::codes::code;
    use ludion_core::diagnostics::Severity;

    /// The finding this module exists for: a lint renders as a warning *and* keeps its pointer.
    /// `Display` is what both `print` and `report` write, so asserting on it covers every verb.
    #[test]
    fn a_lint_renders_as_a_warning_with_its_pointer() {
        let lint = Diagnostic::new(code::MAP_GATE_SEALED, "gate is sealed")
            .with_path("/markers/4")
            .with_help("open a gap in the perimeter wall");
        assert_eq!(lint.severity, Severity::Warning);
        assert_eq!(
            lint.to_string(),
            "warning[L1028]: gate is sealed\n  --> /markers/4\n  help: open a gap in the perimeter \
             wall"
        );
    }
}
