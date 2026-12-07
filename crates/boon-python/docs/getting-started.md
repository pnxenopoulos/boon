---
myst:
  html_meta:
    description: Open a Valve Deadlock .dem with boon-deadlock, find the first hero kill and its match-clock time, and export replay events to Parquet.
---

# How to parse a Deadlock replay file in Python

A Deadlock demo (`.dem`) is a Source 2 recording of a match. Boon decodes its
events and entity updates so you can look up a kill by game time or query a
hero’s state at a particular tick. For the layout of the file itself, see
{doc}`internals/index`.

<a id="requirements"></a>

## Boon Python requirements

- Python 3.11–3.15
- Rust toolchain (for building from source)

<a id="installation"></a>

## Install Boon for Python

Install with [uv](https://docs.astral.sh/uv/):

```bash
uv add boon-deadlock
```

Or use pip:

```bash
pip install boon-deadlock
```

The distribution is `boon-deadlock` on PyPI. Use `from boon import Demo` in Python.

<a id="quick-start"></a>

## Open a Deadlock demo and find the first hero kill

Download a replay from the in-game match history or a replay service. If you
receive a `.dem.bz2` archive, decompress it first and pass the extracted `.dem`
to Boon. To follow this example, download `108575009.dem` from the
[public replay for Deadlock match 108575009](https://github.com/pnxenopoulos/boon-fixtures/releases/tag/108575009).
See the {doc}`FAQ <faq>` for compatibility with older recordings.

Give `Demo` the path to a `.dem` file. It loads kills, damage, and abilities.
Other datasets load on first access. Use `preload=False` to defer all dataset loads.
Use `load()` to read compatible datasets in one pass.
Most results are [Polars](https://pola.rs) DataFrames.

```python
from boon import Demo

demo = Demo("108575009.dem", preload=False)
first_kill = demo.kills.select("tick", "attacker_hero_id", "victim_hero_id").head(1)
for tick, attacker, victim in first_kill.iter_rows():
    print(tick, demo.tick_to_match_clock(tick), attacker, victim)
demo.kills.write_parquet("kills.parquet")
```

In match `108575009` the output is `3343 0:52 79 65`. At replay tick `3343`
(the `0:52` mark on the in-game clock), hero `79` killed hero `65`. The Parquet
file contains every recorded hero kill. To turn hero IDs into display names,
see [hero name lookups](examples.md#resolve-boon-hero-ability-and-modifier-names).

Use `demo.players` for the roster, `demo.match_id` for the match ID, and
`Demo.available_datasets()` to list all the tables you can read.

<a id="working-with-tick-data"></a>

## Read sampled player and world state with Boon

```python
# World state per tick
world = demo.world_ticks
print(world.columns)  # ['tick', 'is_paused', 'next_midboss']

# Player state per tick (one row per player per tick)
player_ticks = demo.player_ticks
print(player_ticks.shape)    # Row counts depend on the recorded pawns and ticks.
print(player_ticks.columns)  # ['tick', 'steam_id', 'ammo_fraction', 'hero_id', ...]
```

Player rows include current `upgrade_ids` and an optional recorded `boon_count`.
Use `demo.snapshots(ticks=[10000])` to select player ticks before loading the
full frame. See {ref}`player-ticks` for column meanings.

<a id="events-and-economy"></a>

## Read Boon combat and item events

```python
# Kill events
kills = demo.kills

# Damage events
damage = demo.damage

# Item shop transactions
item_purchases = demo.item_purchases

# Ability point spending
ability_upgrades = demo.ability_upgrades

# Chat messages
chat = demo.chat
```

<a id="objectives-and-map-state"></a>

## Read Boon objectives and map state

```python
# Objective health state changes (walkers, barracks, shrines, patron, mid boss)
objectives = demo.objectives

# Mid boss lifecycle (spawn, kill, rejuv buffs)
mid_boss = demo.mid_boss

# Get one row per Rift, with the winner and lane.
rift = demo.rift

# Recorded enemy hero icons on each team's minimap.
enemy_icons = demo.enemy_minimap_ticks(every=64)

# Zipline state at one tick; see the zipline guide for compact histories.
ziplines = demo.snapshots("ziplines", ticks=10000)

# Lane troopers and guardians (opt-in, large dataset)
troopers = demo.troopers
# "trooper" is a lane creep. "trooper_boss" is a lane guardian.
```

Minimap coordinates use the range 0–255. Hidden icons have null current
coordinates and can retain a last-seen position. See
[enemy minimap icons](examples.md#read-boon-enemy-minimap-icons).

<a id="filtering-with-polars"></a>

## Filter Boon DataFrames with Polars

Select players by Steam ID. Include `tick` when you join sampled player rows:

```python
import polars as pl

# Select one account, across hero changes.
steam_id = demo.players["steam_id"][0]
player = player_ticks.filter(pl.col("steam_id") == steam_id)

# Health over time
player.select("tick", "hero_id", "health", "max_health")

# Net worth at end of game
final_tick = player_ticks.filter(pl.col("tick") == player_ticks["tick"].max())
final_tick.select("hero_id", "gold_net_worth", "ap_net_worth", "kills", "deaths", "assists")
```

<a id="stats-states-and-imbues"></a>

## Query Boon stats, states, and imbues

Use `calculate_hero_stats()` for supported hero values and `calculate_ability_stats()` for ability bonus percentages.
Use `imbues()` for item selections and `player_states()` for recorded state names. Each method uses a selected boon-data client
version. List versions with `boon versions` and install one with `boon get VERSION`.
A query downloads a missing version.

Start with the [feature examples](examples.md#query-boon-stats-states-and-ammo).
The [hero stat table](hero-stats.md) and [ability stat table](ability-stats.md#boon-ability-bonus-names-and-v1-rules)
list all accepted strings and enum members. Join player rows with `steam_id`;
include `tick` when you join sampled results.

<a id="item-upgrade-links"></a>

## Resolve Boon item upgrade components

`demo.item_purchases` uses the newest installed catalog, or downloads latest if none is installed.
Use `demo.get_item_purchases(data_version="6712")` to select an exact version.
The `upgraded_from_ability_ids` column lists matched component sales. Recorded `change` values do not change.
See [item upgrades](examples.md#read-boon-item-upgrade-links) for a complete query.

<a id="error-handling"></a>

## Handle Boon parsing errors

Boon raises specific exceptions for invalid demo files. See {ref}`Exceptions <exceptions>` for the full list.
