# 💻 CLI

```bash
pip install boon-deadlock
boon info match.dem
boon show match.dem kills --limit 20
boon summary match.dem --part snapshots
```

Boon includes two CLI tools.

- **Python CLI:** Install `boon-deadlock` with pip or uv. The package adds
  `boon` to your PATH. This command uses the library parser and prints
  [Polars](https://pola.rs) DataFrames. See [Python CLI](#inspect-deadlock-demos-with-the-boon-python-cli).
- **`boon-dev`:** This low-level Rust tool inspects entities, send tables,
  string tables, and raw messages. Build it from the repository. See
  [boon-dev](#inspect-source-2-state-with-boon-dev).

The two tools support `--help` for each command.

<a id="python-cli"></a>

## Inspect Deadlock demos with the Boon Python CLI

Installed with the `boon-deadlock` Python package:

```bash
pip install boon-deadlock   # or: uv add boon-deadlock
```

Run `boon --help` for the full list, or `boon <command> --help` for one command.
Pass `--json` (where available) for JSON output.

<a id="info"></a>

### Read match metadata with boon info

Match metadata: map, mode, build, duration, and result.

```bash
boon info match.dem
boon info match.dem --json
```

<a id="players"></a>

### Read the roster with boon players

The player roster (name, Steam ID, hero, team, start lane), with hero names resolved.

```bash
boon players match.dem
```

<a id="datasets"></a>

### List datasets with boon datasets

List every dataset that `show` can display.

```bash
boon datasets
```

<a id="show"></a>

### Read replay tables with boon show

Load and print any dataset as a table (or JSON). Dataset names come from
`boon datasets` (they mirror the `Demo` properties).

```bash
boon show match.dem kills --limit 20
boon show match.dem player_ticks --tail --limit 5
boon show match.dem objectives --json
boon show match.dem item_purchases --limit 10
```

**Options:**

| Flag | Description |
|------|-------------|
| `--limit <N>` / `-n <N>` | Maximum rows to show (`0` = all) |
| `--tail` | Show the last rows instead of the first |
| `--json` | Return JSON rows |

Item purchases include catalog-based `upgraded_from_ability_ids`.
The CLI uses the newest installed catalog, or downloads latest if none is installed.
Use Python `get_item_purchases(data_version=...)` to select a catalog explicitly.

<a id="summary"></a>

### Read post-match totals with boon summary

The post-match summary. Choose a part with `--part`.

```bash
boon summary match.dem
boon summary match.dem --part objectives
```

**Options:**

| Flag | Description |
|------|-------------|
| `--part <PART>` | `snapshots`, `last_hits`, `objectives`, `damage`, `healing`, `gold_sources`, or `all` (default: `last_hits`) |
| `--limit <N>` / `-n <N>` | Maximum rows to show (`0` = all) |
| `--json` | Return JSON |

<a id="stats"></a>

### Read match metrics with boon stats

Derived metrics from [`boon.stats`](api.md). Use the Python stat query methods
for hero values and ability bonuses; this command does not calculate them.

```bash
boon stats match.dem --metric kill-participation
boon stats match.dem -m time-dead
boon stats match.dem -m economy
boon stats match.dem -m lane-pairs --end-seconds 600
boon stats 108575009.dem -m combat --data-version 6712
```

**Options:**

| Flag | Description |
|------|-------------|
| `--metric <M>` / `-m <M>` | `kill-participation`, `time-dead`, `in-combat`, `economy`, `positioning`, `combat`, `lane`, `lane-pairs`, or `pickups` |
| `--end-seconds <S>` | Inclusive match-clock cutoff for lane metrics, default 600 |
| `--data-version <V>` | Matching boon-data client version for combat and pickups |
| `--limit <N>` / `-n <N>` | Maximum rows to show (`0` = all) |
| `--json` | Return JSON |

<a id="verify"></a>

### Check replay format with boon verify

Make sure the file has the correct Deadlock demo format.

```bash
boon verify match.dem
```

### Manage win probability models

```bash
boon models list                            # Published releases
boon models get glm-win-oracle/v1.0         # Print the verified file path
boon models installed                       # Offline, includes bundled GLMs
boon models get glm-win-oracle/v1.0 --force # Refresh a download
boon models remove glm-win-oracle/v1.0      # Delete the cached release
```

`boon models list` includes every published release tagged `model/*`.
Each command accepts `--json`. Full release tags such as
`model/glm-win-oracle/v1.0` also work. The default GLM is bundled with Boon.
See {ref}`win-probability-models` for cache locations and Python examples.

<a id="get-versions-and-remove"></a>

### Manage local game data with the Boon CLI

Download boon-data JSON catalogs and list client versions with source build dates,
build times, and local installation status:

```bash
boon get                         # latest client version in versions.json
boon versions                    # client version, build date/time, installed status
boon get 6712                     # a specific Deadlock client version
boon get 6795 --images map --images heroes  # selected image groups
boon get 6795 --images all         # all image groups
boon versions --local             # offline installation listing
boon remove 6712                  # remove a local version offline
```

All three commands support `--json`. Files are stored under `~/.boon/<client-version>/`.
`--images` accepts `map`, `heroes`, `abilities`, `items`, `icons`, or `all`.
Repeat it to select multiple groups. Files go under the version's `images/`
directory; the cached ZIP supports offline additions. The release must include images.
`get --force` replaces catalogs and images after their integrity checks.
Set a version for `remove VERSION`. It also removes corrupt caches.
See {doc}`data` for the Python API, integrity checks, cache configuration, and
how client versions differ from replay build numbers.

<a id="boon-dev"></a>

## Inspect Source 2 state with boon-dev

`boon-dev` reads raw demo data. Build it from the repository:

```bash
cargo build --release -p boon-dev
# Binary is at target/release/boon-dev
```

Run `boon-dev --help` for the command list.
Run `boon-dev <command> --help` for the options on a command.
Most commands support `--filter`, `--summary`, `--limit`, `--min-tick`, and
`--max-tick`. The global `--json` option selects JSON output.

<a id="commands"></a>

### Boon Rust CLI commands

| Command | Description |
|---------|-------------|
| `verify` | Make sure the file has the correct demo format. |
| `info` | File header and game info (build, map, playback time, match ID, mode, winner, players). |
| `messages` | List every command/packet in the demo with metadata. |
| `classes` | The class-id → network-name mapping. |
| `send-tables` | Serializer (send table) field schemas for each entity class. |
| `string-tables` | String tables from demo initialization. |
| `events` | Decoded game events (user messages); `--inspect` for full payloads. |
| `summary` | Post-match summary from the last-tick event. |
| `entities` | Entity state at a specific `--tick`. |
| `abilities` | Important ability usage events. |
| `ability-upgrades` | Hero ability-point spending (tier 1–3). |
| `ability-ticks` | Ability cooldown / charge state changes (change-only). |
| `shop-events` | Item shop transactions (purchase, upgrade, sell, swap). |
| `chat` | In-game chat messages. |
| `objectives` | Objective health for each tick (walkers, barracks, shrines, patron, mid boss). |
| `mid-boss` | Mid boss lifecycle events (spawn, kill, rejuv pickup/use/expire). |
| `troopers` | Alive lane trooper position/state for each tick. |
| `neutrals` | Neutral creep state changes (change-only). |
| `stat-modifiers` | Permanent stat-bonus change events (urn / breakable pickups). |
| `active-modifiers` | Active buff/debuff modifier events (applied/removed). |

Example:

```bash
# All player controllers at tick 10000, with up to 50 fields each
boon-dev entities match.dem --tick 10000 --filter CCitadelPlayerController --fields 50

# Count event types
boon-dev events match.dem --summary
```
