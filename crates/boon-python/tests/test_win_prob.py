"""Check the shipped model against the release scorer and controlled replay states."""

import hashlib
import math
from importlib.resources import files

import polars as pl
import pytest
from boon import Demo, win_prob
from conftest import _require_demo_fixture
from polars.testing import assert_frame_equal


def test_bundled_model_matches_release_manifest():
    artifact = files("boon").joinpath("models", "glm-win-1.0.json")
    assert win_prob.DEFAULT_MODEL == "model/glm-win/1.0"
    assert hashlib.sha256(artifact.read_bytes()).hexdigest() == (
        "493168ec7172554fb6c54291f57e8ba72e4d6021517afb094ee3301f0ae06357"
    )


def test_release_predictor_parity():
    # dwp.ml.glm.WinGLM.predict(replay_states(iter_graphs(...))) at the
    # release commit 4a0ff68, using Boon's hero-pawn snapshots. At tick
    # 120001 a dead Archmother player is spectating but still has a hero.
    demo = Demo(str(_require_demo_fixture()), preload=False)
    ticks = [1000, 60001, 120001, 187554]
    frame = demo.win_probability(ticks=[*reversed(ticks), ticks[0]])
    assert frame["tick"].to_list() == ticks
    assert frame["elapsed_seconds"].to_list() == [
        15.625,
        908.46875,
        1845.96875,
        2901.484375,
    ]
    assert frame["players_complete"].all()
    assert frame["hidden_king_win_probability"].to_list() == pytest.approx(
        [
            0.4486349891998619,
            0.8613031629201913,
            0.8826638308313209,
            0.9947487160915527,
        ],
        abs=1e-12,
    )
    assert frame["archmother_win_probability"].to_list() == pytest.approx(
        [
            0.5513650108001381,
            0.13869683707980868,
            0.11733616916867909,
            0.00525128390844734,
        ],
        abs=1e-12,
    )
    assert_frame_equal(
        frame, demo.win_probability(ticks=ticks, model="model/glm-win/v1.0")
    )


class Replay:
    """Equal teams of unseen heroes, with the second sample paused."""

    game_mode = 1
    game_over_tick = 193
    match_id = 42
    pregame_seconds = 0.0
    win_probability = win_prob.win_probability

    def __init__(self):
        self.players = pl.DataFrame(
            {
                "steam_id": range(1, 13),
                "hero_id": range(101, 113),
                "team_num": [2, 3] * 6,
            }
        )
        self.world = pl.DataFrame(
            {"tick": [1, 65, 129, 193], "is_paused": [False, True, False, False]},
            schema_overrides={"tick": pl.Int32},
        )
        self.states = (
            self.world.select("tick")
            .join(self.players.drop("team_num"), how="cross")
            .with_columns(
                health=100, max_health=100, level=1, is_alive=True, gold_net_worth=500
            )
        )
        self.objectives = pl.DataFrame(
            {
                "tick": [1, 1, 100],
                "entity_id": [10, 11, 10],
                "entity_serial": [1, 1, 1],
                "team_num": [2, 3, 2],
                "objective_type": ["walker"] * 3,
                "phase": [0] * 3,
                "max_health": [100] * 3,
                "health": [100, 100, 0],
            },
            schema_overrides={"tick": pl.Int32},
        )

    def tick_to_seconds(self, tick):
        return (tick - 1) / 64

    def snapshots(self, datasets, *, every, ticks, end_tick):
        assert datasets == ["player_ticks", "world_ticks"]
        if ticks is None:
            assert every == 64 and end_tick == 192
            selected = pl.col("tick") <= end_tick
        else:
            assert every is None and end_tick is None
            selected = pl.col("tick").is_in(ticks)
        return {
            "player_ticks": self.states.filter(selected),
            "world_ticks": self.world.filter(selected),
        }


def test_no_future_objectives_pauses_or_winner_leakage():
    demo = Replay()
    result = demo.win_probability()
    assert result["tick"].to_list() == [1, 129]
    # One fewer standing walker and a full walker health bar lost by Hidden King.
    expected = 1 / (1 + math.exp(-0.49131357518031815 - 0.6969096824942901))
    assert result["archmother_win_probability"].to_list() == pytest.approx(
        [0.5, expected]
    )
    assert result["hidden_king_win_probability"].to_list() == pytest.approx(
        [0.5, 1 - expected]
    )
    assert_frame_equal(result, demo.win_probability(ticks=[1, 65, 129, 193, 200]))
    for ticks in ([], [65], [193]):
        assert_frame_equal(result.clear(), demo.win_probability(ticks=ticks))


def test_incomplete_players_neutralize_stats_but_preserve_draft_and_objectives():
    demo = Replay()
    demo.players = demo.players.with_columns(hero_id=pl.col("hero_id") - 100)
    demo.states = demo.states.clear()
    scores = demo.win_probability()
    assert not scores["players_complete"].any()
    assert scores["archmother_win_probability"][0] != 0.5
    assert (
        scores["archmother_win_probability"][1]
        > scores["archmother_win_probability"][0]
    )


def test_team_swap_complements_scores():
    demo = Replay()
    demo.states = demo.states.with_columns(
        level=pl.when(pl.col("steam_id") == 2).then(10).otherwise(1),
        is_alive=pl.col("steam_id") != 3,
    )
    before = demo.win_probability()
    for table in ("players", "objectives"):
        setattr(
            demo,
            table,
            getattr(demo, table).with_columns(team_num=5 - pl.col("team_num")),
        )
    after = demo.win_probability()
    assert after["archmother_win_probability"].to_list() == pytest.approx(
        before["hidden_king_win_probability"].to_list()
    )


@pytest.mark.parametrize(
    "args",
    [
        {"every": 0},
        {"every": True},
        {"ticks": -1},
        {"ticks": [1], "every": 1},
        {"model": "model/glm-win/9.0"},
    ],
)
def test_invalid_request(args):
    with pytest.raises(ValueError):
        Replay().win_probability(**args)


def test_reject_street_brawl():
    demo = Replay()
    demo.game_mode = 4
    with pytest.raises(ValueError, match="6v6"):
        demo.win_probability()


def test_plot_uses_model_outputs():
    import matplotlib.pyplot as plt
    from boon import plot

    demo = Replay()
    fig, ax = plt.subplots()
    try:
        assert plot.win_probability(demo, ax=ax) == (fig, ax)
        assert ax.get_ylim() == (0, 1)
        assert ax.lines[-1].get_ydata().tolist() == pytest.approx(
            demo.win_probability()["archmother_win_probability"].to_list()
        )
    finally:
        plt.close(fig)
