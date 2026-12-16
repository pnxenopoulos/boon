"""Tests for the boon.stats analysis layer."""

from typing import cast

import polars as pl
import pytest
from boon import Demo, stats


class _TrackedDemo:
    """Delegate to a real Demo while recording parser-planning API calls."""

    def __init__(self, demo: Demo) -> None:
        self._demo = demo
        self.load_calls: list[tuple[str, ...]] = []
        self.snapshot_calls: list[dict[str, object]] = []
        self.position_calls: list[list[int]] = []
        self.attribute_reads: list[str] = []

    def load(self, *datasets: str) -> None:
        self.load_calls.append(datasets)
        self._demo.load(*datasets)

    def snapshots(self, *args, **kwargs) -> pl.DataFrame:
        self.snapshot_calls.append(kwargs)
        result = self._demo.snapshots(*args, **kwargs)
        assert isinstance(result, pl.DataFrame)
        return result

    def _player_positions(self, ticks: list[int]) -> pl.DataFrame:
        self.position_calls.append(ticks)
        return self._demo._player_positions(ticks)

    def __getattr__(self, name: str) -> object:
        self.attribute_reads.append(name)
        return getattr(self._demo, name)


KP_COLUMNS = [
    "hero_id",
    "team_num",
    "kills",
    "assists",
    "team_kills",
    "kill_participation",
]


def test_economy_rates_and_team_shares(demo: Demo) -> None:
    economy = demo.economy_stats()
    assert economy.height == demo.players.height
    for team in economy.partition_by("team_num"):
        assert team["pct_team_damage"].sum() == pytest.approx(100)
        assert team["pct_team_souls"].sum() == pytest.approx(100)
    minutes = demo.regulation_ticks / demo.tick_rate / 60
    for row in economy.iter_rows(named=True):
        assert row["damage_per_minute"] == pytest.approx(row["hero_damage"] / minutes)
        assert row["souls_per_minute"] == pytest.approx(row["net_worth"] / minutes)
        assert row["damage_per_net_worth"] == pytest.approx(
            (row["hero_damage"] + row["objective_damage"]) / row["net_worth"]
        )
    early = stats.economy_stats(demo, end_tick=1000)
    assert early["tick"].unique().to_list() == [1000]
    assert early["damage_per_death"].to_list() == early["hero_damage"].to_list()
    assert early["pct_team_damage"].null_count() == early.height


def test_positioning_uses_active_ticks_and_alive_time(demo: Demo) -> None:
    frame = demo.positioning_stats()
    dead = demo.time_dead()
    assert frame["hero_id"].equals(dead["hero_id"])
    assert frame["pct_alive"].to_list() == pytest.approx(
        (100 - dead["pct_regulation_dead"]).to_list()
    )
    for row in frame.iter_rows(named=True):
        assert row["pct_own_zone"] + row["pct_middle_zone"] + row[
            "pct_enemy_zone"
        ] == pytest.approx(100)
        assert (
            row["pct_enemy_zone"] <= row["pct_enemy_half"] <= 100 - row["pct_own_zone"]
        )
        assert 0 <= row["avg_depth_pct"] <= 100
        assert row["average_speed"] == pytest.approx(
            row["distance"] / row["seconds_alive"]
        )
    single = stats.positioning_stats(demo, start_tick=1000, end_tick=1000)
    assert single["distance"].to_list() == [0.0] * frame.height
    assert single["ticks_alive"].to_list() == [1] * frame.height
    pause = demo.world_ticks.filter(pl.col("is_paused"))["tick"][0]
    with pytest.raises(ValueError, match="no active"):
        demo.positioning_stats(start_tick=pause, end_tick=pause)


def test_lane_cutoff_and_team_groups(demo: Demo) -> None:
    rows = demo.lane_stats()
    assert rows.equals(stats.lane_stats(demo, end_seconds=540))
    assert rows["snapshot_time_s"].unique().to_list() == [540]
    assert demo.lane_stats(end_seconds=539)["snapshot_time_s"].max() < 540
    pairs = demo.lane_stats(by="lane")
    assert pairs.height == 6
    for pair in pairs.iter_rows(named=True):
        team = rows.filter(
            (pl.col("lane") == pair["lane"]) & (pl.col("team_num") == pair["team_num"])
        )
        assert pair["hero_ids"] == team["hero_id"].to_list()
        assert pair["snapshot_times_s"] == [540, 540]
        for name in (
            "player_damage",
            "player_healing",
            "net_worth",
            "denies",
            "creep_kills",
        ):
            assert pair[name] == team[name].sum()
    missing = demo.lane_stats(end_seconds=1, by="lane")
    assert missing.height == 6
    assert missing["net_worth"].null_count() == 6


@pytest.mark.parametrize("radius", [0, -1, float("inf"), float("nan")])
def test_combat_rejects_invalid_radius(radius: float) -> None:
    with pytest.raises(ValueError, match="radius_meters"):
        stats.combat_stats(cast(Demo, None), radius_meters=radius)


def test_invalid_player_stat_windows() -> None:
    demo = cast(Demo, None)
    with pytest.raises(ValueError, match="end_tick"):
        stats.positioning_stats(demo, start_tick=10, end_tick=9)
    with pytest.raises(ValueError, match="nonnegative"):
        stats.economy_stats(demo, end_tick=-1)
    with pytest.raises(ValueError, match="end_seconds"):
        stats.lane_stats(demo, end_seconds=float("nan"))
    with pytest.raises(ValueError, match="by"):
        stats.lane_stats(demo, by="team")
    with pytest.raises(ValueError, match="nonnegative"):
        stats.pickup_stats(demo, end_tick=-1)


class TestKillParticipation:
    def test_columns_and_shape(self, demo: Demo) -> None:
        kp = stats.kill_participation(demo)
        assert kp.columns == KP_COLUMNS
        # One row per player on the roster.
        assert kp.height == demo.players.height

    def test_method_matches_function(self, demo: Demo) -> None:
        # Demo.kill_participation is a thin delegator to stats.kill_participation.
        assert demo.kill_participation().equals(stats.kill_participation(demo))

    def test_value_is_kills_plus_assists_over_team_kills(self, demo: Demo) -> None:
        kp = stats.kill_participation(demo)
        recomputed = (
            pl.when(pl.col("team_kills") > 0)
            .then((pl.col("kills") + pl.col("assists")) / pl.col("team_kills"))
            .otherwise(None)
        )
        check = kp.with_columns(recomputed.alias("expected"))
        assert (
            check.select(
                (pl.col("kill_participation") == pl.col("expected"))
                | (
                    pl.col("kill_participation").is_null()
                    & pl.col("expected").is_null()
                )
            )
            .to_series()
            .all()
        )

    def test_participation_in_unit_interval(self, demo: Demo) -> None:
        kp = stats.kill_participation(demo).drop_nulls("kill_participation")
        assert (
            kp.select(
                (pl.col("kill_participation") >= 0.0)
                & (pl.col("kill_participation") <= 1.0)
            )
            .to_series()
            .all()
        )

    def test_team_kills_equals_sum_of_member_kills(self, demo: Demo) -> None:
        # Each team kill has exactly one killer on that team, so a team's
        # total kills equals the sum of its members' individual kills.
        kp = stats.kill_participation(demo)
        agg = kp.group_by("team_num").agg(
            pl.col("kills").sum().alias("sum_kills"),
            pl.col("team_kills").first().alias("team_kills"),
        )
        assert agg.select(pl.col("sum_kills") == pl.col("team_kills")).to_series().all()

    def test_window_full_range_matches_whole_match(self, demo: Demo) -> None:
        full = demo.kill_participation()
        windowed = demo.kill_participation(end_tick=10**12)
        assert windowed.equals(full)

    def test_empty_window_has_no_kills(self, demo: Demo) -> None:
        empty = demo.kill_participation(start_tick=10**12)
        assert empty.height == demo.players.height
        assert empty.select(pl.col("kills", "assists", "team_kills").sum()).row(0) == (
            0,
            0,
            0,
        )
        assert empty["kill_participation"].is_null().all()


class TestInCombat:
    def test_columns_and_shape(self, demo: Demo) -> None:
        ic = stats.in_combat(demo)
        assert ic.columns == ["tick", "hero_id", "in_combat"]
        # One row per player_ticks row (per tick, per player).
        assert ic.height == demo.player_ticks.height

    def test_in_combat_is_non_null_bool(self, demo: Demo) -> None:
        ic = stats.in_combat(demo)
        assert ic.schema["in_combat"] == pl.Boolean
        assert ic["in_combat"].null_count() == 0

    def test_method_matches_function(self, demo: Demo) -> None:
        assert demo.in_combat().equals(stats.in_combat(demo))

    def test_in_combat_requires_an_open_window(self, demo: Demo) -> None:
        # A player can only be "in combat" when the pawn has an active combat
        # window (in_combat_end_time > 0). Join back to player_ticks and check
        # that no row is flagged in-combat without one.
        joined = stats.in_combat(demo).join(
            demo.player_ticks.select("tick", "hero_id", "in_combat_end_time"),
            on=["tick", "hero_id"],
            how="left",
        )
        flagged_without_window = joined.filter(
            pl.col("in_combat") & (pl.col("in_combat_end_time") <= 0.0)
        )
        assert flagged_without_window.height == 0


TIME_DEAD_COLUMNS = [
    "hero_id",
    "team_num",
    "ticks_dead",
    "seconds_dead",
    "pct_regulation_dead",
]


class TestTimeDead:
    def test_columns_and_shape(self, demo: Demo) -> None:
        td = stats.time_dead(demo)
        assert td.columns == TIME_DEAD_COLUMNS
        # One row per player on the roster.
        assert td.height == demo.players.height

    def test_method_matches_function(self, demo: Demo) -> None:
        assert demo.time_dead().equals(stats.time_dead(demo))

    def test_seconds_and_pct_derive_from_ticks(self, demo: Demo) -> None:
        td = stats.time_dead(demo)
        reg = demo.regulation_ticks
        rate = demo.tick_rate
        check = td.with_columns(
            (pl.col("ticks_dead") / rate).alias("exp_seconds"),
            (pl.col("ticks_dead") / reg * 100).alias("exp_pct"),
        )
        assert (
            check.select(
                (pl.col("seconds_dead") == pl.col("exp_seconds"))
                & (pl.col("pct_regulation_dead") == pl.col("exp_pct"))
            )
            .to_series()
            .all()
        )

    def test_within_regulation_bounds(self, demo: Demo) -> None:
        td = stats.time_dead(demo)
        reg = demo.regulation_ticks
        # Dead ticks never exceed regulation; percentage stays in [0, 100].
        assert (
            td.select((pl.col("ticks_dead") >= 0) & (pl.col("ticks_dead") <= reg))
            .to_series()
            .all()
        )
        assert (
            td.select(
                (pl.col("pct_regulation_dead") >= 0.0)
                & (pl.col("pct_regulation_dead") <= 100.0)
            )
            .to_series()
            .all()
        )


TF_COLUMNS = [
    "fight_id",
    "start_tick",
    "end_tick",
    "start_seconds",
    "end_seconds",
    "duration_seconds",
    "center_x",
    "center_y",
    "participants",
    "num_participants",
    "hero_damage",
    "kills",
]


@pytest.fixture(scope="module")
def teamfight_frame(demo: Demo) -> pl.DataFrame:
    frame = stats.teamfights(demo)
    assert not frame.is_empty(), "fixture must contain a teamfight"
    return frame


class TestTeamfights:
    def test_columns(self, demo: Demo) -> None:
        assert stats.teamfights(demo).columns == TF_COLUMNS

    def test_method_matches_function(self, demo: Demo) -> None:
        assert demo.teamfights().equals(stats.teamfights(demo))

    def test_minimum_participant_count(self, teamfight_frame) -> None:
        assert (teamfight_frame["num_participants"] >= 3).all()

    def test_participant_count_matches_list(self, teamfight_frame) -> None:
        assert (
            teamfight_frame["participants"].list.len()
            == teamfight_frame["num_participants"]
        ).all()

    def test_fights_have_positive_damage(self, teamfight_frame) -> None:
        assert (teamfight_frame["hero_damage"] > 0).all()

    def test_fight_durations_are_nonnegative(self, teamfight_frame) -> None:
        assert (teamfight_frame["duration_seconds"] >= 0.0).all()

    def test_fights_cannot_end_before_they_start(self, teamfight_frame) -> None:
        assert (teamfight_frame["end_tick"] >= teamfight_frame["start_tick"]).all()

    def test_fight_ids_follow_start_tick_order(self, teamfight_frame) -> None:
        assert teamfight_frame["fight_id"].to_list() == list(
            range(1, teamfight_frame.height + 1)
        )
        assert teamfight_frame["start_tick"].is_sorted()

    def test_kills_are_counted_in_at_most_one_fight(
        self, teamfight_frame, demo: Demo
    ) -> None:
        assert teamfight_frame["kills"].sum() <= demo.kills.height

    def test_min_players_filter(self, demo: Demo) -> None:
        # An impossibly high min_players yields no fights.
        assert stats.teamfights(demo, min_players=10_000).is_empty()

    def test_radius_only_merges(self, demo: Demo) -> None:
        # Removing spatial separation (huge radius) can only merge fights, never
        # split them, so it yields fewer-or-equal fights than the default.
        wide = stats.teamfights(demo, radius=1e12)
        assert wide.height <= stats.teamfights(demo).height


def test_in_combat_batches_snapshot_inputs(demo: Demo) -> None:
    tracked = _TrackedDemo(demo)
    stats.in_combat(cast(Demo, tracked))
    assert tracked.load_calls == [("player_ticks", "world_ticks")]


def test_time_dead_batches_snapshot_inputs(demo: Demo) -> None:
    tracked = _TrackedDemo(demo)
    stats.time_dead(cast(Demo, tracked))
    assert tracked.load_calls == [("player_ticks", "world_ticks")]


def test_teamfights_uses_batched_events_and_selected_positions(demo: Demo) -> None:
    tracked = _TrackedDemo(demo)
    stats.teamfights(cast(Demo, tracked))

    assert tracked.load_calls == [("damage", "kills", "world_ticks")]
    assert tracked.snapshot_calls == []
    assert len(tracked.position_calls) == 1
    assert tracked.position_calls[0]
    assert "player_ticks" not in tracked.attribute_reads
