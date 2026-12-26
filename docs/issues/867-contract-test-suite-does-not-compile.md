# Issue #867 — Contract test suite does not compile (~65 errors)

**Repository:** [Trellis-Ecosystem/trellis](https://github.com/Trellis-Ecosystem/trellis)
**Issue:** [#867](https://github.com/Trellis-Ecosystem/trellis/issues/867)
**Component:** `contracts/trellis_core` — test suite

---

## Dependencies

This issue depends on **#864, #865, #866**. Those PRs must be merged before this one can be built or tested.

---

## Problem

After the library itself compiles, running `cargo test -p trellis_core` still fails with approximately 65 errors. The root causes are:

### 1. Missing `token` field on `Milestone` initialisers
`Milestone` gained a new `token` field, but roughly 45 test struct initialisers across the test files do not set it, causing compile errors throughout the suite.

### 2. Non-existent names used in tests
Several identifiers referenced in the test files do not exist in the current codebase:

| Reference used in tests | Problem |
|---|---|
| `EscrowStatus::Released` | Variant does not exist |
| `client.create_agreement` | Method does not exist on client |
| `Address::generate` | Requires a trait import that is missing |
| `Ledger::set_timestamp` | Method does not exist |
| `test_utils::milestones_from_token_amounts` | Function does not exist |

### 3. Wrong argument counts on client calls
Several test call sites pass the wrong number of arguments to contract client methods.

---

## Affected Files

```
contracts/trellis_core/src/test.rs
contracts/trellis_core/src/test_utils.rs
contracts/trellis_core/src/test_settlement.rs
contracts/trellis_core/src/test_properties.rs
contracts/trellis_core/src/test_panic_boundaries.rs
contracts/trellis_core/src/test_storage.rs
```

---

## Fix

1. Add the `token` field to every `Milestone` initialiser across all test files.
2. Build milestones through a single helper function in `test_utils.rs` so that future field additions require only a one-line change in that helper, not 45 edits.
3. Replace or remove each non-existent identifier:
   - Find the correct `EscrowStatus` variant name from `types.rs`.
   - Use the correct method name for agreement creation from the generated client.
   - Add the required trait import for `Address::generate`.
   - Use the correct ledger helper for setting timestamps in the test environment.
   - Implement or remove `milestones_from_token_amounts` in `test_utils.rs` depending on whether it is still needed.
4. Fix all argument-count mismatches on client calls by matching each call site to the current function signature.
5. **Do not delete tests** to make the suite pass — all existing tests must continue to exist.

---

## Acceptance Criteria

- [ ] `cargo test -p trellis_core` compiles and all tests pass.
- [ ] `make test-snapshots-update` leaves no diff (snapshot files stay in sync).

---

## Claiming This Issue

Comment on the issue to claim it. Reference `Closes #867` in your pull request description.
