"""A cold load can share workers across three independent replay readers."""

from boon import Demo
from polars.testing import assert_frame_equal


def test_mixed_history_and_snapshots_match_serial(demo, monkeypatch):
    monkeypatch.setenv("BOON_TICK_SEGMENTS", "4")
    mixed = Demo(str(demo.path), preload=False)
    # Keep the same modifier sources as the serial fixture, but omit ability_ticks.
    # Ability uses and modifier lifetimes must share one field selection.
    names = (
        "player_ticks",
        "world_ticks",
        "troopers",
        "zipline_changes",
        "active_modifiers",
        "ability_usages",
        "urn",
        "rift",
    )
    mixed.load(*names)
    for name in (*names, "zipline_nodes"):
        assert_frame_equal(getattr(mixed, name), getattr(demo, name), check_exact=True)
