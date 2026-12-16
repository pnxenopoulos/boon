"""Replay features for model/glm-win-all/v0.1, from deadlock-win-prob 058e123."""

from __future__ import annotations

from bisect import bisect_right
from typing import TYPE_CHECKING

import polars as pl

from boon.names import modifier_names

if TYPE_CHECKING:
    from boon import Demo

_BRIDGE = {
    name
    for kind in ("gun", "movement", "casting", "survival")
    for name in (
        f"{kind}_powerup_pickup",
        f"{kind}_powerup_pickup/{kind}_powerup_pickup",
    )
}
_REJUV = {
    "modifier_citadel_rebirth_credit",
    "citadel_item_pickup_rejuv/modifier_citadel_rebirth_credit",
}


def _permanent_gains(events: pl.DataFrame) -> pl.DataFrame:
    """Count new highs for each hero and stat, ignoring reversals of penalties."""
    keys = ["hero_id", "stat_type"]
    previous = (
        pl.col("total").cum_max().shift(fill_value=0).over(keys).clip(lower_bound=0)
    )
    return (
        events.sort("tick", maintain_order=True)
        .with_columns(total=pl.col("amount").cast(pl.Float64).cum_sum().over(keys))
        .filter(pl.col("total") - previous > 1e-5)
    )


def _buff_counts(
    ticks: pl.Series, events: pl.DataFrame, kills: list[int], rejuv: set[int]
) -> dict[str, list[int]]:
    """Track active pickup serials and credit each boss once per recipient team."""
    rows = events.select(
        "tick", "event", "serial", "modifier_id", "hero_id"
    ).iter_rows()
    row = next(rows, None)
    active: dict[int, tuple[int, int]] = {}
    captures: set[int] = set()
    counts: dict[str, list[int]] = {
        "mid_boss_captures": [],
        "rejuvenators": [],
        "bridge_buffs": [],
    }
    for tick in ticks:
        while row is not None and row[0] <= tick:
            when, event, serial, modifier, hero = row
            if event == "removed":
                active.pop(serial, None)
            else:
                active[serial] = modifier, hero
                if event == "applied" and modifier in rejuv:
                    captures.add(bisect_right(kills, when))
            row = next(rows, None)
        counts["mid_boss_captures"].append(len(captures))
        counts["rejuvenators"].append(
            len({h for m, h in active.values() if m in rejuv})
        )
        counts["bridge_buffs"].append(sum(m not in rejuv for m, _ in active.values()))
    return counts


def replay_stats(
    demo: Demo,
    ticks: pl.Series,
    picks: pl.DataFrame,
    troopers: pl.DataFrame,
    ziplines: pl.DataFrame,
) -> pl.DataFrame:
    """Return one row per team and active tick, including events between samples."""
    names = modifier_names()
    bridge = {i for i, name in names.items() if name in _BRIDGE}
    rejuv = {i for i, name in names.items() if name in _REJUV}
    if not bridge or not rejuv:
        raise ValueError("boon-data is missing bridge or Rejuvenator modifiers")

    heroes = picks.select("hero_id", "team_num").filter(
        pl.col("hero_id") > 0,
        pl.col("hero_id").is_unique(),
        pl.col("team_num").is_in([2, 3]),
    )
    modifiers = (
        demo.active_modifiers.filter(pl.col("modifier_id").is_in(list(bridge | rejuv)))
        .join(heroes, on="hero_id", how="inner", maintain_order="left")
        .sort("tick", maintain_order=True)
    )
    kills = demo.mid_boss.filter(pl.col("event") == "killed")["tick"].sort().to_list()
    returns = demo.urn.filter(pl.col("event") == "returned")
    gains = _permanent_gains(demo.stat_modifier_events)
    guardians = troopers.filter(
        pl.col("trooper_type") == "trooper_boss", pl.col("health") > 0
    )
    # A neutral node counts in the denominator. Unknown ownership and fixed
    # nodes do not. Average lane shares so dense lanes receive no extra weight.
    lanes = (
        ziplines.filter(
            pl.col("capturable"),
            pl.col("lane").is_not_null(),
            pl.col("team_num").is_in([0, 2, 3]),
        )
        .group_by("tick", "lane")
        .agg((pl.col("team_num") == team).mean().alias(str(team)) for team in (2, 3))
    )
    sides = []
    for team in (2, 3):
        owned = pl.col("team_num") == team
        roster = heroes.filter(owned).select("hero_id")
        towers = (
            guardians.filter(owned)
            .group_by("tick")
            .agg(guardian_standing=pl.col("entity_id").n_unique())
        )
        control = lanes.group_by("tick").agg(zipline_control=pl.col(str(team)).mean())
        counts = _buff_counts(ticks, modifiers.filter(owned), kills, rejuv)
        side = pl.DataFrame({"tick": ticks, **counts}).with_columns(
            team_num=pl.lit(team)
        )
        for name, events in (("urn_returns", returns), ("permanent_buff_gains", gains)):
            times = events.join(roster, on="hero_id", how="semi")["tick"].sort()
            side = side.with_columns(
                times.search_sorted(ticks, side="right").alias(name)
            )
        sides.append(
            side.join(towers, on="tick", how="left")
            .join(control, on="tick", how="left")
            .with_columns(pl.col("guardian_standing").fill_null(0))
        )
    return pl.concat(sides)
