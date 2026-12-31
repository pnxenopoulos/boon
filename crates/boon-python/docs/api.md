# 📚 API Reference

(demo)=
## Boon Demo API

```python
from boon import Demo

demo = Demo("match.dem")
```

A Deadlock demo file. The constructor reads the file header, file information,
and first tick for match metadata, then preloads kills, damage, and abilities in
one shared pass. Other datasets load on first access. Combat parsing errors are
reported during construction when preloading is enabled.

Use `Demo("match.dem", preload=False)` for construction without combat preloading. This
keyword-only option disables combat preloading; datasets stay available on
first access or through `demo.load(...)`. CLI commands use this mode to load
only the datasets they request.

**Raises:**

- `FileNotFoundError` -- If the file does not exist.
- `InvalidDemoError` -- If the file is not a correct demo.
- `DemoHeaderError` -- If necessary fields (build number, map name) are missing from the file header.
- `DemoInfoError` -- If necessary fields (playback ticks, playback time) are missing from the file info.

**Parameters:**

- **path** (`str`) -- Path to the `.dem` file.
- **preload** (`bool`, keyword-only) -- Load kills, damage, and abilities during construction. Default: `True`.

<a id="methods"></a>

### Boon Demo methods

#### `player_states(...)`

Read player state names at selected ticks or every recorded tick.
Set `data_version` to a boon-data client version. Use `steam_ids` to select players.
See {doc}`player-states` for columns, mask sources, and missing values.

#### `calculate_hero_stats(...)`

Calculate hero stats at selected ticks. Select stats with `HeroStat` enum members
or their matching strings. See the [full value table](hero-stats.md) for names and units.
Set `data_version` and use `steam_ids` to select players.
Use `mode="current"` (default) for supported active effects, or `mode="baseline"`
for passive and permanent inputs. `StatMode` enum members also work. Results
include the selected mode.
See {doc}`hero-stats` for supported stats, modes, equations, input sources, and limits.
See [feature examples](examples.md#query-boon-stats-states-and-ammo) for complete calls.

#### `calculate_ability_stats(...)`

Calculate bonus percentages for each ability. Select stats with `AbilityStat` enum members
or their matching strings. See [Percentage rules](ability-stats.md#boon-ability-bonus-names-and-v1-rules)
for all accepted names.
Set `ticks`, `data_version`, and optional `steam_ids`.
Use `mode="current"` (default) for supported active effects, or `mode="baseline"`
for passive bonuses, permanent changes, and persistent imbues.
See {doc}`ability-stats` for targeting filters, equations, and limits.

#### `imbues(...)`

Read item imbue selections and their catalog effects.
Set `ticks`, `data_version`, and optional `steam_ids`.
See {doc}`ability-stats` for result tables and missing inputs.

#### `get_item_purchases(...)`

```python
purchases = demo.get_item_purchases(data_version="6712")
```

Read item changes with catalog component links in `upgraded_from_ability_ids`.
Use `data_version` for an exact client version.
Without `data_version`, use the newest installed catalog. Download latest if none is installed.
See {ref}`item-purchase columns <item-purchases>` and [upgrade examples](examples.md#read-boon-item-upgrade-links).

#### `verify()`

```python
demo.verify()  # -> bool
```

Make sure the file starts with the demo magic bytes. Correct magic bytes give `True`.

The constructor runs this check. An existing `Demo` instance always returns `True`.

---

#### `available_datasets()`

```python
Demo.available_datasets()  # -> list[str]
```

Return all dataset names. You can pass these names to `load()` or access them as properties.
The accepted strings are:

```text
abilities, ability_upgrades, ability_ticks, ability_usages, active_modifiers, breakables, chat,
damage, flex_slots, item_purchases, kills, melee_attacks, mid_boss, neutrals, objectives,
parries, player_ticks, rift, sinners_sacrifice, stat_modifier_events, troopers, urn,
world_ticks, zipline_nodes, zipline_changes, street_brawl_ticks, street_brawl_rounds
```

The two `street_brawl_*` names apply only to a Street Brawl demo. There is no Python
dataset enum. Calculated stats, state lists, imbues, and enemy minimap queries
use separate methods; their names are not accepted by `load()`.

---

#### `load()`

```python
demo.load("kills", "player_ticks", "world_ticks")
```

Load one or more datasets from the demo. Use `available_datasets()` to get accepted names.

For a mixed export, use `Demo("match.dem", preload=False)` and request the
datasets together. Boon reuses cached tables. It reads events and state
changes in match order so that cooldowns and modifier lifetimes carry across
keyframes. World ticks can share this pass.

Player and trooper snapshots use parallel replay segments. Both zipline
tables share one history, which Boon also caches for later snapshot queries.
When workers are available, these independent reads can run alongside the
event pass. The default worker budget comes from the available CPU count.
Set `BOON_TICK_SEGMENTS=1` for sequential playback.

Boon selects the pawn, controller and ability fields needed by the requested
datasets, including `active_modifiers` and `urn`. Replays with later schema
changes use full field decoding.

**Parameters:**

- **\*datasets** (`str`) -- One or more dataset names to load.

**Raises:**

- `ValueError` -- If an unknown dataset name is provided.
- `NotStreetBrawlError` -- If a street brawl dataset is requested on a non-street-brawl demo.

---

#### `tick_to_seconds()`

```python
demo.tick_to_seconds(10000)
```

Convert a tick number to elapsed seconds. The result does not include paused time.
The method loads `world_ticks` on the first call to find pauses.

**Parameters:**

- **tick** (`int`) -- The game tick to convert.

**Returns:** `float` -- The elapsed time in seconds, without pauses.

---

#### `tick_to_clock_time()`

```python
demo.tick_to_clock_time(10000)
```

Convert a tick number to a clock time string, such as `"3:14"` or `"12:34"`.
The result does not include paused time. The method loads `world_ticks` on the first
call to find pauses.

**Parameters:**

- **tick** (`int`) -- The game tick to convert.

**Returns:** `str` -- A formatted clock time string.

---

#### `tick_to_match_seconds()`

```python
demo.tick_to_match_seconds(10000)
```

Convert a demo tick to match-clock seconds, with pauses not included.
The method subtracts `pregame_seconds` from elapsed demo time.
The result is zero at `game_start_tick` and negative before the match starts.

**Parameters:**

- **tick** (`int`) -- The game tick to convert.

**Returns:** `float | None` -- Match-clock seconds, or `None` when `pregame_seconds`
is unavailable.

---

#### `tick_to_match_clock()`

```python
demo.tick_to_match_clock(10000)
demo.tick_to_match_clock(500)  # A pregame tick can show a negative clock.
```

The formatted counterpart to `tick_to_match_seconds`. Pre-game ticks read as a
negative clock.

**Parameters:**

- **tick** (`int`) -- The game tick to convert.

**Returns:** `str | None` -- A formatted match-clock string, or `None` when
`pregame_seconds` is unavailable.

#### `snapshots()`

```python
demo.snapshots(every=64)                          # every 64 ticks
demo.snapshots(ticks=[29000, 30000])              # specific ticks
demo.snapshots(start_tick=29000, end_tick=30000)  # a contiguous window
demo.snapshots("troopers", events="kills")        # troopers at kill ticks
demo.snapshots(["player_ticks", "world_ticks"], seconds=1.0)  # -> dict
demo.snapshots(ticks=10000, data_version="6712")  # add calculated ammo
```

Read state for each tick only at selected ticks.
Player, world, and trooper queries use direct seeks for up to four explicit ticks.
Larger selections use parallel keyframe segments. Zipline queries use a cached
serial history; see {doc}`ziplines`.
Barrier history and calculated ammo can use extra passes.
Sampling usually uses less memory than loading and filtering a full `player_ticks` frame.

- **`datasets`** -- which snapshot dataset(s): `"player_ticks"` (default),
  `"world_ticks"`, `"troopers"`, `"ziplines"`, or a list.
- **`ticks`** -- a specific tick or list of ticks.
- **`every`** / **`seconds`** -- a periodic stride (mutually exclusive).
- **`events`** -- sample at the `tick` values in a named dataset, or a list.
  Accepts the dataset names above except `"rift"`, which has no `tick` column.
  Sampling a table with a row at each tick can load that full table. Street Brawl
  names apply only to a Street Brawl demo.
- **`start_tick`** / **`end_tick`** -- restrict to a contiguous window.

Return one DataFrame for one dataset. Return a dictionary for multiple datasets.
A window without another selector returns each tick in the window. A request
without a selector raises `ValueError`.

Player rows always include `ammo_fraction` from the primary weapon's
`m_flAmmoFrac`. Missing, invalid, or ambiguous values are null. This field uses no catalog. Alternate weapons and selected spells do not replace the primary gun.

Set `data_version` to add these columns to `player_ticks`. Use a client version
from `boon versions`. Boon downloads a missing version. This option runs extra
stat and state queries at the selected ticks; include `player_ticks` in the request.

| Column | Type | Description |
|--------|------|-------------|
| `ammo` | `UInt32`, nullable | `ammo_fraction * max_ammo`, rounded to the nearest integer; halves round up |
| `max_ammo` | `UInt32`, nullable | Finite capacity from the `clip_size` rule |
| `unlimited_ammo` | `bool`, nullable | `INFINITE_CLIP` is present in the recorded predicted-state mask |
| `ammo_status` | `str` | `calculated`, `partial`, or `unresolved` |
| `ammo_diagnostic` | `str`, nullable | Missing inputs or calculation limits |

Partial capacity produces partial ammo. Missing capacity makes the two counts null.
A missing fraction makes `ammo` null, but can leave `max_ammo` available.
Unknown state bits make `unlimited_ammo` null unless `INFINITE_CLIP` is present.
Missing or duplicate Steam IDs leave calculated ammo and state values null.
Unlimited ammo does not change the counts to infinity. `demo.player_ticks` and `demo.load("player_ticks")` do not calculate these added fields.

(enemy-minimap-ticks)=
#### `enemy_minimap_ticks(*, ticks=None, every=None)`

Read recorded enemy hero icons from each team's minimap channel. Each row
identifies an observing team and an enemy icon at a completed demo tick.
This is shared team information, not an individual player's line of sight.
The method reads `CCitadelTeam.m_vecFOWEntities` entries with class code 1.
Other map icons are excluded. No boon-data catalog is needed.

```python
icons = demo.enemy_minimap_ticks(ticks=[10000])
sampled = demo.enemy_minimap_ticks(every=64)
```

- **`ticks`** (`Sequence[int] | None`) -- Exact demo ticks to return.
- **`every`** (`int | None`) -- Positive interval between sampled ticks.

Omit both arguments to return every recorded tick. Pass only one selector;
`ticks=[]` returns an empty DataFrame with the same column types.
Each call scans the replay, including unsampled ticks, to preserve last-seen
history. Missing source entries do not produce rows.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `Int32` | Completed demo tick |
| `observer_team` | `Int64` | Team receiving the minimap channel: 2 or 3 |
| `target_team` | `Int64` | Enemy team: 2 or 3 |
| `target_hero_id` | `Int64`, nullable | Hero ID from the current pawn |
| `target_steam_id` | `UInt64`, nullable | Steam ID from a unique active controller bound to that pawn |
| `target_entity_index` | `Int32`, nullable | Resolved pawn entity index |
| `target_entity_serial` | `UInt32`, nullable | Pawn serial that distinguishes reuse of the index |
| `fow_entity_index_raw` | `Int64` | Decoded source entity index, kept even if unresolved |
| `visible_on_map` | `bool`, nullable | Recorded icon visibility |
| `map_x` | `Int64`, nullable | Current minimap X, from 0 to 255, only while shown |
| `map_y` | `Int64`, nullable | Current minimap Y, from 0 to 255, only while shown |
| `tick_hidden_raw` | `Int64`, nullable | Recorded hidden-tick field; its meaning and units are not inferred |
| `last_seen_tick` | `Int32`, nullable | Most recent shown tick for this team and pawn lifetime |
| `last_seen_x` | `Int64`, nullable | Minimap X at that shown tick |
| `last_seen_y` | `Int64`, nullable | Minimap Y at that shown tick |

Minimap coordinates are not world coordinates. Current coordinates are null
when the icon is hidden, visibility is unknown, or either coordinate is invalid.
Last-seen values require a resolved pawn and an earlier or current shown position.
They are kept separately for each observing team and pawn lifetime.

Missing pawns leave target identity fields null. Controller bindings use full
handles, including serials. `target_steam_id` is null if no valid binding or
Steam ID exists, current handles identify different pawns, or multiple
controllers claim the same pawn.
Use `target_steam_id` to join to `demo.players`; do not join null IDs.

**Returns:** `polars.DataFrame` with the columns above.

**Raises:** `ValueError` if both selectors are supplied or `every <= 0`.

See [enemy minimap icons](examples.md#read-boon-enemy-minimap-icons) for a query example.

(summary)=
#### `summary()`

```python
summary = demo.summary()
summary["snapshots"]     # Player totals and state at each recorded snapshot
summary["gold_sources"]  # Souls, kills, and damage by source at each snapshot
summary["last_hits"]     # Final last-hit totals
summary["objectives"]    # Recorded objective results
summary["damage"]        # Source-to-target matrix: interval amounts and totals
summary["healing"]       # Healing and regeneration from that matrix
```

Boon decodes the demo's `PostMatchDetails` message. These tables contain recorded
post-match statistics. They do not estimate healing from changes in health.
The first call builds and caches all six tables.

- **`snapshots`** has one row for each player and `snapshot_time_s`. It includes
  `steam_id`, `hero_id`, `kills`, `deaths`, `assists`, `net_worth`, `denies`,
  `level`, `lane`, `creep_kills`, and `neutral_kills`.
  Recorded damage totals are `player_damage`, `creep_damage`, `neutral_damage`,
  `boss_damage`, `self_damage`, and `player_damage_taken`.
  Healing totals are `player_healing`, `teammate_healing`, and `self_healing`.
  `barrier_absorption` is damage stopped by barriers this player provided
  (recorded `player_barriering`). Healing has its own counters.
  `damage_absorbed` is damage stopped by barriers on this player.
  Other recorded counters are `damage_mitigated`, `damage_absorbed`,
  `absorption_provided`, `heal_prevented`, and `heal_lost`.
  The added counters are null when missing from the message.
  Existing gold and orb columns stay available. Their prefixes are `player_*`,
  `lane_creep_*`, `neutral_creep*`, `boss_*`, `treasure_*`, `denies_*`,
  `team_bonus_*`, `breakable_*`, `assassinate_*`, `trophy_collector_*`,
  `cultist_sacrifice_*`, `assists_*`, and `unknown_*`.
  The `unknown_*` columns refer to the Goose Egg source.
- **`gold_sources`** has one row for each recorded player, snapshot, and soul source.
  Columns are `snapshot_time_s`, `steam_id`, `hero_id`, `source_id`,
  `source_name`, `gold`, `gold_orbs`, `kills`, and `damage`.
  The counters are cumulative at that snapshot. `gold` and `gold_orbs` keep
  the two counters from the message. Use `snapshots.net_worth` for net worth.
  Source names are protobuf names, such as `k_ePlayers`, `k_eLaneCreeps`, and
  `k_eAssists`. Unknown IDs stay available as `unknown_<id>`.
  Missing source IDs, names, or counters are null. This table keeps sources
  that have no column in `snapshots`.
- **`last_hits`** contains `steam_id`, `hero_id`, and the final scoreboard `last_hits` total.
- **`objectives`** contains `team_objective_id`, `team`, `destroyed_time_s`,
  `first_damage_time_s`, `creep_damage`, `player_damage`, and
  `player_spirit_damage`. Missing times are null.
- **`damage`** contains the full recorded matrix. Each row identifies a
  `dealer_steam_id`, `target_steam_id`, `source_name`, `stat_type`, and
  `sample_time_s`. `dealer_hero_id` and `target_hero_id` identify roster heroes.
  Non-player sources and targets have null hero IDs.
  `damage` is the amount for the interval from `interval_start_s` to
  `sample_time_s`. **`total` is the recorded cumulative amount at `sample_time_s`.**
  `stat_type` is `damage`, `healing`, `heal_prevented`, `mitigated`, `lethal`, or
  `regen`. Unknown values use `unknown_<id>`.
  `is_category=True` marks broad source categories such as `Bullet`, `Ability`,
  `Melee`, `Misc`, and `UnknownAbility`. These rows duplicate specific sources.
  Select categories or specific sources before aggregation. Do not add them together.
- **`healing`** selects `healing` and `regen` rows from the matrix and does not include
  category duplicates. Columns are `interval_start_s`, `interval_end_s`,
  `healer_steam_id`, `healer_hero_id`,
  `target_steam_id`, `target_hero_id`,
  `source_name`, `stat_type`, `amount`, and `total`.
  `amount` is the interval amount. **`total` is the recorded cumulative amount
  at `interval_end_s`.** Periods with no increase stay in the table.
  `stat_type` identifies healing or regeneration. `source_name` keeps the
  recorded item, ability, modifier, or other source label.

Times use match-clock seconds. Player snapshots and matrix samples can use
**different reporting periods**. Use their recorded times; do not assume a fixed
interval or join them by row number. Sparse matrix histories start at later
samples. Boon does not add rows for unrecorded periods.
Hero IDs come from the match roster. Steam IDs identify players across hero changes.
Use Steam IDs to join these tables to `demo.players`.
Boon matches summary account IDs to recorded Steam IDs.
IDs use UInt64. Unmatched accounts and non-player sources have null Steam IDs.
Do not group or join null Steam IDs as if they were one player. Tables do not return player slots.

To get a total at one reporting period, select that time and sum `total` across
sources. **Do not sum `total` across reporting periods.** To combine periods,
sum the interval column (`damage` or `amount`).

```python
import polars as pl

summary = demo.summary()
healing = summary["healing"]
matrix = summary["damage"]
period = matrix["sample_time_s"].max()  # Select a recorded reporting period

steam_id = demo.players["steam_id"][0]  # Select a player

# Healing and regeneration totals by player and type at each period.
healing_totals = healing.filter(pl.col("healer_steam_id").is_not_null()).group_by(
    "interval_end_s", "healer_steam_id", "stat_type"
).agg(pl.col("total").sum())

# Healing or regeneration by source for one player at one period.
healing_sources = healing.filter(
    (pl.col("interval_end_s") == period) & (pl.col("healer_steam_id") == steam_id)
).group_by("stat_type", "source_name").agg(pl.col("total").sum())

# Souls by source. This table uses the player snapshot schedule.
souls = summary["gold_sources"].filter(pl.col("steam_id") == steam_id)

# Damage dealt by type at one period: use only broad categories.
damage_types = matrix.filter(
    (pl.col("sample_time_s") == period)
    & (pl.col("stat_type") == "damage")
    & pl.col("is_category")
    & pl.col("dealer_steam_id").is_not_null()
).group_by("dealer_steam_id", "source_name").agg(pl.col("total").sum())

# Damage to/from players: use only specific sources to prevent duplicates.
player_damage = matrix.filter(
    (pl.col("sample_time_s") == period)
    & (pl.col("stat_type") == "damage")
    & ~pl.col("is_category")
    & pl.col("dealer_steam_id").is_not_null()
    & pl.col("target_steam_id").is_not_null()
).group_by("dealer_steam_id", "target_steam_id").agg(pl.col("total").sum())

# Optional square matrix: rows deal damage, columns receive damage.
damage_matrix = player_damage.pivot(
    on="target_steam_id", index="dealer_steam_id", values="total"
)
```

**Returns:** `dict[str, polars.DataFrame]` with the six tables above.

**Raises:** `DemoMessageError` if the post-match message is missing or invalid.

(player-metrics)=
#### Player and lane statistics

These methods return Polars DataFrames. Individual results include `steam_id`,
`hero_id`, and `team_num`. Use `steam_id` to join players across hero changes.

```python
from boon import Demo

demo = Demo("108575009.dem", preload=False)
version = "6712"  # Match this to the replay's boon-data client version.
economy = demo.economy_stats()
position = demo.positioning_stats()
combat = demo.combat_stats(data_version=version)
bonuses = demo.pickup_stats(data_version=version)
laners = demo.lane_stats(end_seconds=600)
pairs = demo.lane_stats(end_seconds=600, by="lane")
```

Economy, positioning and combat use unpaused regulation ticks through game
over. Tick bounds are inclusive. Empty windows and missing regulation time
raise `ValueError`. Boon uses the HUD duration to exclude pregame ticks when
available. See `regulation_ticks` for the fallback in older recordings.

**`economy_stats(end_tick=None)`** reads the live scoreboard at the last active
tick through the cutoff. It includes `tick`, `net_worth` (gold), `deaths`,
`hero_damage`, and `objective_damage`.

| Column | Calculation |
| --- | --- |
| `damage_per_minute`, `souls_per_minute` | Hero damage or net worth divided by elapsed regulation minutes |
| `pct_team_damage`, `pct_team_souls` | Percent of the team's hero damage or net worth. Null for incomplete or zero team totals |
| `damage_per_death` | Hero damage divided by at least one death |
| `damage_per_net_worth` | Hero plus objective damage divided by net worth. Null at zero net worth |

**`positioning_stats(start_tick=None, end_tick=None)`** measures movement
between consecutive living samples. Death and respawn jumps are excluded.
Position gaps leave the player's movement results null. Missing Patrons leave
the map-relative columns null.

| Column | Meaning |
| --- | --- |
| `ticks_alive`, `seconds_alive`, `pct_alive` | Time alive and uptime as a percentage of the window |
| `distance`, `average_speed` | Horizontal path in Source units and units per second alive |
| `pct_enemy_half` | Percent of alive ticks closer to the enemy Patron |
| `avg_depth_pct` | Mean position projected onto the line from own Patron (0%) to enemy Patron (100%), clamped to that range |
| `pct_own_zone`, `pct_middle_zone`, `pct_enemy_zone` | Percent of alive ticks below 42% depth, from 42% through 58%, and above 58% |
| `avg_patron_distance_pct` | Mean horizontal distance from own Patron as a percentage of the distance between Patrons |

**`combat_stats(start_tick=None, end_tick=None, radius_meters=30, data_version=None)`**
reads the recorded `IN_COMBAT` state. The separate `in_combat()` helper uses
damage timers. `ticks_in_combat`, `seconds_in_combat`, and `pct_in_combat` cover
the selected window. `ticks_outnumbered` and `seconds_outnumbered` count time
alive in combat with more living enemies than allies inside the 3D radius.
The player counts as an ally. Missing evidence leaves the affected total null.

**`lane_stats(end_seconds=600, by="player")`** uses the recorded assigned
`lane` and the last `snapshot_time_s` at or before the match-clock cutoff.
For example, a 10-minute cutoff can return a 9-minute sample. Boon keeps
`net_worth`, `kills`, `deaths`, `assists`, `creep_kills`, `denies`,
`player_damage`, and `player_healing`. With `by="lane"`, Boon sums each
counter by lane and team, with parallel lists of `hero_ids` and
`snapshot_times_s`. A missing sample or counter leaves that total null.
Unassigned players appear only in individual results.

**`pickup_stats(end_tick=None, data_version=None)`** reads the controller at
the selected tick, defaulting to game over. It returns `tick`, `stat_type`,
`amount`, and `count` for each identified permanent pickup stat. Health and
spirit power use points. Ammo, weapon damage, fire rate, cooldown reduction,
bullet resist, and spirit resist use percentage points. Move speed uses m/s.
Boon infers counts separately for each pickup tier. A missing unit value or
nonintegral ratio leaves the combined count null. Unknown and ambiguous
sources are omitted.

For combat and pickups, **pass the replay's matching `data_version`**.
State bit numbers and pickup values can change between builds. If omitted,
Boon warns and uses the newest installed catalog, or downloads the latest if
none is installed. Both results include the selected `data_version`.

(kill-participation)=
#### `kill_participation()`

```python
demo.kill_participation()                          # whole match
demo.kill_participation(start_tick=0, end_tick=18000)  # windowed
```

Each player's kill participation is `(kills + assists) / team_kills`.
A kill credits a player as either the killer or an assister, never the two.
The ratio is in `[0, 1]`, or null if the team has no kills.
This method calls [`boon.stats.kill_participation()`](#stats).

Optional `start_tick` / `end_tick` restrict the count to kills within that tick
window (the denominator is the team's kills in the same window).

**Returns:** `polars.DataFrame` — one row for each player, sorted by `team_num` then
`hero_id`:

| Column | Type | Description |
|--------|------|-------------|
| `hero_id` | `int` | The player's hero ID |
| `team_num` | `int` | The player's team number |
| `kills` | `int` | Kills credited to the player (in the window) |
| `assists` | `int` | Assists credited to the player (in the window) |
| `team_kills` | `int` | Total kills by the player's team (in the window) |
| `kill_participation` | `float` | `(kills + assists) / team_kills`, or null if the team had zero kills |

(win-probability)=
#### `win_probability()`

```python
import polars as pl

scores = demo.win_probability()                    # Every 64 ticks
selected = demo.win_probability(ticks=[1000, 60001])
complete = scores.filter(pl.col("players_complete"))
```

Estimate each team's chance of winning a standard 6v6 match. Boon bundles
[`model/glm-win-all/v0.1`](https://github.com/pnxenopoulos/deadlock-win-prob/releases/tag/model/glm-win-all/v0.1)
as `boon.win_prob.DEFAULT_MODEL`. It uses the newest verified local boon-data
catalog for modifiers, urn events and permanent stat gains. If no catalog is
installed, Boon downloads one on first use. Scoring works offline once the
catalog is installed. Numeric stat IDs can change across game versions. For
reproducible comparisons, use the same catalog and model release on each run.
Check the selected version with `boon.data.resolve_version()`. No training
libraries are required.

For the earlier, catalog-free model, pass `model="model/glm-win/1.0"` to
either the scorer or the plot. Street Brawl is unsupported.
See {ref}`win-probability-models` for release tags and local files.

Use a positive `every` stride or request exact `ticks`. The output has one
row per selected active tick in chronological order. Boon skips paused ticks,
ticks without world state, and ticks at or after the game-over event.

| Column | Description |
| --- | --- |
| `tick` | Recorded replay tick |
| `elapsed_seconds` | Active recording time used by the model, excluding pauses |
| `archmother_win_probability` | Probability that Archmother (team 3) wins, from 0 to 1 |
| `hidden_king_win_probability` | Probability that Hidden King (team 2) wins, equal to one minus Archmother's probability |
| `players_complete` | Both teams have six distinct observed heroes matching the draft |

The GLM uses the fixed draft, team differences in net worth, living heroes,
health and level, and the latest observed walker, barracks, shrine and patron
states. The default release also compares standing Guardians, zipline control
averaged across lanes, Mid Boss captures, heroes with Rejuvenators, active
bridge buffs, urn returns and permanent stat gains. A capture has zero direct
weight in this release. Rejuvenators contribute separately. The weights for
net worth and living heroes change between minutes
10 and 30 of active recording time. The score never uses the eventual winner.

When a hero is missing, the model drops the player comparisons for that tick.
The draft and observed objectives still contribute. A change in coverage can
therefore cause a jump even when no objective changed hands. An incomplete
draft contributes zero, and heroes unseen during training have zero draft weight.
See {doc}`plot` for the timeline.

(win-probability-models)=
#### Win probability models

Use `boon.models` to manage [deadlock-win-prob releases](https://github.com/pnxenopoulos/deadlock-win-prob/releases).
The scorer and plot accept a full tag, a short tag without `model/`, or
a local GLM JSON path. A release tag triggers a download only when needed.

```python
from boon import Demo, models

print(models.available())  # Published tags on GitHub
print(models.installed())  # Bundled and verified local models, offline

demo = Demo("match.dem", preload=False)
scores = demo.win_probability(model="glm-win-oracle/v1.0")
path = models.get("model/glm-win-oracle/v1.0")
same_scores = demo.win_probability(model=path)
```

- `models.get(tag)` returns the primary file as a `pathlib.Path`. Boon checks
  each download against its GitHub SHA-256 digest and the model manifest.
  Files live under `~/.boon/models/` using the path after `model/`. Setting
  `BOON_DATA_DIR` changes the base directory for models and game data.
- `models.get(tag, force=True)` refreshes a download or repairs a corrupt
  copy. A failed download leaves the previous installation in place.
- `models.remove(tag)` removes a downloaded release offline. Both bundled
  GLMs stay available. The default model needs no model download, though
  its gameplay features still use the game-data catalog.
- Invalid identifiers, unsupported GLMs and verification failures raise
  `models.ModelError`. A local JSON file uses the replay GLM coefficient
  format and is read directly without downloading a release.

Discovery lists every published tag starting with `model/`, including
`model/glm-win-oracle/v1.0` and `model/kumo-win/v1.2.0`. Tags such as
`model-40628470086-1` fall outside this prefix. Boon checks the file format
when you fetch a release. It scores replay GLMs and downloads Graph and Kumo
bundles for use with an external scorer.
Their primary files are `model.pt` and `context.parquet`, respectively.

(time-dead)=
#### `time_dead()`

```python
demo.time_dead()
```

Time each player spent dead during regulation. A player is dead when
`is_alive == False`. The function counts only unpaused ticks up to game over.
The totals use the same time limits as `regulation_ticks` and
`regulation_seconds`. This method calls [`boon.stats.time_dead()`](#stats).

**Returns:** `polars.DataFrame` — one row for each player, sorted by `team_num` then
`hero_id`:

| Column | Type | Description |
|--------|------|-------------|
| `hero_id` | `int` | The player's hero ID |
| `team_num` | `int` | The player's team number |
| `ticks_dead` | `int` | Non-paused regulation ticks spent dead |
| `seconds_dead` | `float` | `ticks_dead / tick_rate` |
| `pct_regulation_dead` | `float` | `ticks_dead / regulation_ticks` as a percentage in `[0, 100]` |

**Raises:** `ValueError` — If the demo has no game-over event (regulation time,
and thus this metric, is undefined).

(in-combat)=

#### `in_combat()`

```python
demo.in_combat()
```

Whether each player is in combat, for each tick. Each hit updates the pawn's combat
window to `last_damage_time + delay`. The observed delay is approximately
0.5 seconds for trooper or denizen damage and 3 seconds for hero damage.
The function compares game time with `player_ticks.in_combat_end_time`.
This method calls [`boon.stats.in_combat()`](#stats).

**Returns:** `polars.DataFrame` — one row for each `(tick, hero_id)`, so it joins
directly onto `player_ticks`, sorted by `tick` then `hero_id`:

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick |
| `hero_id` | `int` | The player's hero ID |
| `in_combat` | `bool` | Whether the player is in combat on that tick |

(teamfights)=
#### `teamfights()`

```python
fights = demo.teamfights(gap_seconds=5.0, radius=1500.0, min_players=3)
print(fights)
```

Group damage between opposing heroes by time and location. A fight does not
depend on a kill. Events join the nearest active fight within `radius`; a gap of
`gap_seconds` ends a fight. Discard groups with fewer than `min_players` heroes.
These are detected groups, not official game events. The grouping gap uses
tick distance; the returned times do not include paused time.

| Parameter | Default | Meaning |
| --- | --- | --- |
| `gap_seconds` | `5.0` | Maximum gap between nearby damage events, in seconds. |
| `radius` | `1500.0` | Maximum distance from the current fight center, in Source map units. |
| `min_players` | `3` | Minimum number of different heroes that deal or take damage. |

Returns one row for each fight, sorted by `start_tick`:

| Columns | Contents |
| --- | --- |
| `fight_id` | Sequential ID, starting at 1. |
| `start_tick`, `end_tick` | First and last damage ticks. |
| `start_seconds`, `end_seconds`, `duration_seconds` | Elapsed times and duration, without pauses. |
| `center_x`, `center_y` | Mean event position. |
| `participants`, `num_participants` | Sorted hero IDs and their count. These IDs are not Steam IDs. |
| `hero_damage` | Total damage between heroes. |
| `kills` | Kills attributed through each victim's most recent damage event. |

The method loads damage, kills, and world ticks, and samples event positions.
It raises `ValueError` when the tick rate is zero.

---

<a id="metadata-properties"></a>

### Boon Demo metadata properties

#### `path`

```python
demo.path  # pathlib.Path
```

The path to the demo file.

---

#### `total_ticks`

```python
demo.total_ticks  # int
```

The total number of ticks in the demo.

---

#### `total_seconds`

```python
demo.total_seconds  # float
```

The total duration of the demo in seconds, covering the **entire recording**
(including pre-game and post-match time). For the duration of actual gameplay,
see `regulation_seconds`.

---

#### `total_clock_time`

```python
demo.total_clock_time  # str
```

The total duration of the demo as a formatted string (for example, `"12:34"`), covering
the **entire recording**. For gameplay duration, see `regulation_clock_time`.

---

#### `build`

```python
demo.build  # int
```

The build number of the game that recorded the demo.

---

#### `map_name`

```python
demo.map_name  # str
```

The name of the map the demo was recorded on.

---

#### `match_id`

```python
demo.match_id  # int | None
```

The match ID for this demo, or `None` if the demo does not carry one (for example a
partial capture or sandbox / custom content).

---

#### `game_mode`

```python
demo.game_mode  # int
```

The game mode ID for this demo (use `game_mode_names()` to resolve).

---

#### `tick_rate`

```python
demo.tick_rate  # int
```

The tick rate of the demo (ticks for each second).

---

#### `winning_team_num`

```python
demo.winning_team_num  # int | None
```

The team number of the winning team, or `None` if no game-over event was found.
Uses the cached `k_EUserMsg_GameOver` event, or scans for it if necessary.

---

#### `game_over_tick`

```python
demo.game_over_tick  # int | None
```

The tick when the game ended, or `None` if no game-over event was found.
Uses the cached `k_EUserMsg_GameOver` event, or scans for it if necessary.

---

#### `game_start_tick`

```python
demo.game_start_tick  # int | None
```

The tick at which the on-screen match clock reaches `0:00`, when the barrier drops
and the game begins, ending the pre-game lobby. The counterpart to `game_over_tick`.
`None` if `pregame_seconds` is unavailable.

---

#### `pregame_seconds`

```python
demo.pregame_seconds  # float | None
```

The pregame duration in seconds, usually about 30 seconds.
Boon reads the replicated match clock at game over to calculate the duration.
It does not assume a fixed duration.

`match clock = tick_to_seconds - pregame_seconds`.
The result is `None` if the game-over event or match clock is missing.
It is also `None` if recording starts after pregame.
See `tick_to_match_seconds` and `tick_to_match_clock`.

---

#### `regulation_ticks`

```python
demo.regulation_ticks  # int | None
```

The number of match-clock ticks at the game-over event. Boon uses the
replicated HUD match clock, so this value does not include pregame, pauses, and
post-game time. When the recorded clock is missing or zero, Boon uses active demo
ticks as a fallback. The fallback does not include pauses and post-game time, but it can
include pregame recording time. Therefore, it might not match the HUD clock
exactly. `None` if no game-over event was found.

---

#### `regulation_seconds`

```python
demo.regulation_seconds  # float | None
```

The replicated HUD match-clock value at the game-over event, in seconds.
`regulation_ticks` is this value converted to ticks. `None` if no game-over
event was found.

---

#### `regulation_clock_time`

```python
demo.regulation_clock_time  # str | None
```

The match-clock value at game over as a formatted string (for example,
`"32:45"`). The format drops fractional seconds. `None` if no game-over event
was found.

<a id="dataframe-properties"></a>

### Boon Demo Polars properties

#### `players`

```python
demo.players  # polars.DataFrame
```

Player information. Computed from a snapshot at game over (or the final tick
when no game-over event is available).

| Column | Type | Description |
|--------|------|-------------|
| `player_name` | `str` | The player's display name |
| `steam_id` | `int` | The player's Steam ID |
| `hero_id` | `int` | The player's hero ID (use `hero_names()` to resolve) |
| `team_num` | `int` | Raw team number (use `team_names()` to resolve) |
| `start_lane` | `int` | Original lane color (1=yellow, 3=green, 4=blue, 6=purple, 0=none; from the `CMsgLaneColor` proto enum) |
| `rank` | `int` | Packed competitive display rank; `0` means unranked, calibrating, or unavailable |

---

#### `banned_heroes`

```python
demo.banned_heroes  # polars.DataFrame
```

Heroes that the `BannedHeroes` user message identifies. The server can send
this message once before the match starts. GOTV recordings do not always
contain the message.

| Column | Type | Description |
|--------|------|-------------|
| `hero_id` | `int` | The banned hero's ID (joins to `players.hero_id`) |
| `hero_name` | `str` | Resolved hero name, or `"HERO_NOT_FOUND"` for an ID missing from the selected boon-data catalog |

The message contains only hero IDs. It does not contain the team, banning
player, or draft order. Boon can list unavailable heroes, but it cannot build
the draft order.

An empty DataFrame means that the demo contains no ban data. It does not prove
that the match had no bans. The demo gives no reason for missing ban data.

```python
demo.banned_heroes
# shape: (2, 2)
# ┌─────────┬─────────────┐
# │ hero_id ┆ hero_name   │
# │ ---     ┆ ---         │
# │ i64     ┆ str         │
# ╞═════════╪═════════════╡
# │ 69      ┆ The Doorman │
# │ 63      ┆ Mina        │
# └─────────┴─────────────┘
```

---

(player-ticks)=
#### `player_ticks`

```python
demo.player_ticks  # polars.DataFrame
```

Recorded state for each player. Returns one row for each player at each tick.
Boon uses `m_hHeroPawn` to keep dead heroes in the dataset while their players
spectate. If that handle cannot resolve a player pawn with a nonzero hero ID,
Boon tries `m_hPawn`. If neither handle resolves a hero, Boon skips the row.
Boon loads this dataset on first access.

Barrier values come from recorded packet changes. The first player snapshot
query reads changes through the last requested tick. Later queries reuse the
history for earlier ticks and resume from the saved replay position for later
ticks. Loading all player ticks completes the history and releases the saved
position. Barrier snapshots use no boon-data catalog.

**Player fields** (from the player pawn and controller):

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick |
| `steam_id` | `UInt64`, nullable | Steam account ID |
| `hero_id` | `int` | Hero ID |
| `ammo_fraction` | `Float32`, nullable | Recorded primary-gun ammo fraction |
| `x` | `float` | Player X position in world (Hammer) units |
| `y` | `float` | Player Y position in world (Hammer) units |
| `z` | `float` | Player Z position in world (Hammer) units |
| `pitch` | `float` | Camera pitch angle |
| `yaw` | `float` | Camera yaw angle |
| `roll` | `float` | Camera roll angle |
| `in_regen_zone` | `bool` | In a regeneration zone |
| `in_item_shop` | `bool` | In an item shop zone |
| `death_time` | `float` | Time of death |
| `last_spawn_time` | `float` | Time of last spawn |
| `respawn_time` | `float` | Recorded respawn time |
| `health` | `int` | Current health |
| `max_health` | `int` | Maximum health |
| `barrier` | `float` | Current barrier remaining; `0.0` when no tracker is present |
| `lifestate` | `int` | Life state value (use `lifestate_names()` to resolve) |
| `souls` | `int` | Current souls (currency) |
| `spent_souls` | `int` | Total spent souls |
| `in_combat_end_time` | `float` | In-combat timer end |
| `in_combat_last_damage_time` | `float` | In-combat last damage time |
| `in_combat_start_time` | `float` | In-combat timer start |
| `player_damage_dealt_end_time` | `float` | Damage dealt timer end |
| `player_damage_dealt_last_damage_time` | `float` | Damage dealt last damage time |
| `player_damage_dealt_start_time` | `float` | Damage dealt timer start |
| `player_damage_taken_end_time` | `float` | Damage taken timer end |
| `player_damage_taken_last_damage_time` | `float` | Damage taken last damage time |
| `player_damage_taken_start_time` | `float` | Damage taken timer start |
| `time_revealed_by_npc` | `float` | Time revealed on minimap by NPC |
| `build_id` | `int` | Hero build ID |

**Controller fields** (from `CCitadelPlayerController`):

| Column | Type | Description |
|--------|------|-------------|
| `is_alive` | `bool` | Whether the player is alive |
| `has_rebirth` | `bool` | Has rebirth |
| `has_rejuvenator` | `bool` | Has rejuvenator |
| `has_ultimate_trained` | `bool` | Ultimate is trained |
| `health_regen` | `float` | Health regeneration rate |
| `ultimate_cooldown_start` | `float` | Ultimate cooldown start time |
| `ultimate_cooldown_end` | `float` | Ultimate cooldown end time |
| `ap_net_worth` | `int` | Ability power net worth |
| `gold_net_worth` | `int` | Gold net worth |
| `denies` | `int` | Total denies |
| `hero_damage` | `int` | Total hero damage dealt |
| `hero_healing` | `int` | Total hero healing |
| `objective_damage` | `int` | Total objective damage |
| `self_healing` | `int` | Total self healing |
| `kill_streak` | `int` | Current kill streak |
| `last_hits` | `int` | Total last hits |
| `level` | `int` | Player level |
| `kills` | `int` | Total kills |
| `deaths` | `int` | Total deaths |
| `assists` | `int` | Total assists |
| `upgrade_ids` | `List(UInt32)`, nullable | Current recorded upgrade tokens |
| `boon_count` | `Int64`, nullable | Directly recorded boon count, if available |

`upgrade_ids` reads the controller's `m_PlayerDataGlobal.m_vecUpgrades` vector
at that tick. It can include hero abilities. Use the matching boon-data catalog
to identify items. `[]` means a recorded empty vector; null means the vector or
an entry is missing or invalid. This column also appears in player snapshots.

`boon_count` reads a direct `m_iBoonCount` or `m_nBoonCount` field, at controller
level or under `m_PlayerDataGlobal`. It is null if the field is absent or invalid.
Boon does not calculate this value from the player's level.

---

#### `world_ticks`

```python
demo.world_ticks  # polars.DataFrame
```

World state at every tick. Returns one row for each tick.
Boon loads this dataset on first access.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick |
| `is_paused` | `bool` | Whether the game is paused |
| `next_midboss` | `float` | Time until next midboss spawn |

---

#### `kills`

```python
demo.kills  # polars.DataFrame
```

Hero kill events. Preloaded during construction unless `preload=False`.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick when the kill occurred |
| `victim_hero_id` | `int` | The hero ID of the killed player |
| `attacker_hero_id` | `int` | The hero ID of the attacker |
| `assister_hero_ids` | `list[int]` | List of hero IDs of players who assisted |

---

#### `damage`

```python
demo.damage  # polars.DataFrame
```

Damage events. Preloaded during construction unless `preload=False`.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The enclosing demo command tick |
| `damage` | `int` | The damage dealt |
| `pre_damage` | `float` | The damage before mitigation |
| `damage_absorbed` | `float` or null | Recorded absorption; null when missing |
| `victim_shield_new` | `int` or null | Remaining shield after the hit |
| `victim_shield_max` | `int` or null | Shield capacity |
| `server_tick` | `int` or null | Server tick recorded in the damage message |
| `victim_hero_id` | `int` | The hero ID of the victim (0 if not a hero) |
| `attacker_hero_id` | `int` | The hero ID of the attacker (0 if not a hero) |
| `victim_health_new` | `int` | The victim's health after damage |
| `hitgroup_id` | `int` | The hitgroup that was hit (use `hitgroup_names()` to resolve) |
| `crit_damage` | `float` | Critical damage amount |
| `attacker_class` | `int` | The attacker's entity class ID |
| `victim_class` | `int` | The victim's entity class ID |
| `victim_entity_id` | `int` | Victim entity index; `-1` when absent |
| `ability_id` | `int` | Raw ability/weapon ID, or `0` when missing; resolve with `ability_names()` |
| `damage_type` | `int` | Raw Source `type` damage bitfield |
| `citadel_type` | `int` | Deadlock damage category; `3` is melee-typed damage |
| `damage_flags` | `int` | Raw Valve damage flags used for detailed classification |
| `is_melee` | `bool` | Whether this is melee-typed damage (`citadel_type == 3`) |
| `melee_type` | `str` or null | `"light"`, `"heavy"`, or `"other"` for melee-typed damage; null otherwise |

`tick` comes from the demo command that contains the damage message. Use this
value with other Boon datasets and the tick-to-clock methods. `server_tick`
comes from the damage message itself. These counters can differ.
Do not assume a fixed offset between them. A null `server_tick`
means the message does not contain this field.

The shield fields are copied from the damage message. Observed hit sequences
suggest that `victim_shield_new` is the shield remaining after the hit and
`victim_shield_max` is the capacity of that shield pool. The shield fields are integers; `damage_absorbed` can have
a fractional value. These fields do not give a complete history of shield
gains and expiry. They can be missing even when absorption is positive. Null
means missing, not zero.

`is_melee` contains Valve's melee damage category. The `DFLAG_LIGHT_MELEE`
and `DFLAG_HEAVY_MELEE` bits identify light and heavy hits.
These flags can also apply to ability damage. `melee_type="other"` means that
no flag or the two flags are set on melee-typed damage. Boon does not use
the ability name or damage value to classify melee damage.

---

#### `flex_slots`

```python
demo.flex_slots  # polars.DataFrame
```

Flex slot unlock events. Boon loads this dataset on first access.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick when the flex slot was unlocked |
| `team_num` | `int` | The team number that unlocked the flex slot |

---

#### `abilities`

```python
demo.abilities  # polars.DataFrame
```

Important ability usage events. Preloaded during construction unless `preload=False`.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick when the ability was used |
| `hero_id` | `int` | The hero ID of the player |
| `ability` | `str` | The ability name |

---

#### `ability_upgrades`

```python
demo.ability_upgrades  # polars.DataFrame
```

Hero ability point spending events (skill tier upgrades). Emits a row each time a
player upgrades one of their abilities. Boon loads this dataset on first access.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick when the upgrade occurred |
| `hero_id` | `int` | The hero ID of the player |
| `ability_id` | `int` | The raw MurmurHash2 ability ID (use `ability_names()` to resolve) |
| `tier` | `int` | Upgrade tier (1, 2, or 3) |

---

(item-purchases)=
#### `item_purchases`

```python
demo.item_purchases  # polars.DataFrame
# Select the catalog version for this demo.
demo.get_item_purchases(data_version="6712")
```

Item and ability changes. Boon loads this dataset on first access.
The property uses the newest installed boon-data version. If none is installed,
Boon downloads the latest version. A missing selected version is also downloaded.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The tick of the transaction |
| `steam_id` | `UInt64` or null | The player's Steam ID, if recorded |
| `hero_id` | `int` | The hero ID of the player |
| `ability_id` | `int` | The raw MurmurHash2 item/ability ID (use `ability_names(version="6712")` to resolve) |
| `change` | `str` | Recorded change: `"purchased"`, `"upgraded"`, `"sold"`, `"swapped"`, `"leveled_up"`, `"failure"`, `"unknown"` |
| `upgraded_from_ability_ids` | `List[UInt32]` | IDs of matched component items |

Boon reads component links from `abilities.json`. It matches each purchase to
component sales by the same Steam ID at the same tick. No unique match gives an
empty list. Event order does not affect the match. These links are inferred;
`change` retains the recorded value. An item-path upgrade can have a `purchased`
row with component IDs and another row with `change="sold"`.

Boon reads the client version from the header's game directory to identify change value 4.
Client 6711 or later means `"leveled_up"`; earlier versions mean `"failure"`.
A missing version means `"unknown"`.

---

#### `chat`

```python
demo.chat  # polars.DataFrame
```

In-game chat messages. Boon loads this dataset on first access.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick when the message was sent |
| `hero_id` | `int` | The hero ID of the sender |
| `text` | `str` | The message text |
| `chat_type` | `str` | `"all"` or `"team"` |

---

#### `objectives`

```python
demo.objectives  # polars.DataFrame
```

Objective health state changes for walkers, barracks, shrines, patrons, and mid boss.
Records objectives with nonzero `max_health`. Emits their first observed state
and each change in `health`, `max_health`, or patron `phase`.
Boon loads this dataset on first access.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick |
| `objective_type` | `str` | `"walker"`, `"barracks"`, `"shrine"`, `"patron"`, or `"mid_boss"` |
| `team_num` | `int` | The team that owns the objective |
| `lane` | `int` | Lane color (1=yellow, 3=green, 4=blue, 6=purple; 0 for patron/shrine/mid_boss) |
| `health` | `int` | Current health |
| `max_health` | `int` | Maximum health |
| `phase` | `int` | Patron phase — resolve with `patron_phase_names()` (0=normal, 1=final, 2=transforming; 0 for non-patron) |
| `x` | `float` | X position in world (Hammer) units |
| `y` | `float` | Y position in world (Hammer) units |
| `z` | `float` | Z position in world (Hammer) units |
| `entity_id` | `int` | Entity index; another entity can later use the same index |
| `entity_serial` | `UInt32` | Serial that distinguishes reuse of the index |

Use `(entity_id, entity_serial)` to identify one objective lifetime.
Filter `objective_type == "mid_boss"` to read boss health, including an observed
50% crossing. Use `demo.mid_boss` for lifecycle events.

---

#### `mid_boss`

```python
demo.mid_boss  # polars.DataFrame
```

Mid boss lifecycle events including spawn, kill, and rejuvenator buff tracking.
Boon loads this dataset on first access.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick |
| `team_num` | `int` | The team involved |
| `event` | `str` | `"spawned"`, `"killed"`, `"picked_up"`, `"used"`, `"expired"` |

---

#### `rift`

```python
demo.rift  # polars.DataFrame
```

Rift lifecycle — one row for each Rift. Boon loads this dataset on first access.

The Rift is a periodic king-of-the-hill objective (`Koth` in the game files).
After the announcement, teams can capture it until it expires.
A successful capture grants enhanced troopers to the winning team in the
Rift's lane.

Exactly one of `capture_tick` / `expire_tick` is set for each row. Only completed
Rifts appear. A Rift still active at the end of the demo is not included.

| Column | Type | Description |
|--------|------|-------------|
| `rift_num` | `int` | 1-based Rift index in the match. Entity indices are recycled between Rifts, so this is the stable identifier |
| `announce_tick` | `int \| None` | Tick the spawner appeared, ahead of the Rift becoming contestable; `None` if not observed |
| `active_tick` | `int` | Tick the Rift became contestable |
| `capture_tick` | `int \| None` | Tick a team captured it, or `None` if it expired |
| `expire_tick` | `int \| None` | Tick it expired uncaptured, or `None` if it was captured |
| `winning_team` | `int \| None` | Team that captured it; `None` if it expired |
| `lane` | `int` | Lane the Rift spawned in (`1`/`6` observed), or `0` when the location is not a known Rift site |
| `x` | `float` | X position of the cash-in in world (Hammer) units |
| `y` | `float` | Y position of the cash-in in world (Hammer) units |
| `z` | `float` | Z position of the cash-in in world (Hammer) units |

Boon reads the winner from the game rules' scoring team.
The Rift entity's `m_iTeamNum` records the last team to make capture progress.
That team can differ from the winner.

```python
demo.rift.select(["rift_num", "capture_tick", "winning_team", "lane"])
# ┌──────────┬──────────────┬──────────────┬──────┐
# │ rift_num ┆ capture_tick ┆ winning_team ┆ lane │
# ╞══════════╪══════════════╪══════════════╪══════╡
# │ 1        ┆ 48871        ┆ 3            ┆ 1    │
# │ 2        ┆ 79884        ┆ 3            ┆ 6    │
# └──────────┴──────────────┴──────────────┴──────┘
```

---

#### Zipline tables

```python
nodes = demo.zipline_nodes
changes = demo.zipline_changes
state = demo.snapshots("ziplines", ticks=10000)
```

Read recorded geometry and ownership without a game-data catalog.
See {doc}`ziplines` for columns, change strings, and snapshot limits.

---

#### `troopers`

```python
demo.troopers  # polars.DataFrame
```

Alive lane trooper state for each tick. Tracks `CNPC_Trooper` and `CNPC_TrooperBoss` entities.
Emits a row for every alive trooper at every tick.

**Warning:** This is a large dataset (~5M+ rows). Not loaded by default.
Access this property or call `load("troopers")` explicitly.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick |
| `trooper_type` | `str` | `"trooper"` or `"trooper_boss"` |
| `team_num` | `int` | The trooper's team |
| `lane` | `int` | Lane assignment (1, 4, or 6) |
| `health` | `int` | Current health |
| `max_health` | `int` | Maximum health |
| `x` | `float` | X position in world (Hammer) units |
| `y` | `float` | Y position in world (Hammer) units |
| `z` | `float` | Z position in world (Hammer) units |
| `entity_id` | `int` | Entity index (stable for each trooper across ticks) |

---

#### `neutrals`

```python
demo.neutrals  # polars.DataFrame
```

Neutral creep state changes. Tracks `CNPC_TrooperNeutral` and `CNPC_TrooperNeutralNodeMover`.
Only emits a row when an alive neutral's state changes (health, position), significantly
reducing data volume compared to tracking at each tick.

Not loaded by default. Access this property or call `load("neutrals")` explicitly.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick when the state changed |
| `team_num` | `int` | The neutral's team |
| `health` | `int` | Current health |
| `max_health` | `int` | Maximum health |
| `x` | `float` | X position in world (Hammer) units |
| `y` | `float` | Y position in world (Hammer) units |
| `z` | `float` | Z position in world (Hammer) units |
| `entity_id` | `int` | Entity index (stable for each neutral across ticks) |

---

#### `breakables`

```python
demo.breakables  # polars.DataFrame
```

Breakable map-prop destruction events. Boon tracks
`CCitadel_BreakableProp` entities. A broken prop leaves the PVS without a
health-zero update or a permanent delete. Boon keeps the leave as a candidate
until parsing is complete. It emits the event only when the same
`(entity_id, entity_serial)` identity does not become active again. Boon
ignores full-packet delete and create replacements.

The server does not report health zero or a dead lifestate before the leave.
Therefore, the dataset does not contain these columns. Position and team use
the last values before the final leave.

Boon does not load this dataset by default. Access the property or call `load("breakables")`.
Subclass names come from the newest verified local boon-data `misc.json`,
with a download of latest if no installation exists. The recorded
`subclass_id` is kept even when no catalog entry matches it. To resolve
those IDs against a different version, use `breakable_names(version="6698")`.
Catalog acquisition failures raise `boon.data.DataError` before parsing begins.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | Tick when the prop was broken |
| `event` | `str` | Always `"broken"` |
| `entity_id` | `int` | Entity slot index |
| `entity_serial` | `int` | Serial distinguishing reuse of the slot |
| `subclass_id` | `int` | Raw unsigned `m_nSubclassID` hash |
| `subclass_name` | `str` | Resolved internal subclass name, or `"BREAKABLE_NOT_FOUND"` |
| `team_num` | `int` | Last-known team |
| `x` | `float` | Last-known X position in world (Hammer) units |
| `y` | `float` | Last-known Y position in world (Hammer) units |
| `z` | `float` | Last-known Z position in world (Hammer) units |

---

#### `sinners_sacrifice`

```python
demo.sinners_sacrifice  # polars.DataFrame
```

Sinner's Sacrifice machine lifecycle and hit events. Boon tracks
`CNPC_Neutral_SinnersSacrifice` and
`CNPC_Neutral_SinnersSacrifice_Hideout`. Entity state supplies the identity,
health, and position. Each Damage message supplies the victim, incoming damage,
and attacker hero. Boon keeps a health decrease that has no matching message.
For this event, `attacker_hero_id` is `0`.

`health` is the machine state at the end of the tick. Multiple hits in one
tick can have the same health value. A completed machine stays alive at one
health. An inactive machine can have no health fields. Therefore, the dataset does
not add a false death or lifestate event.

Boon does not load this dataset by default. Access the property or call
`load("sinners_sacrifice")`.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | Tick when the event occurred |
| `event` | `str` | `"spawned"`, `"hit"`, or `"reset"` |
| `entity_id` | `int` | Entity slot index |
| `entity_serial` | `int` | Serial distinguishing reuse of the slot |
| `attacker_hero_id` | `int` | Attacker hero ID, or `0` when unresolved/not applicable |
| `damage` | `int` | Incoming damage, or `0` for spawned/reset events |
| `health` | `int` | Machine health at the end of this tick |
| `max_health` | `int` | Maximum machine health |
| `team_num` | `int` | Machine team |
| `x` | `float` | X position in world (Hammer) units |
| `y` | `float` | Y position in world (Hammer) units |
| `z` | `float` | Z position in world (Hammer) units |

---

#### `stat_modifier_events`

```python
demo.stat_modifier_events  # polars.DataFrame
```

Permanent stat bonus changes from urn and breakable pickups. Boon emits a row when a stat total changes.

Types come from the newest installed boon-data catalog. If no catalog is
installed, Boon downloads the latest version. Use a catalog for the replay's
client version. Numeric enum IDs can change between versions.

Not loaded by default. Access this property or call `load("stat_modifier_events")` explicitly.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick when the stat changed |
| `hero_id` | `int` | The player's hero ID |
| `stat_type` | `str` | `"health"`, `"spirit_power"`, `"fire_rate"`, `"weapon_damage"`, `"cooldown_reduction"`, `"ammo"`, `"bullet_resist"`, or `"spirit_resist"` |
| `amount` | `float` | The signed change from this event |

---

#### `active_modifiers`

```python
demo.active_modifiers  # polars.DataFrame
```

Effective buff and debuff modifiers on players. Boon tracks `applied`,
`changed`, and `removed` events for each Source 2 modifier serial. A
`changed` event records a change to stacks, duration, or application time.
Finite durations do not include paused time. Boon ends these effects when their timers
end, even if the replay retains their rows in the modifier table.

One ability can create multiple modifier instances. The number of rows is not
the stack count. Use `stacks`. A `serial` identifies an active entry. The
game can reuse the serial after removal. Use the apply, change, and remove
events to identify each cycle. Do not use the serial as a globally unique
lifecycle ID.

Not loaded by default. Access this property or call `load("active_modifiers")` explicitly.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick when the modifier event occurred |
| `hero_id` | `int` | The affected player's hero ID |
| `event` | `str` | `"applied"`, `"changed"` (live state changed), or `"removed"` |
| `serial` | `int` | Source 2 runtime identifier; unique while live, reusable after removal |
| `modifier_id` | `int` | Raw modifier subclass hash ID (use `modifier_names()` to resolve) |
| `ability_id` | `int` | Raw ability subclass hash ID (use `ability_names()` to resolve) |
| `duration` | `float` | Current duration in seconds; `-1` when absent or indefinite |
| `caster_hero_id` | `int` | Hero ID of the caster |
| `stacks` | `int` | Number of stacks |

---

#### `ability_ticks`

```python
demo.ability_ticks  # polars.DataFrame
```

Ability cooldown and charge state over time. The dataset is **change-only**.
Boon emits a row only when the cooldown or charge state changes. One entity
exists for each ability that a player owns. These entities include movement
abilities such as jump, dash, and slide. Use `slot` to remove these abilities
from the result.

For the tick and type of a melee swing, use `melee_attacks`.

Not loaded by default. Access this property or call `load("ability_ticks")` explicitly.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick of the state change |
| `hero_id` | `int` | The owning player's hero ID |
| `ability_id` | `int` | Ability subclass hash (use `ability_names()` to resolve) |
| `slot` | `int` | Ability slot (`EAbilitySlots_t`); signature abilities use small values |
| `cooldown_start` | `float` | Game time the cooldown started |
| `cooldown_end` | `float` | Game time the ability is available again |
| `remaining_charges` | `int` | Charges  available |
| `charge_recharge_start` | `float` | Game time the regenerating charge started |
| `charge_recharge_end` | `float` | Game time the regenerating charge completes |

---

#### `melee_attacks`

Boon emits one row when a player-owned `CCitadel_Ability_HoldMelee` records a
new attack trigger. Swings include hits, misses, and parries. Load this frame
on first access with `demo.melee_attacks` or call `demo.load("melee_attacks")`.

| Column | Type | Description |
| --- | --- | --- |
| `tick` | `int` | Demo tick when the swing triggered |
| `hero_id` | `int` | Attacker's hero ID |
| `ability_id` | `int` | Melee ability subclass hash |
| `melee_type` | `str` or null | `light`, `heavy`, `heavy_air`, or `slide`. Null for a missing or unrecognized attack type. |

For the defender and the parry tick, see [Match parries to melee swings](examples.md#match-parries-to-melee-swings).

---

#### `parries`

One row per attacker whose triggered melee swing the defender parried. The
ordinary parry ability must apply the `Parried` modifier to the attacker on
the swing tick or while the swing is still attacking. A single defender can
parry several attackers. Unresolved or ambiguous swings are omitted.

| Column | Type | Description |
| --- | --- | --- |
| `tick` | `int` | Tick the parry took effect |
| `defender_hero_id` | `int` | Hero who parried |
| `attacker_hero_id` | `int` | Hero whose melee was parried |
| `attacker_ability_id` | `int` | Attacker's melee ability subclass hash, shared by their light and heavy swings |
| `defender_ability_id` | `int` | Ability subclass hash that applied the parry |

#### `ability_usages`

One row per observed non-melee cast completion or successful Counterspell
activation. A cast requires a new completion timestamp on a player-owned
ability or item. Coverage depends on which casts the replay records in that
field. Counterspell requires its cooldown to start and a timed effect from
the item to be applied to its owner on the same tick.

If Dynamo uses Quantum Entanglement to escape Lash's Death Slam, the two
recorded casts can appear here. Identifying the evade requires additional
evidence about the target and the outcome.

| Column | Type | Description |
| --- | --- | --- |
| `usage_id` | `int` | Zero-based row ID within this replay |
| `tick` | `int` | Tick of the observed completion or proc |
| `hero_id` | `int` | Hero who used the ability or item |
| `ability_id` | `int` | Ability or item subclass hash |
| `usage_kind` | `str` | `cast` or `proc` |

---

#### `urn`

```python
demo.urn  # polars.DataFrame
```

Urn lifecycle events use the shared effective modifier tracker and boon-data IDs.
The carrier modifier gives pickup and drop events. A return requires carrier loss,
a completed channel, and delivery-point closure on the same tick.
Entry into the delivery area does not give a return event.
Boon reads delivery-point changes from `CCitadelIdolReturnTrigger` entities.
Missing return evidence gives a drop event. See [Urn limits](known-issues.md#urn-returns).

Not loaded by default. Access this property or call `load("urn")` explicitly.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick when the event occurred |
| `event` | `str` | `"picked_up"`, `"dropped"`, `"returned"`, `"delivery_active"`, or `"delivery_inactive"` |
| `hero_id` | `int` | The hero involved (0 for delivery events) |
| `team_num` | `int` | Team of the delivery point (0 for modifier events) |
| `x` | `float` | Delivery point or pawn X position in world (Hammer) units |
| `y` | `float` | Delivery point or pawn Y position in world (Hammer) units |
| `z` | `float` | Delivery point or pawn Z position in world (Hammer) units |

---

#### `street_brawl_ticks`

```python
demo.street_brawl_ticks  # polars.DataFrame
```

Street Brawl state for each tick. Only available for street brawl demos (game_mode=4).
Boon loads this dataset on first access.

**Raises:** `NotStreetBrawlError` if the demo is not a street brawl game.

| Column | Type | Description |
|--------|------|-------------|
| `tick` | `int` | The game tick |
| `round` | `int` | Current round number |
| `state` | `int` | Street brawl state enum value |
| `amber_score` | `int` | The Hidden King (old name: Amber Hand) score |
| `sapphire_score` | `int` | The Archmother (old name: Sapphire Flame) score |
| `buy_countdown` | `int` | Last buy phase countdown value |
| `next_state_time` | `float` | Time of next state transition |
| `state_start_time` | `float` | Time the current state started |
| `non_combat_time` | `float` | Total non-combat time elapsed |

---

#### `street_brawl_rounds`

```python
demo.street_brawl_rounds  # polars.DataFrame
```

Street brawl round scoring events. Only available for street brawl demos (game_mode=4).
Boon loads this dataset on first access.

**Raises:** `NotStreetBrawlError` if the demo is not a street brawl game.

| Column | Type | Description |
|--------|------|-------------|
| `round` | `int` | Sequential round number (1-indexed) |
| `tick` | `int` | The game tick when the round ended |
| `scoring_team` | `int` | The team that scored |
| `amber_score` | `int` | The Hidden King (old name: Amber Hand) cumulative score |
| `sapphire_score` | `int` | The Archmother (old name: Sapphire Flame) cumulative score |

## Name Lookup Functions

Module-level functions resolve IDs to names without parsing a demo.
`hero_names`, `ability_names`, `ability_display_names`, `modifier_names`, and `breakable_names`
read boon-data catalogs. Each accepts an optional `version` client-version string.
Without it, Boon selects the newest verified local installation. If none exists,
it downloads the latest release. Explicit missing versions are
also downloaded. Importing Boon and parsing raw IDs do not download data.

Installed data works offline. Failed acquisition or invalid catalog contents
raise `boon.data.DataError`. Use `boon versions` and `boon get VERSION` to manage
installations; use `boon get VERSION --force` to repair corrupt files.
See {doc}`data` for cache configuration and verification.

```python
from boon import ability_names, hero_names

hero_names(version="6698")
ability_names(version="6698")
```

### `hero_names()`

```python
from boon import hero_names

hero_names()  # -> dict[int, str]
```

Return hero IDs mapped to localized names. Unlocalized heroes use their internal names.

**Returns:** `dict[int, str]` -- Hero ID to hero name mapping (for example, `{1: "Infernus", 2: "Seven", ...}`).

---

### `team_names()`

```python
from boon import team_names

team_names()  # -> dict[int, str]
```

Return a mapping of team number to team name.

**Returns:** `dict[int, str]` -- `{1: "Spectator", 2: "Hidden King", 3: "Archmother"}`.

---

### `ability_names()`

```python
from boon import ability_names

ability_names()  # -> dict[int, str]
```

Return a mapping of MurmurHash2 ability ID to ability name.

The returned values are stable internal VData names such as
`upgrade_quick_silver`, not localized in-game labels.

**Returns:** `dict[int, str]` -- Ability hash to internal-name mapping.

---

### `ability_display_names()`

```python
from boon import ability_display_names

ability_display_names()  # -> dict[str, str]
```

Return exact current internal ability/item names mapped to their English
in-game display names. This includes `ability_*`, `upgrade_*`, and
`citadel_ability_*` naming schemes. For example,
`upgrade_quick_silver` maps to `"Quicksilver Reload"`, while
`ability_unicorn_luminousstrike` maps to `"Radiant Daggers"`.
`citadel_ability_hook` maps to `"Grapple Arm"`.

Hidden, test, retired, and other unlocalized internal entries are not included;
Boon never invents a display name by stripping prefixes or title-casing.

**Returns:** `dict[str, str]` -- Internal ability/item name to English display
name mapping.

---

### `breakable_names()`

```python
from boon import breakable_names

breakable_names().get(3986897915)  # -> "citadel_breakable_prop_wooden_crate"
breakable_names(version="6698")  # explicitly select a client version
```

Returns `{subclass_id: internal_name}` from `misc.json`, restricted to records
whose `definition._class` is `citadel_breakable_prop`. Other misc definitions
such as pickups are not included. IDs missing from the catalog are not in the map;
`demo.breakables.subclass_name` uses `"BREAKABLE_NOT_FOUND"` for them.

### `game_mode_names()`

```python
from boon import game_mode_names

game_mode_names()  # -> dict[int, str]
```

Return a mapping of game mode ID to game mode name.

**Returns:** `dict[int, str]` -- Game mode ID to name mapping (for example, `{1: "6v6", 4: "street_brawl"}`).

---

### `modifier_names()`

```python
from boon import modifier_names

modifier_names()  # -> dict[int, str]
```

Return unqualified and owner-qualified modifier IDs mapped to their corresponding
names. For example, an owner-qualified token resolves to
`ability_afterburn/modifier_afterburn_dot`. Repeated records with the same ID and
name share one entry. Conflicting names raise `DataError`; use the raw boon-data
record indexes to get all candidate definitions and their effects.

**Returns:** `dict[int, str]` -- Modifier hash to name mapping.

---

### `patron_phase_names()`

```python
from boon import patron_phase_names

patron_phase_names()  # -> dict[int, str]
```

Return a mapping of patron phase ID to phase name. Phases are the values of
`CNPC_Boss_Tier3.m_ePhase`: `0=normal` (shielded), `1=final` (killable),
`2=transforming` (vulnerable). Non-patron objectives report `0` by default.

**Returns:** `dict[int, str]` -- Patron phase ID to name mapping (for example, `{0: "normal", 1: "final", 2: "transforming"}`).

---

### `hitgroup_names()`

```python
from boon import hitgroup_names

hitgroup_names()  # -> dict[int, str]
```

Return a mapping of hit group ID to hit group name, for resolving the
`hitgroup_id` column on the `damage` frame. Values come from Source 2's `HitGroup_t` enum.
The map includes `0=generic`, `1=head`, `2=chest`, and `3=stomach`.
Limb values are `4=left_arm`, `5=right_arm`, `6=left_leg`, and `7=right_leg`.
Other values include `8=neck`, `10=gear`, `11=special`, `19=head_no_resist`,
and `-1=invalid`. Values `12`–`18` identify tier-2 and drone boss weakpoints. The `HITGROUP_COUNT` sentinel is not included.

**Returns:** `dict[int, str]` -- Hit group ID to name mapping.

---

### `lifestate_names()`

```python
from boon import lifestate_names

lifestate_names()  # -> dict[int, str]
```

Return a mapping of life state ID to life state name, for resolving the
`lifestate` column on `player_ticks`. Values are Source 2's `LifeState_t` enum.

**Returns:** `dict[int, str]` -- Life state ID to name mapping (`{0: "alive", 1: "dying", 2: "dead", 3: "respawnable", 4: "respawning"}`).

---

(stats)=
## Stats (`boon.stats`)

These functions take a `Demo` and return a Polars DataFrame.
Each function also has a `Demo` method with the same parameters and result columns.

| Function | Demo method |
| --- | --- |
| `stats.economy_stats()` | {ref}`demo.economy_stats() <player-metrics>` |
| `stats.positioning_stats()` | {ref}`demo.positioning_stats() <player-metrics>` |
| `stats.combat_stats()` | {ref}`demo.combat_stats() <player-metrics>` |
| `stats.lane_stats()` | {ref}`demo.lane_stats() <player-metrics>` |
| `stats.pickup_stats()` | {ref}`demo.pickup_stats() <player-metrics>` |
| `stats.kill_participation()` | {ref}`demo.kill_participation() <kill-participation>` |
| `stats.time_dead()` | {ref}`demo.time_dead() <time-dead>` |
| `stats.in_combat()` | {ref}`demo.in_combat() <in-combat>` |
| `stats.teamfights()` | {ref}`demo.teamfights() <teamfights>` |

```python
from boon import stats

stats.kill_participation(demo, start_tick=0, end_tick=18000)
stats.time_dead(demo)
stats.in_combat(demo)
stats.teamfights(demo, gap_seconds=5.0, radius=1500.0, min_players=3)
```

---

(exceptions)=
## Exceptions

### `InvalidDemoError`

```python
from boon import InvalidDemoError
```

Raised when a demo file is invalid or cannot be parsed (bad magic bytes, corrupted data).

---

### `DemoHeaderError`

```python
from boon import DemoHeaderError
```

Raised when necessary fields are missing from the demo file header (build number, map name).

---

### `DemoInfoError`

```python
from boon import DemoInfoError
```

Raised when necessary fields are missing from the demo file info (playback ticks, playback time).

---

### `DemoMessageError`

```python
from boon import DemoMessageError
```

Raised when a requested protobuf message is missing or cannot be decoded, such
as post-match details or a malformed kill/damage event.

---

### `NotStreetBrawlError`

```python
from boon import NotStreetBrawlError
```

Raised when accessing street brawl datasets (`street_brawl_ticks`, `street_brawl_rounds`) on a demo that is not a street brawl game (game_mode != 4).

### `CalculationError`

A stat query cannot calculate a requested value from the selected inputs.
With `strict=False`, unsupported inputs give unresolved rows with null values.
Invalid selections and missing ticks still cause errors.

### `data.DataError`

A catalog download, metadata check, or file-integrity check failed.
Read the error message for repair commands.
See {doc}`data` for installation and `boon get VERSION --force`.

## Modifier events

`demo.active_modifiers` returns `applied`, `changed`, and `removed` events.
It uses the shared lifetime rules for durations, aura range, observed catalog
states, and deletion of an observed source ability for intrinsic effects.
A table snapshot is not a new event. New applications can affect multiple players
on the same tick. Missing evidence does not end an effect.
The query uses local game data and downloads the latest data if none is installed.

### Ability history identity

`ability_ticks` records changes to ability cooldowns, charges, owners, IDs, and
slots. A new entity application emits its first row even when its cooldown and
charge values match the previous occupant. Owner links require a matching full
entity handle. No new columns are required.
