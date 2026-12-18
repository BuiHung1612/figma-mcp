# Synthetic index-search benchmark

Build a release binary and run from the repository root with Node.js 22 or later:

```sh
cargo build --locked --release
node scripts/bench-index.mjs --binary target/release/figma-rust-mcp > index-baseline.json
```

The runner starts fresh daemons on random loopback ports with temporary homes,
feeds generated page/section snapshots through WebSocket, and calls `figma_read`
over the normal MCP HTTP route. It never connects to an installed daemon or a
real Figma file. Every measured result must come from a complete index and
match the expected fixture and ordering. The two-tab run submits searches to
two different documents concurrently. Results contain binary identity, machine,
sample counts, and nearest-rank p50/p95 in milliseconds.

- **First indexed**: first broad search after ingesting each fresh index; not
  cold disk, startup time, or an unindexed/live Figma traversal.
- **Warm**: repeated small-limit queries, broad on the whole page or one section,
  plus a no-hit whole-page query.
- **Health**: a lightweight independent request, idle and alongside broad
  search. This includes transport/scheduling as well as shared-state contention;
  it does not instrument the mutex or measure exact lock wait.

Use identical flags and optimization profiles for A/B comparisons and rerun
with the Mac idle. The default can be overridden with `--sizes`, `--repeats`, and
`--rounds`; use at least 20 fresh runs before interpreting a first-search p95.

## Initial baseline (v10.3.0)

One Apple M2 (8 cores), Node 26.13.1, 10 fresh runs per size and 20 warmed
rounds per run. Warm samples per case: 200 for one tab, 400 for two.
Representative local run; not a prediction of real Figma latency.

| Nodes/tab | Tabs | Warm global broad p50 / p95 | Warm section broad p50 / p95 |
| ---: | ---: | ---: | ---: |
| 1,000 | 1 | 0.44 / 1.03 ms | 0.48 / 1.13 ms |
| 1,000 | 2 | 0.52 / 0.99 ms | 0.58 / 1.15 ms |
| 10,000 | 1 | 1.24 / 1.80 ms | 1.90 / 3.26 ms |
| 10,000 | 2 | 2.33 / 4.40 ms | 4.15 / 9.03 ms |
| 100,000 | 1 | 28.76 / 69.79 ms | 59.52 / 122.10 ms |
| 100,000 | 2 | 55.47 / 132.84 ms | 115.88 / 239.85 ms |

At 100,000 nodes/tab and two tabs, `/health` p95 was 1.41 ms idle and 71.69 ms
alongside broad searches. This warrants investigating contention under large
queries, not claiming that every request waits on the mutex for 70 ms.

## Before/after: bounded selection and scoped parent memoization

Same machine and fixture, two local binaries built with identical options
(`cargo rustc --offline --locked -j 2 -- -C opt-level=3 -C debuginfo=0`;
dependencies unchanged). Ran baseline/candidate, then candidate/baseline.
Each measurement window used 2 fresh runs and 16 warmed rounds
(32 one-tab and 64 two-tab samples per warm case). Ranges below are the two
windows' p95 values, not pooled samples.

| 100,000 nodes/tab | Tabs | Before p95 | After p95 |
| --- | ---: | ---: | ---: |
| Global broad search | 1 | 22.55–25.61 ms | 9.13–12.38 ms |
| Global broad search | 2 | 47.15–48.58 ms | 21.74–22.10 ms |
| Section broad search | 1 | 44.59–51.09 ms | 18.18–18.76 ms |
| Section broad search | 2 | 99.15–107.15 ms | 36.20–41.44 ms |

The 1,000-node control had sub-millisecond-to-low-millisecond p95 swings;
100,000-node no-hit searches remained in broadly similar p95 ranges. The
second baseline window may include ordinary background build load. Both paired
windows showed the broad-query improvement, without any change in ordered hits.
