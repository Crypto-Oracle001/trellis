# Testing

## Running tests

```bash
cargo test
```

## Gas benchmarks

Gas benchmarks live in `benches/contract_bench.rs` and are run with:

```bash
cargo bench --bench contract_bench
```

Each benchmark prints a line containing a `benchmark` key (for example `init_1_milestone`) and its measured gas cost. The committed baseline in `baseline_gas_costs.json` uses the same `benchmark` key so that every entry can be matched by name.

## Comparing against the baseline

```bash
python3 scripts/compare_gas_costs.py
```

The script compares every benchmark result against the baseline by name and fails if:

- a benchmark result exceeds its baseline cost, or
- a baseline entry has no matching benchmark result.

## Updating the baseline

After an intentional gas change, regenerate the baseline from a real benchmark run:

```bash
cargo bench --bench contract_bench > bench_output.txt
python3 scripts/compare_gas_costs.py --update-baseline bench_output.txt
```

Review the diff in `baseline_gas_costs.json` and commit it together with the change that caused the gas difference. Do not hand-edit benchmark names; they must match the names printed by `cargo bench --bench contract_bench`.
