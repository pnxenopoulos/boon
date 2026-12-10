"""Parried melee swings reported in Boon issue 67."""

from pathlib import Path

import polars as pl
import pytest
from boon import Demo
from conftest import FIXTURES_DIR


def test_parried_melee_attacks() -> None:
    path = FIXTURES_DIR / "132774300.dem"
    if not path.is_file():
        path = Path(__file__).resolve().parents[3] / path.name
    if not path.is_file():
        pytest.skip("132774300.dem fixture not available")

    demo = Demo(str(path), preload=False)
    demo.load("active_modifiers", "melee_attacks", "parries", "ability_usages")
    swings = demo.melee_attacks
    assert swings.height == 2316
    assert demo.ability_usages.height > 0
    assert set(swings["ability_id"]).isdisjoint(demo.ability_usages["ability_id"])
    assert demo.parries.columns == [
        "tick", "defender_hero_id", "attacker_hero_id", "attacker_ability_id", "defender_ability_id"
    ]
    parries = demo.active_modifiers.filter(
        (pl.col("modifier_id") == 2538815426) & (pl.col("event") == "applied")
    ).sort("tick")
    matched = parries.join_asof(
        swings.with_columns(swing_tick=pl.col("tick")).sort("tick"),
        on="tick", by="hero_id", strategy="backward", tolerance=5, check_sortedness=False,
    )
    assert matched.height == 32
    expected = matched.select(
        "tick", defender_hero_id="caster_hero_id", attacker_hero_id="hero_id",
        attacker_ability_id="ability_id_right", defender_ability_id="ability_id",
    )
    assert demo.parries.equals(expected)
    assert demo.parries.filter(pl.col("tick").is_in([48191, 81057, 95276])).rows() == [
        (48191, 13, 6, 3415298717, 664285540),
        (81057, 25, 2, 2372182196, 664285540),
        (95276, 35, 16, 3861289372, 664285540),
    ]
    assert matched["swing_tick"].null_count() == 0
    assert (matched["tick"] - matched["swing_tick"]).sort().to_list() == [0] * 29 + [1, 3, 5]
    assert swings.filter(pl.col("tick").is_in([48191, 81057, 95276])).select(
        "tick", "hero_id", "ability_id", "melee_type"
    ).rows() == [
        (48191, 6, 3415298717, "heavy"),
        (81057, 2, 2372182196, "light"),
        (95276, 16, 3861289372, "heavy"),
    ]
    assert matched.filter(pl.col("serial").is_in([11333, 21126, 25877])).select(
        "serial", "swing_tick", "hero_id", "caster_hero_id", "melee_type"
    ).rows() == [
        (11333, 48191, 6, 13, "heavy"),
        (21126, 81057, 2, 25, "light"),
        (25877, 95276, 16, 35, "heavy"),
    ]
