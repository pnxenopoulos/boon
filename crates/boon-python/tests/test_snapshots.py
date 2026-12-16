"""Test sampled snapshots from `demo.snapshots(...)`.

The selected rows must equal the same rows from a complete per-tick frame. The
test creates only the selected ticks to use less time and memory. The tests skip
when no `.dem` fixture is present.
"""

import threading

import polars as pl
import pytest
from boon import Demo
from conftest import _require_demo_fixture
from polars.testing import assert_frame_equal


def test_specific_ticks_match_full_frame(demo: Demo) -> None:
    full = demo.player_ticks
    some = sorted(full["tick"].unique().to_list())[100:103]
    snap = demo.snapshots(ticks=some)
    assert isinstance(snap, pl.DataFrame)
    expected = full.filter(pl.col("tick").is_in(some))
    assert snap.sort(["tick", "hero_id"]).equals(expected.sort(["tick", "hero_id"]))


@pytest.fixture(scope="module")
def barrier_reference(demo: Demo):
    full = demo.player_ticks
    populated = full.filter(pl.col("barrier") > 0)["tick"].unique().sort().to_list()
    if not populated:
        pytest.skip("fixture has no recorded barriers")
    ticks = populated[:: max(1, len(populated) // 8)][:8]
    return ticks, full.filter(pl.col("tick").is_in(ticks)).sort(
        ["tick", "steam_id", "hero_id"]
    )


@pytest.fixture(scope="module")
def barrier_readers():
    path = str(_require_demo_fixture())
    return Demo(path, preload=False), Demo(path, preload=False)


@pytest.mark.parametrize("strategy", ["seek", "serial", "segmented"])
def test_barrier_snapshots_match_serial_reference(
    barrier_reference, barrier_readers, monkeypatch, strategy
):
    ticks, expected = barrier_reference
    parsed = barrier_readers[0 if strategy == "seek" else 1]
    if strategy == "seek":
        actual = pl.concat([parsed.snapshots(ticks=tick) for tick in ticks])
    else:
        monkeypatch.setenv("BOON_TICK_SEGMENTS", "1" if strategy == "serial" else "4")
        actual = parsed.snapshots(ticks=ticks, start_tick=ticks[0], end_tick=ticks[-1])
    assert_frame_equal(
        actual.sort(["tick", "steam_id", "hero_id"]), expected, check_exact=True
    )


@pytest.mark.parametrize("segments", [1, 4])
def test_barriers_resume_after_backwards_and_clipped_queries(
    barrier_reference, monkeypatch: pytest.MonkeyPatch, segments: int
) -> None:
    ticks, expected = barrier_reference
    monkeypatch.setenv("BOON_TICK_SEGMENTS", str(segments))
    parsed = Demo(str(_require_demo_fixture()), preload=False)
    # Start with a bounded range, seek backwards, then extend the same history.
    assert parsed.snapshots(ticks=-100).is_empty()
    assert parsed.snapshots(ticks=-90).is_empty()
    first, middle, last = ticks[0], ticks[len(ticks) // 2], ticks[-1]
    for requested, end in [
        ([first, middle, last], middle),
        ([first], None),
        ([last, first, middle, last], None),
        (ticks, last),
    ]:
        actual = parsed.snapshots(ticks=requested, end_tick=end)
        selected = [t for t in requested if end is None or t <= end]
        assert_frame_equal(
            actual.sort(["tick", "steam_id", "hero_id"]),
            expected.filter(pl.col("tick").is_in(selected)),
            check_exact=True,
        )


def test_filtered_snapshots_match_full_field_seeks(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Check all fields, including inventories, ammo, and barriers on cold and warm reads."""
    monkeypatch.setenv("BOON_TICK_SEGMENTS", "4")
    parsed = Demo(str(_require_demo_fixture()), preload=False)
    datasets = ["player_ticks", "world_ticks"]
    ticks = [1000, 10000, 120001, 187554]
    # A window forces segment playback even for four ticks. Keep the direct
    # seeks as an independent reference that decodes all entity fields.
    cold = parsed.snapshots(datasets, ticks=ticks, start_tick=ticks[0])
    warm = parsed.snapshots(datasets, ticks=ticks, start_tick=ticks[0])
    reference = parsed.snapshots(datasets, ticks=ticks)
    for dataset in datasets:
        assert reference[dataset]["tick"].unique().sort().to_list() == ticks
        for result in (cold, warm):
            assert_frame_equal(result[dataset], reference[dataset], check_exact=True)


def test_spectating_player_keeps_hero_snapshot_and_position(
    demo: Demo, monkeypatch: pytest.MonkeyPatch
) -> None:
    # At 120001 hero 79's m_hPawn points at a CCitadelObserverPawn.
    # m_hHeroPawn still references the dead hero with its actual stats.
    tick = 120001
    players = demo.player_ticks.filter(pl.col("tick") == tick)
    assert players.height == players["steam_id"].n_unique() == 12
    hero = players.filter(pl.col("hero_id") == 79)
    assert hero.select(
        "is_alive", "lifestate", "health", "level", "gold_net_worth"
    ).rows() == [(False, 2, 0, 30, 31970)]
    monkeypatch.setenv("BOON_TICK_SEGMENTS", "4")
    # More than four ticks exercises the filtered position-only reader.
    positions = demo._player_positions(list(range(tick - 2, tick + 3)))
    assert_frame_equal(
        positions.filter(pl.col("tick") == tick).sort("hero_id"),
        players.select("tick", "hero_id", "x", "y").sort("hero_id"),
        check_exact=True,
    )


@pytest.mark.parametrize(("samples", "segments"), [(3, 1), (15, 1), (15, 4)])
def test_player_positions_match_snapshot_columns(
    demo: Demo, monkeypatch: pytest.MonkeyPatch, samples: int, segments: int
) -> None:
    full = demo.player_ticks.select("tick", "hero_id", "x", "y")
    available = full["tick"].unique().sort().to_list()
    ticks = available[:: max(1, len(available) // samples)][:samples]
    expected = full.filter(pl.col("tick").is_in(ticks))
    monkeypatch.setenv("BOON_TICK_SEGMENTS", str(segments))
    parsed = Demo(str(_require_demo_fixture()), preload=False)
    positions = parsed._player_positions(ticks)
    assert_frame_equal(demo._player_positions(ticks), expected, check_exact=True)
    assert_frame_equal(
        positions.sort(["tick", "hero_id"]),
        expected.sort(["tick", "hero_id"]),
        check_exact=True,
    )


@pytest.mark.parametrize("segments", [1, 4])
def test_bounded_snapshots_and_partial_cache_match_serial_rows(
    demo: Demo, monkeypatch: pytest.MonkeyPatch, segments: int
) -> None:
    monkeypatch.setenv("BOON_TICK_SEGMENTS", str(segments))
    parsed = Demo(str(_require_demo_fixture()), preload=False)
    names = ["player_ticks", "world_ticks"]
    start = 92130
    stop = start + 64
    window = pl.col("tick").is_between(start, stop)
    fresh = parsed.snapshots(names, start_tick=start, end_tick=stop)
    parsed.load("world_ticks")
    ticks = [stop, start, start, start + 1, start + 3, start + 20, start + 35, stop + 1]
    mixed = parsed.snapshots(names, ticks=ticks, start_tick=start, end_tick=stop)
    for name in names:
        expected = getattr(demo, name).filter(window)
        assert_frame_equal(fresh[name], expected, check_exact=True)
        assert_frame_equal(
            mixed[name], expected.filter(pl.col("tick").is_in(ticks)), check_exact=True
        )
    assert_frame_equal(
        parsed._player_positions(ticks),
        demo._player_positions(ticks),
        check_exact=True,
    )


def test_cached_snapshots_preserve_empty_schema_and_trooper_order(demo: Demo) -> None:
    for name in ["player_ticks", "world_ticks", "troopers"]:
        full = getattr(demo, name)
        empty = demo.snapshots(name, ticks=[100, 200], start_tick=300)
        assert_frame_equal(empty, full.head(0), check_exact=True)
        assert_frame_equal(
            demo.snapshots(name, start_tick=40930, end_tick=40970),
            full.filter(pl.col("tick").is_between(40930, 40970)),
            check_exact=True,
        )


def test_serial_world_and_match_metadata_match_independent_loads() -> None:
    parsed = Demo(str(_require_demo_fixture()), preload=False)
    parsed.load("objectives", "world_ticks")
    demo = Demo(str(_require_demo_fixture()), preload=False)
    assert_frame_equal(parsed.world_ticks, demo.world_ticks, check_exact=True)
    assert parsed.game_over_tick == demo.game_over_tick
    assert parsed.winning_team_num == demo.winning_team_num
    assert_frame_equal(parsed.banned_heroes, demo.banned_heroes, check_exact=True)
    assert_frame_equal(parsed.objectives, demo.objectives, check_exact=True)
    assert parsed.tick_to_seconds(120001) == demo.tick_to_seconds(120001)


def test_single_tick_matches_full_frame(demo: Demo) -> None:
    full = demo.player_ticks
    t = sorted(full["tick"].unique().to_list())[500]
    snap = demo.snapshots(ticks=t)
    assert isinstance(snap, pl.DataFrame)
    expected = full.filter(pl.col("tick") == t)
    assert snap.sort("hero_id").equals(expected.sort("hero_id"))


def test_window_matches_full_frame(demo: Demo) -> None:
    full = demo.player_ticks
    snap = demo.snapshots(start_tick=10000, end_tick=11000)
    assert isinstance(snap, pl.DataFrame)
    expected = full.filter((pl.col("tick") >= 10000) & (pl.col("tick") <= 11000))
    assert snap.sort(["tick", "hero_id"]).equals(expected.sort(["tick", "hero_id"]))


def test_stride_downsamples_to_subset(demo: Demo) -> None:
    full = demo.player_ticks
    snap = demo.snapshots(every=640)
    assert isinstance(snap, pl.DataFrame)
    assert 0 < snap.height < full.height
    # Every sampled row is a real row from the full frame.
    expected = full.filter(pl.col("tick").is_in(snap["tick"].unique().to_list()))
    assert snap.sort(["tick", "hero_id"]).equals(expected.sort(["tick", "hero_id"]))


@pytest.mark.parametrize(
    "events", [["kills"], ["kills", "damage"]], ids=["single-event", "event-union"]
)
def test_event_snapshots_use_only_selected_event_ticks(demo: Demo, events):
    selected = demo.snapshots(events=events)
    event_ticks = {tick for name in events for tick in getattr(demo, name)["tick"]}
    assert set(selected["tick"].unique()) <= event_ticks


def test_message_only_event_ticks_match_loaded_datasets(demo: Demo) -> None:
    events = [
        "kills",
        "damage",
        "flex_slots",
        "abilities",
        "item_purchases",
        "chat",
    ]
    direct_demo = Demo(str(_require_demo_fixture()), preload=False)
    direct = direct_demo.snapshots(events=events)
    assert isinstance(direct, pl.DataFrame)

    ticks = set()
    for name in events:
        ticks.update(getattr(demo, name)["tick"])
    expected = demo.player_ticks.filter(pl.col("tick").is_in(ticks))
    keys = ["tick", "hero_id"]
    assert direct.sort(keys).equals(expected.sort(keys))


def test_single_dataset_returns_frame(demo: Demo) -> None:
    out = demo.snapshots("world_ticks", every=640)
    assert isinstance(out, pl.DataFrame)


def test_multiple_datasets_return_dict(demo: Demo) -> None:
    out = demo.snapshots(["player_ticks", "world_ticks", "troopers"], every=640)
    assert isinstance(out, dict)
    assert set(out.keys()) == {"player_ticks", "world_ticks", "troopers"}


@pytest.mark.parametrize(
    "options",
    [
        {},
        {"every": 64, "seconds": 1.0},
        {"datasets": "not_a_dataset", "every": 64},
        {"every": 0},
    ],
    ids=["no-selector", "conflicting-strides", "unknown-dataset", "zero-stride"],
)
def test_invalid_snapshot_query_is_rejected(demo: Demo, options):
    with pytest.raises(ValueError):
        demo.snapshots(**options)


@pytest.mark.parametrize("cached", [False, True], ids=["unloaded", "cached"])
@pytest.mark.parametrize("dataset", ["not_a_dataset", "healing", "barriers"])
def test_event_selection_rejects_unknown_names_consistently(
    demo: Demo, cached: bool, dataset: str
) -> None:
    parsed = demo if cached else Demo(str(_require_demo_fixture()), preload=False)
    with pytest.raises(ValueError, match="Unknown dataset"):
        parsed.snapshots(events=["kills", dataset])


def test_duplicate_snapshot_names_preserve_return_shape(demo: Demo) -> None:
    expected = demo.snapshots("world_ticks", ticks=1000)
    assert isinstance(expected, pl.DataFrame)
    repeated = demo.snapshots(["world_ticks", "world_ticks"], ticks=1000)
    assert isinstance(repeated, dict)
    assert list(repeated) == ["world_ticks"]
    assert repeated["world_ticks"].equals(expected)


def test_snapshots_release_gil() -> None:
    parsed = Demo(str(_require_demo_fixture()), preload=False)
    ready = threading.Event()
    stop = threading.Event()
    progress = [0]

    def worker() -> None:
        ready.set()
        while not stop.wait(0.001):
            progress[0] += 1

    thread = threading.Thread(target=worker)
    thread.start()
    try:
        assert ready.wait(timeout=5)
        before = progress[0]
        parsed.snapshots(
            ["player_ticks", "world_ticks", "troopers"],
            every=640,
        )
        after = progress[0]
    finally:
        stop.set()
        thread.join(timeout=5)

    assert not thread.is_alive()
    assert after > before
