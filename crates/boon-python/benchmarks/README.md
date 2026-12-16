# Boon performance benchmarks

```bash
cd crates/boon-python
uv run maturin develop --release --locked --uv
uv run --no-sync python benchmarks/bench_parse.py \
  --demo ../../match.dem --output ../../target/benchmarks/baseline.json
```

Replace `match.dem` with a local replay. Use the same file for each comparison.
Keep measurements and experiment notes in the ignored `target/benchmarks/`
directory at the repository root.

Use three layers to decide where to optimize:

| Layer | Measures | Entry point |
| --- | --- | --- |
| Python API | Actual datasets, grouped loads, snapshots, derived metrics, catalog reads | `bench_parse.py` |
| Rust parser | Preparation, event scans, class-filtered decode, fresh/prepared seeks | `cargo bench -p boon-deadlock --bench parse` |
| Developer CLI | Parsing, catalog verification and command formatting together | `cargo bench -p boon-dev --bench cli` |

The sibling pbdems2 benchmark suite covers bit readers, field paths, serializers
and entity decoding. Profile an expensive Boon workload before choosing which
of those microbenchmarks to optimize.

## Build and measure the Python API

From `crates/boon-python/`, build an optimized extension in your environment:

```bash
uv run maturin develop --release --locked --uv
uv run --no-sync python benchmarks/bench_parse.py --list

uv run --no-sync python benchmarks/bench_parse.py \
  --demo ../../match.dem --repeat 5 --warmup 1 \
  --threads 4 --segments 4 --output ../../target/benchmarks/baseline.json
```

`--build-profile` records your declared build profile; it does not change or
set compiler options. Always build first. Use `--build-profile debug` only
for smoke tests. `--no-sync` prevents uv from replacing the measured release
extension with an editable development build. The report records the actual
native library SHA-256, package versions, Git revision/diff, harness SHA-256,
demo SHA-256, OS, architecture, CPU model/count, host, and thread settings.

Pass `--demo` multiple times for a corpus. Inputs are explicit: a missing file
is an error, not a skipped benchmark or a substituted smaller demo.
The default cases cover construction, combat/economy groups, ability state,
sparse/periodic snapshots, cached combat access, and post-match summary.
Use `--case NAME` repeatedly to narrow the run. `--all` includes every registered dataset, full player/trooper frames, all derived metrics, and name
lookups. Full frames can use several GiB of RAM. Street Brawl cases are marked
skipped on standard matches; other failures produce a nonzero exit code.

```bash
# Shared serial pass versus individual property access versus cached access.
uv run --no-sync python benchmarks/bench_parse.py --demo ../../match.dem \
  --case load/combat --case sequential/combat --case cached/combat \
  --output ../../target/benchmarks/combat.json

# Combat and ability-state filtering, with an unchanged economy control.
uv run --no-sync python benchmarks/bench_parse.py --demo ../../match.dem \
  --case load/combat --case dataset/ability_ticks --case load/combat_state \
  --case load/economy --output ../../target/benchmarks/property-filtering.json

# Full extraction, targeted seeks, and parallel sampling.
uv run --no-sync python benchmarks/bench_parse.py --demo ../../match.dem \
  --case dataset/player_ticks --case snapshot/single --case snapshot/many \
  --case snapshot/sampled --case snapshot/kills --segments 1 \
  --output ../../target/benchmarks/snapshots-serial.json

# Uses local installed catalogs; prepare them before timing.
boon get
uv run --no-sync python benchmarks/bench_parse.py --demo ../../match.dem \
  --case names/cold --case names/warm --case dataset/breakables \
  --output ../../target/benchmarks/names.json

# Enemy hero icons, including history before selected ticks.
uv run --no-sync python benchmarks/bench_parse.py --demo ../../match.dem \
  --case minimap/single --case minimap/sampled \
  --output ../../target/benchmarks/minimap.json

# Compare initial, repeated and cached windows, modifier tracking and a combined load.
uv run --no-sync python benchmarks/bench_parse.py --demo ../../match.dem \
  --case snapshot/window --case snapshot/warm_window --case snapshot/cached_window \
  --case dataset/active_modifiers --case load/objectives_world \
  --output ../../target/benchmarks/parser.json

# Player states and mixed snapshots for in-play win probability.
uv run --no-sync python benchmarks/bench_parse.py --demo ../../match.dem \
  --case states/sampled --case snapshot/mixed \
  --output ../../target/benchmarks/state.json
```

The `snapshot/early`, `snapshot/single` and `snapshot/late` cases query one
tick at 10%, 50% and 90% of the replay on a fresh demo. All three window cases
select the same 65 ticks. `snapshot/window` starts with a fresh demo.
`snapshot/warm_window` first reads the opening tick of the window, so the timed
query extends the cached barrier history by up to 64 ticks.
`snapshot/cached_window` loads the complete player table first. Setup runs outside
the timer. Install a local catalog for `dataset/active_modifiers` and `dataset/urn`.

`states/sampled` uses the newest verified local catalog, which must provide
modifier states. A separate parser selects recorded world ticks every 64 ticks
before timing. `snapshot/mixed` reads player ticks, world ticks, and ziplines
every 4,096 ticks in one request.

`names/cold` clears parsed-map caches before every sample. `names/warm` fills
those caches outside the timer. The two cases include the public functions' normal local
file verification and returned dictionary copies. Each calls all five catalog
name functions. Network requests are blocked in every benchmark worker;
missing catalogs fail with installation instructions. Catalog fingerprints are
recorded for comparisons. Benchmarks do not download data.

## What the numbers mean

Each case runs in its own subprocess. Samples run sequentially, with a fresh
`Demo(preload=False)` for each warmup and repetition. `construct` measures this
lightweight construction; `construct/combat` measures construction with combat
preloading, including its parse time. For revisions predating the `preload`
argument, the harness explicitly calls the same grouped `load()` to measure that
workload. `cached/*` explicitly preloads the same
requested group outside the timer. Cache hits are never inferred from a timing
threshold. `sequential/*` uses one fresh Demo and accesses the group in order;
`load/*` requests the group together. Their shared work can differ.

- `init_seconds`: construction/open/verification and initial metadata parsing.
- `seconds`: the requested operation, excluding construction, explicit cached
  setup, output inspection, garbage collection and destruction. For `construct` and `construct/combat`,
  this is the constructor time instead.
- `cpu_seconds`: CPU across the process's threads during that operation.
- `process_peak_rss_bytes`: entire worker high-water RSS, including imports,
  warmup, construction, mapped pages, output inspection and allocator retention.
  Linux/macOS support this metric; other platforms report null. It is **not**
  the allocation size of the dataset or a RSS delta for each sample.
- `output_bytes`: Polars' estimated size of returned frame data; dictionary
  and Python overhead are not included.

Inputs are streamed through the OS page cache before timing. These are warm
file-cache measurements, not disk benchmarks. Initialization APIs share setup,
so their measurements are not additive. Derived metrics include acquisition of
their input datasets. `snapshot/many` selects eight ticks (beyond the four-tick
seek fast path); `sparse` selects three; `window` selects 65 adjacent ticks.

Every repetition compares schemas, row counts, tick bounds, value hash sums,
and position-sensitive hash sums outside the timer. Ordering is hashed from the
row-hash column plus row indices, avoiding an index-induced copy of wide frames.
For `stat_modifier_events`,
Rust HashMap iteration leaves simultaneous rows unordered: the checker accepts only
chronological ticks, then sorts those rows before hashing. This normalization is
outside timing and does not change the returned dataset. Other datasets retain
order-sensitive checks. Empty frames stay visible
as zero rows and do not establish useful coverage. Hashes are regression guards,
not collision-free correctness proofs; retain fixture tests and manual replay
checks. Compare using the same Polars version.

JSON is saved after each case, including failures. A timeout for each case defaults
to 1,800 seconds and can be set with `--timeout`. Reports retain all measured
samples plus median, minimum, maximum and sample standard deviation. Inspect
variation; do not infer a p95 from five runs.

## Compare revisions

Measure the two builds with **the same harness**, fixture contents, settings,
Python/Polars versions and machine. Run an idle machine with consistent power
settings; never compile, test or run another benchmark concurrently. Record
several alternating baseline/candidate runs for a serious optimization decision.

```bash
uv run --no-sync python benchmarks/compare.py \
  ../../target/benchmarks/baseline.json ../../target/benchmarks/candidate.json
```

The comparison refuses changed outputs, catalogs, cases, harnesses or environments.
A negative percentage means faster. `--allow-config-change` permits deliberate
segment/thread or build-profile experiments, while retaining output/catalog
checks. It does not turn a changed dataset into a correct optimization.

## Rust phases and CPU profiling

From the repository root:

```bash
export BOON_BENCH_DEMO="$PWD/match.dem"
cargo bench -p boon-deadlock --bench parse --locked -- --save-baseline before
# After rebuilding the candidate with the same benchmark harness:
cargo bench -p boon-deadlock --bench parse --locked -- --baseline before

# Fresh preparation versus reuse of the signon/index.
cargo bench -p boon-deadlock --bench parse --locked -- seek
# Execute each case once as a functional smoke test.
cargo bench -p boon-deadlock --bench parse --locked -- --test

# cargo-criterion can also maintain history and emit machine-readable results.
cargo criterion -p boon-deadlock --bench parse --locked \
  --message-format=json --history-id before > target/benchmarks/rust-before.jsonl
```

Criterion IDs include the demo filename. Keep its contents fixed (record the
SHA-256) and use different histories for different demos. Rust decode/init
benchmarks use one large owned input for each batch. Cloning is setup.
These phase timers include parser/result teardown. Seek
benchmarks do not time mapping or result teardown. They compare fresh preparation
with a reused prepared parser. `parse_send_tables` and `parse_class_info` both
pay shared signon/index preparation on fresh parsers; they are API costs rather
than disjoint internal stages.

`boon-dev` CLI benchmarks may acquire catalogs once before timing; install them
first with `boon get` for an offline run. They retain ordinary local
verification and formatting costs. They do not time process startup.

For attribution, use a symbols build and another CPU profile. Do not compare
instrumented timings with ordinary release runs:

```bash
CARGO_PROFILE_RELEASE_DEBUG=1 cargo build --release --locked \
  -p boon-deadlock --example profile_decode
BOON_PROFILE_ITERS=3 perf record -g --call-graph dwarf -- \
  target/release/examples/profile_decode
perf report
```

For Python API profiles, sample the child processes too (for example, `perf
record --inherit` on Linux). JSON `work_start_ns` / `work_end_ns` identify the
operation windows; preloads, hashing and setup otherwise appear in the same
process profile. The pbdems2 real-world allocation harness can investigate
allocations in another run; its instrumentation is not included in these timings.

CI runs helper tests and a short Python API smoke run on Python 3.13. It runs
the harness without timing assertions on shared runners.
