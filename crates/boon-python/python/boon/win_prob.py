"""In-play win probability for standard 6v6 Deadlock replays.

The bundled models predict Archmother wins. Coefficients and features come from
https://github.com/pnxenopoulos/deadlock-win-prob/releases
(MIT, Copyright 2026 Peter Xenopoulos).
"""

from __future__ import annotations

import json
from collections.abc import Sequence
from functools import cache
from importlib.resources import files
from typing import TYPE_CHECKING, cast

import polars as pl

from boon._selection import select_ticks
from boon._win_prob_features import replay_stats

if TYPE_CHECKING:
    from boon import Demo

_ALL_MODEL = "model/glm-win-all/v0.1"
_LEGACY_MODEL = "model/glm-win/1.0"
DEFAULT_MODEL = _ALL_MODEL
_ARTIFACTS = {
    _ALL_MODEL: "glm-win-all-v0.1.json",
    _LEGACY_MODEL: "glm-win-1.0.json",
}
_KING, _ARCHMOTHER = 2, 3
_STRUCTURES = ("walker", "barracks", "shrine")
_SCHEMA = {
    "tick": pl.Int32,
    "elapsed_seconds": pl.Float64,
    "archmother_win_probability": pl.Float64,
    "hidden_king_win_probability": pl.Float64,
    "players_complete": pl.Boolean,
}


@cache
def _parameters(model: str = DEFAULT_MODEL) -> dict:
    artifact = files("boon").joinpath("models", _ARTIFACTS[model])
    return json.loads(artifact.read_bytes())


def _draft(picks: pl.DataFrame, weights: dict[str, float]) -> float:
    """Keep the opening draft fixed through deaths and missing pawn updates."""
    sides = [
        picks.filter(pl.col("team_num") == team)["hero_id"].sort().to_list()
        for team in (_ARCHMOTHER, _KING)
    ]
    heroes = sides[0] + sides[1]
    if (
        any(len(side) != 6 for side in sides)
        or len(set(heroes)) != 12
        or any(hero is None or hero <= 0 for hero in heroes)
    ):
        return 0.0
    a, h = (sum(weights.get(str(hero), 0.0) for hero in side) for side in sides)
    return a - h


def _health() -> pl.Expr:
    return pl.when(pl.col("max_health") > 0).then(
        (pl.col("health") / pl.col("max_health")).clip(0, 1)
    )


def _player_stats(players: pl.DataFrame, picks: pl.DataFrame) -> pl.DataFrame:
    # Match the training projection. A partial roster cannot count as fewer
    # living heroes, less health, a lower level or less team wealth.
    roster = picks.select("steam_id", "team_num").filter(
        pl.col("steam_id").is_not_null() & pl.col("steam_id").is_unique()
    )
    lineups = picks.group_by("team_num").agg(pl.col("hero_id").sort().alias("draft"))
    hero = pl.col("hero_id")
    alive = pl.col("is_alive")
    hp = pl.when(~alive).then(0.0).otherwise(_health())
    worth = pl.col("gold_net_worth")
    level = pl.col("level")
    return (
        players.select(
            "tick",
            "steam_id",
            "hero_id",
            "is_alive",
            "health",
            "max_health",
            "level",
            "gold_net_worth",
        )
        .join(roster, on="steam_id", how="inner")
        .group_by("tick", "team_num")
        .agg(
            heroes=hero.sort(),
            complete=(hero.count() == 6) & (hero.n_unique() == 6) & (hero > 0).all(),
            net_worth_10k=pl.when(worth.count() == 6).then(worth.sum() / 10_000),
            living_heroes=pl.when(alive.count() == 6).then(alive.sum()),
            mean_level=pl.when(level.count() == 6).then(level.mean()),
            team_health_fraction=pl.when((alive.count() == 6) & (hp.count() == 6)).then(
                hp.mean()
            ),
        )
        .join(lineups, on="team_num")
        .filter(pl.col("complete") & (pl.col("heroes") == pl.col("draft")))
        .drop("heroes", "draft")
    )


def _objective_stats(ticks: pl.DataFrame, events: pl.DataFrame) -> pl.DataFrame:
    # Entity slots can be reused. Only carry observations forward within
    # the same lifetime, and never backfill from a future observation.
    keys = ["entity_id", "entity_serial"]
    kind = pl.col("objective_type")
    history = events.filter(kind.is_in([*_STRUCTURES, "patron"])).select(
        "tick", *keys, "team_num", "objective_type", "health", "max_health", "phase"
    )
    current = (
        ticks.select("tick")
        .join(history.select(keys).unique(), how="cross")
        .sort("tick")
        .join_asof(
            history.sort("tick", maintain_order=True),
            on="tick",
            by=keys,
            strategy="backward",
            check_sortedness=False,
        )
    )
    terms = {}
    for name in _STRUCTURES:
        selected = kind == name
        health = pl.col("health").filter(selected)
        terms[f"{name}_standing"] = pl.when(health.count() > 0).then((health > 0).sum())
        terms[f"{name}_health_fraction"] = _health().filter(selected).mean()
    patron = kind == "patron"
    phase = pl.col("phase").filter(patron).max()
    hp = _health().filter(patron).mean()
    # The transforming patron has lost its first bar but retains its final bar.
    terms["patron_remaining_bars"] = (
        pl.when(phase == 0)
        .then(1 + hp)
        .when(phase == 2)
        .then(1.0)
        .when(phase == 1)
        .then(hp)
    )
    return current.group_by("tick", "team_num").agg(**terms)


def _predict(
    ticks: pl.DataFrame,
    players: pl.DataFrame,
    picks: pl.DataFrame,
    objectives: pl.DataFrame,
    params: dict,
    extra: pl.DataFrame | None,
) -> pl.DataFrame:
    weights = params["coefficients"]
    logit = pl.lit(params["intercept"] + _draft(picks, params["hero_weights"]))
    late = ((pl.col("elapsed_seconds") - 600) / 1200).clip(0, 1)
    states = ticks
    for stats in (
        _player_stats(players, picks),
        _objective_stats(ticks, objectives),
        extra,
    ):
        if stats is None:
            continue
        for team in (_ARCHMOTHER, _KING):
            side = stats.filter(pl.col("team_num") == team).drop("team_num")
            states = states.join(side, on="tick", how="left", suffix="_king")
        for name in stats.columns:
            if name in ("tick", "team_num", "complete"):
                continue
            # Counts are unsigned. Cast before subtracting to allow deficits.
            diff = pl.col(name).cast(pl.Float64) - pl.col(f"{name}_king").cast(
                pl.Float64
            )
            if name in ("net_worth_10k", "living_heroes"):
                weight = (1 - late) * weights[f"{name}_early"] + late * weights[
                    f"{name}_late"
                ]
            else:
                weight = weights[name]
            logit += diff.fill_nan(0.0).fill_null(0.0) * weight
    return (
        states.select(
            "tick",
            "elapsed_seconds",
            archmother_win_probability=1 / (1 + (-logit).exp()),
            players_complete=(pl.col("complete") & pl.col("complete_king")).fill_null(
                False
            ),
        )
        .with_columns(
            hidden_king_win_probability=1 - pl.col("archmother_win_probability")
        )
        .select(*_SCHEMA)
        .sort("tick")
    )


def win_probability(
    demo: Demo,
    /,
    *,
    ticks: int | Sequence[int] | None = None,
    every: int | None = None,
    model: str = DEFAULT_MODEL,
) -> pl.DataFrame:
    """Estimate both teams' chances of winning from the state at each tick.

    Args:
        demo: A standard 6v6 replay.
        ticks: Exact ticks to score, instead of a regular stride.
        every: Tick stride from the recording start. Defaults to 64.
        model: Defaults to model/glm-win-all/v0.1. Its pickup and modifier
            features use boon-data catalogs, downloaded if absent. The earlier
            model/glm-win/1.0 remains available without catalogs.

    Returns:
        A frame sorted by tick with active recording seconds and complementary
        probabilities in [0, 1]. players_complete marks whether both six-hero
        rosters are present. Pauses and game-over or later ticks are excluded.

    Raises:
        ValueError: The game mode, model, or tick selection is unsupported.
    """
    if model in ("model/glm-win/v1.0", "glm-win/1.0", "glm-win/v1.0"):
        model = _LEGACY_MODEL
    elif model in ("glm-win-all/v0.1", "glm-win-all/0.1", "model/glm-win-all/0.1"):
        model = _ALL_MODEL
    if model not in _ARTIFACTS:
        raise ValueError(
            f"Unknown win probability model {model!r}. Use {DEFAULT_MODEL!r}."
        )
    if demo.game_mode != 1:
        raise ValueError("Win probability requires a standard 6v6 demo.")
    if every is not None and (type(every) is not int or not 0 < every < 2**31):
        raise ValueError("every must be a positive integer below 2147483648")
    if ticks is not None and every is not None:
        raise ValueError("Use ticks or every, not both.")
    end = demo.game_over_tick
    selected = None
    if ticks is not None:
        selected = select_ticks(ticks, allow_empty=True)
        if end is not None:
            selected = [t for t in selected if t < end]
        if not selected:
            return pl.DataFrame(schema=_SCHEMA)
    params = _parameters(model)
    expanded = model == _ALL_MODEL
    datasets = ["player_ticks", "world_ticks"]
    if expanded:
        datasets.extend(["ziplines", "troopers"])
    frames = cast(
        dict[str, pl.DataFrame],
        demo.snapshots(
            datasets,
            ticks=selected,
            every=(every or 64) if selected is None else None,
            end_tick=end - 1 if end is not None and selected is None else None,
        ),
    )
    active = (
        frames["world_ticks"]
        .filter(~pl.col("is_paused"))
        .select("tick")
        .unique()
        .sort("tick")
    )
    if active.is_empty():
        return pl.DataFrame(schema=_SCHEMA)
    if expanded:
        # Include pickups between samples, sharing one pass across all histories.
        demo.load(
            "objectives", "mid_boss", "active_modifiers", "stat_modifier_events", "urn"
        )
    active = active.with_columns(
        pl.Series(
            "elapsed_seconds",
            [demo.tick_to_seconds(t) for t in active["tick"]],
            dtype=pl.Float64,
        )
    )
    picks = demo.players
    extra = (
        replay_stats(
            demo, active["tick"], picks, frames["troopers"], frames["ziplines"]
        )
        if expanded
        else None
    )
    return _predict(
        active, frames["player_ticks"], picks, demo.objectives, params, extra
    )
