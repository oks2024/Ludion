# Plan: Game-defined `L9xxx` diagnostic codes

> Status: **mechanized.** `EngineBuilder::diagnostic(code, severity, text)`,
> `ludion_core::game_codes`, `L0039`–`L0041`, `<game> --explain [CODE]`, `ludion explain L9xxx`
> pointing at the game, the `game_codes` example and its test, the `systems` and `data-docs-checks`
> docs topics. No wire schema, hash, replay or golden moved. Asked for by two external games.

## Goal

A game registers its own `L9000`–`L9999` codes with a severity and explain text. Those codes flow
through every existing diagnostic path (`Diagnostic::new`, `report_diagnostic`,
`report_full_diagnostic`, `validate_docs`, so the boot refusal and `--check-docs`) with the
registered severity and the once-per-`(code, key)` latch.

## Decisions

1. **A process-wide registry in `ludion-core`, filled by `build_at`.** `Diagnostic::new` reads
   severity with no world in hand, so a per-engine table would leave every game diagnostic built in
   a `validate_docs` closure at `Error`. Entries are leaked once per code per process, so
   `codes::explain` keeps returning `&'static CodeEntry`.
2. **Several engines per process.** Registering a code again with the same severity and text is a
   no-op, so tests and replays that build one game repeatedly work. A different row, or the same code
   twice on one builder, is `L0040`. The engine's own tests use a distinct code each.
3. **Errors.** `L0039` is a code outside the range. `L0041` is an `L9xxx` raised without
   registration, caught in `Diagnostic::new` because every path shares it: the diagnostic is kept at
   `Error` with an `L0041` related note, and nothing panics.
4. **Explain lookup.** The game binary is the source of truth (`--explain`). The `ludion` CLI hosts
   no game and prints the range rule and the command to run. No wire command, no MCP change.
5. **No schema or hash movement.** No `Command` is added, `Diagnostics` is never hashed, and the
   `Diagnostic` serde shape is unchanged.

## Out of scope

A `kind: diagnostics` data-doc registration form, a wire or MCP explain command, severity overrides.
