# Issue #869 — CLI uses modules that were never committed (`strkey`, `xdr_decode`)

**Repository:** [Trellis-Ecosystem/trellis](https://github.com/Trellis-Ecosystem/trellis)
**Issue:** [#869](https://github.com/Trellis-Ecosystem/trellis/issues/869)
**Component:** `cli/trellis_cli` — `src/main.rs`, `src/commands/mod.rs`

---

## Dependencies

This issue depends on **#863**. That PR must be merged before this one can be built or tested.

---

## Problem

The CLI references two modules that do not exist in the repository or its git history:

### `strkey` module
`main.rs` declares `mod strkey;`, but the file `src/strkey.rs` has never been committed. This causes a module-not-found compile error.

### `xdr_decode` module / crate
`commands/mod.rs` imports `crate::xdr_decode`, which does not exist. It also uses `soroban_sdk::xdr`, but `soroban-sdk` is not a dependency of the CLI crate — only the contract crate depends on it.

---

## Affected Files

```
cli/trellis_cli/src/main.rs
cli/trellis_cli/src/commands/mod.rs
cli/trellis_cli/Cargo.toml
```

---

## Fix

Both missing modules have direct replacements already present as dependencies in the workspace:

### Replace `strkey` → `stellar-strkey`
- Remove the `mod strkey;` declaration from `main.rs`.
- Use the [`stellar-strkey`](https://crates.io/crates/stellar-strkey) crate (already a dependency) for any key encoding/decoding that the removed module was providing.

### Replace `xdr_decode` / `soroban_sdk::xdr` → `stellar-xdr`
- Remove the `crate::xdr_decode` import from `commands/mod.rs`.
- Use [`stellar-xdr`](https://crates.io/crates/stellar-xdr) (already a dependency) in its place.
- Implement any decode functions that `xdr_decode` was expected to provide using `stellar-xdr` types and methods.
- If the decoded output is not actually used anywhere, remove the calls entirely rather than keeping dead code.

---

## Acceptance Criteria

- [ ] `cargo check -p trellis_cli` reports no missing-module or missing-crate errors.
- [ ] Unit tests cover any new decode function introduced.

---

## Claiming This Issue

Comment on the issue to claim it. Reference `Closes #869` in your pull request description.
