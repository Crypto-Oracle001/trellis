# Issue #868 — CLI does not compile: broken merges in `main.rs` and `config.rs`

**Repository:** [Trellis-Ecosystem/trellis](https://github.com/Trellis-Ecosystem/trellis)
**Issue:** [#868](https://github.com/Trellis-Ecosystem/trellis/issues/868)
**Component:** `cli/trellis_cli` — `src/main.rs`, `src/config.rs`

---

## Dependencies

This issue depends on **#863**. That PR must be merged before this one can be built or tested.

---

## Problem

Both `main.rs` and `config.rs` contain half-merged code, causing `cargo build -p trellis_cli` to fail on unclosed delimiters.

### `main.rs`

| Location | Problem |
|---|---|
| ~line 350 | `if let Commands::History` block is never closed |
| ~line 378 | Partial `match config::Config::resolve(...)` precedes the real one, leaving `network` undefined |
| — | `config` must be declared `mut` but is not |
| — | `cli.env_file` is used but `env_file` is not declared on the `Cli` struct |
| — | `keystore::KeyLookup` is referenced but the trait does not exist |

### `config.rs`

| Location | Problem |
|---|---|
| `from_env` | Calls `Self::resolve` twice |
| `resolve` | Contains two full versions of the source-key logic |
| `resolve` | The inner `match role` block is never closed |

---

## Affected Files

```
cli/trellis_cli/src/main.rs
cli/trellis_cli/src/config.rs
```

---

## Fix

Use the last known-good commit as a reference baseline:

```sh
git show bb8e61fd:cli/trellis_cli/src/main.rs
git show bb8e61fd:cli/trellis_cli/src/config.rs
```

Steps:

1. Identify every location where old and new code was spliced together without resolving the merge conflict.
2. Remove the duplicate old halves while **keeping the newer features**: history command, `--as` flag, keychain lookup, and `--env-file`.
3. Add the missing `env_file` field to the `Cli` struct in `main.rs`.
4. Define or import the `KeyLookup` trait so `keystore::KeyLookup` resolves.
5. Ensure `config` is declared `mut` where it is later mutated.
6. In `config.rs`, collapse `from_env` to a single `Self::resolve` call and reduce `resolve` to one complete, well-formed implementation.

---

## Acceptance Criteria

- [ ] `rustfmt --check` can parse both `main.rs` and `config.rs` without errors.
- [ ] `cargo check -p trellis_cli` reports no errors originating in these two files.

---

## Claiming This Issue

Comment on the issue to claim it. Reference `Closes #868` in your pull request description.
