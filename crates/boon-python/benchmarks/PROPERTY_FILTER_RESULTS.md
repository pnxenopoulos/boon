# Selective replay decoding in Boon

Awpy's December parser work (`26e6484` and `b38b004`) narrows the properties
decoded for each entity class. Boon already used that approach for positions,
combat, abilities, ziplines and troopers. Both projects use pbdems2 to skip
unrelated entity updates when the recording supplies their lengths.

This comparison extends property selection to player states, enemy minimap
history, and player and world snapshots. The player query records the paths
used to resolve its field keys, including alternate field names. It also
selects controller inventories and the ownership, slot and ammo fields on
weapon classes. Replays that change schema after signon still use full fields.

Two additional changes affect wall time.

- Exact minimap queries replay from signon through the last requested tick.
  Earlier sightings still contribute to the last-seen columns.
- On the first sparse parallel player query, the calling thread reads barrier
  changes from signon while the remaining workers decode the original keyframe
  ranges. The join uses the tick and complete pawn handle. Subsequent queries
  reuse the timeline. Direct seeks and single-worker reads remain serial.

## Release build measurements

Median elapsed milliseconds for a fresh `Demo(preload=False)`, excluding
construction. Each case ran in a separate process with a warm file cache,
one warmup, three measurements, and four segments and threads on an AMD
Ryzen 7 7800X3D under WSL with Python 3.13.14 and Polars 1.38.0.
The baseline was Boon `3f488ea`. Both builds used
the same benchmark harness and verified catalogs with version 6899 selected
for player states.

| Operation | Street Brawl before | After | Change | Standard before | After | Change |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Player states every 64 ticks | 323.7 | 204.3 | -36.9% | 1485.9 | 1058.1 | -28.8% |
| Minimap every 64 ticks | 375.6 | 268.3 | -28.6% | 1749.3 | 1289.6 | -26.3% |
| Minimap at midpoint | 378.6 | 131.3 | -65.3% | 1756.2 | 665.7 | -62.1% |
| Player snapshots every second | 204.4 | 116.0 | -43.2% | 1042.0 | 756.8 | -27.4% |
| Player, world and zipline snapshots every 4,096 ticks | 304.2 | 202.9 | -33.3% | 1498.3 | 1187.4 | -20.8% |
| All world ticks | 31.4 | 29.1 | -7.4% | 158.4 | 130.9 | -17.4% |
| All player ticks | 320.6 | 293.6 | -8.4% | 1791.1 | 1470.5 | -17.9% |
| Kills (control) | 190.4 | 191.7 | +0.7% | 975.8 | 985.5 | +1.0% |

Match 97104148 was a Street Brawl with 57,513 ticks. Match 132774300 was
a standard match with 184,587 ticks. The control was `dataset/kills`.
The reports matched on row counts, schemas, ordered row hashes and tick
bounds. These timings describe the two replays measured here.

## Worker allocation and peak memory

Using one worker for barrier history on every cold query made dense exports
slower with two workers. On the standard demo, exporting all player ticks
went from 2.485 s to 3.098 s. The final implementation limits overlap to
requests estimated to select at most one eighth of the match. This is a
scheduling heuristic. Dense queries keep the full decode worker count and
finish each frame on its worker. The two-worker recheck measured 2.168 s
for the same full export and 1.306 s for one-second samples, down from
1.523 s for those samples. This check used two repetitions after one warmup.

For mixed snapshots, peak process RSS fell from 210 to 203 MiB on the
short replay and from 619 to 608 MiB on the standard one. Full player
exports on the standard replay varied across isolated four-worker runs.
Peak RSS rose from 1,851 to 2,042 MiB on the first comparison and fell
from 1,821 to 1,719 MiB when repeated in reverse build order. The repeat
also reduced elapsed time from 1.579 s to 1.453 s. Peak RSS includes
output fingerprinting, so these measurements do not establish a memory
saving for full exports.

## Reproduce

From `crates/boon-python`, run the same harness against each optimized build.
Use the same local catalogs and replace `before` with `after` for the second run.

```bash
uv run --no-sync python benchmarks/bench_parse.py \
  --demo ../../97104148.dem --demo ../../132774300.dem \
  --case states/sampled --case minimap/sampled --case minimap/single \
  --case snapshot/sampled --case snapshot/mixed --case dataset/world_ticks \
  --case dataset/player_ticks --case dataset/kills \
  --threads 4 --segments 4 --repeat 3 --warmup 1 \
  --output ../../target/benchmarks/before.json
uv run --no-sync python benchmarks/compare.py \
  ../../target/benchmarks/before.json ../../target/benchmarks/after.json
```
