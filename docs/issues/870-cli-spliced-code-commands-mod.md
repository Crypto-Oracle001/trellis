# Issue #870 — CLI does not compile: spliced code in `commands/mod.rs`

**Repository:** [Trellis-Ecosystem/trellis](https://github.com/Trellis-Ecosystem/trellis)
**Issue:** [#870](https://github.com/Trellis-Ecosystem/trellis/issues/870)
**Component:** `cli/trellis_cli` — `src/commands/mod.rs`

---

## Dependencies

This issue depends on **#863**. That PR must be merged before this one can be built or tested.

---

## Problem

`cli/trellis_cli/src/commands/mod.rs` contains several merge leftovers that prevent the file from compiling:

| Location | Problem |
|---|---|
| ~line 1863 | Extra stray lines and an orphaned `}` after `milestone_status_args` |
| Milestone status handler | `agreement_id` argument is duplicated; history recording has been removed |
| `format_config_report` | Function body has no closing `}` |
| `run_health` | Contains a broken `InvokeOutput { ... }` struct literal that does not parse |
| ~lines 2222–2270 | Bodies of `build_milestone_ids_json` and `build_milestones_scval` are intermixed with each other |

---

## Affected Files

```
cli/trellis_cli/src/commands/mod.rs
```

---

## Fix

Use git history to recover the original versions of each affected function:

```sh
git log -p -- cli/trellis_cli/src/commands/mod.rs
```

Steps for each broken location:

1. **~line 1863 — stray `}` after `milestone_status_args`:** Remove the extra lines and orphaned brace.
2. **Milestone status handler:** Remove the duplicate `agreement_id` argument. Re-add history recording so it matches the behaviour before the bad merge.
3. **`format_config_report`:** Add the missing closing `}` to complete the function body.
4. **`run_health` — broken `InvokeOutput` literal:** Reconstruct the struct literal from the git log, ensuring all required fields are present and the syntax is valid.
5. **`build_milestone_ids_json` / `build_milestones_scval` (~lines 2222–2270):** Separate the two function bodies. Each function should contain only its own logic.

---

## Acceptance Criteria

- [ ] `rustfmt --check` exits without errors on `commands/mod.rs`.
- [ ] Together with the other CLI build fixes (#868, #869), `cargo test -p trellis_cli` compiles and all tests pass.

---

## Claiming This Issue

Comment on the issue to claim it. Reference `Closes #870` in your pull request description.
