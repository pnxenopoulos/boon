"""Snapshot queries must agree with continuous replay across keyframes."""

from pathlib import Path

import polars as pl
import pytest
from boon import Demo
from conftest import _require_demo_fixture
from polars.testing import assert_frame_equal

SNAPSHOT_DATASETS = ["player_ticks", "world_ticks", "troopers"]


def test_trooper_omitted_from_keyframe_is_still_alive(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    name = "147198494.dem"
    path = Path(__file__).parent / "fixtures" / name
    if not path.is_file():
        path = Path(__file__).resolve().parents[3] / name
    if not path.is_file():
        pytest.skip(f"requires {name}")
    monkeypatch.setenv("BOON_TICK_SEGMENTS", "4")
    frame = Demo(str(path), preload=False).snapshots("troopers", ticks=69361)
    assert frame.filter(pl.col("entity_id") == 2811)["trooper_type"].to_list() == [
        "trooper_boss"
    ]


@pytest.fixture(scope="module")
def serial_frames(demo: Demo) -> dict[str, pl.DataFrame]:
    """Reuse the session's serial reference; parallel checks use fresh parsers."""
    return {name: getattr(demo, name) for name in (*SNAPSHOT_DATASETS, "kills")}


@pytest.mark.parametrize("dataset", SNAPSHOT_DATASETS)
def test_parallel_matches_serial(
    dataset: str,
    serial_frames: dict[str, pl.DataFrame],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    demo_path = str(_require_demo_fixture())
    serial = serial_frames[dataset]

    monkeypatch.setenv("BOON_TICK_SEGMENTS", "4")
    parallel = getattr(Demo(demo_path, preload=False), dataset)

    assert_frame_equal(serial, parallel, check_exact=True)


@pytest.fixture(scope="module")
def mixed_frames(name_catalog_cache) -> dict[str, pl.DataFrame]:
    with pytest.MonkeyPatch.context() as patch:
        patch.setenv("BOON_TICK_SEGMENTS", "4")
        patch.setenv("BOON_DATA_DIR", str(name_catalog_cache))
        parsed = Demo(str(_require_demo_fixture()), preload=False)
        parsed.load(*SNAPSHOT_DATASETS, "kills")
    return {name: getattr(parsed, name) for name in (*SNAPSHOT_DATASETS, "kills")}


@pytest.mark.parametrize("dataset", [*SNAPSHOT_DATASETS, "kills"])
def test_mixed_load_matches_serial(serial_frames, mixed_frames, dataset):
    assert_frame_equal(serial_frames[dataset], mixed_frames[dataset], check_exact=True)
