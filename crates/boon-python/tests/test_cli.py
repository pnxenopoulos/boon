"""Tests for the Boon Typer CLI (``boon.cli``).

Commands that need a demo skip when no ``.dem`` fixture is present (fixtures are
gitignored), matching the rest of the suite. ``--version`` and ``datasets`` need
no demo and always run.
"""

import json

import pytest
from boon.cli import app
from conftest import _require_demo_fixture
from typer.testing import CliRunner

runner = CliRunner()


def test_version() -> None:
    result = runner.invoke(app, ["--version"])
    assert result.exit_code == 0
    assert "boon" in result.stdout


def test_no_args_shows_help() -> None:
    result = runner.invoke(app, [])
    # Typer/Click prints usage and exits 2 when no subcommand is given.
    assert result.exit_code == 2
    assert "Usage" in result.output


def test_datasets_lists_kills() -> None:
    result = runner.invoke(app, ["datasets"])
    assert result.exit_code == 0
    assert "kills" in result.stdout
    assert "healing" not in result.stdout
    assert "barriers" not in result.stdout


def test_info() -> None:
    result = runner.invoke(app, ["info", str(_require_demo_fixture())])
    assert result.exit_code == 0
    assert "match_id" in result.stdout


def test_lane_stats_json() -> None:
    result = runner.invoke(
        app,
        ["stats", str(_require_demo_fixture()), "-m", "lane-pairs", "--end-seconds", "400", "--json"],
    )
    assert result.exit_code == 0, result.output
    pairs = json.loads(result.stdout)
    assert len(pairs) == 6
    assert all(pair["snapshot_times_s"] == [360, 360] for pair in pairs)


def test_info_json() -> None:
    result = runner.invoke(app, ["info", str(_require_demo_fixture()), "--json"])
    assert result.exit_code == 0
    data = json.loads(result.stdout)
    assert "match_id" in data and "map_name" in data


def test_players() -> None:
    result = runner.invoke(app, ["players", str(_require_demo_fixture())])
    assert result.exit_code == 0
    assert "hero" in result.stdout


def test_show_dataset() -> None:
    result = runner.invoke(
        app, ["show", str(_require_demo_fixture()), "kills", "--limit", "5"]
    )
    assert result.exit_code == 0
    assert "cols" in result.output


@pytest.mark.parametrize("dataset", ["not_a_dataset", "healing", "barriers"])
def test_show_unknown_dataset(dataset: str) -> None:
    result = runner.invoke(app, ["show", str(_require_demo_fixture()), dataset])
    assert result.exit_code == 1


def test_verify() -> None:
    result = runner.invoke(app, ["verify", str(_require_demo_fixture())])
    assert result.exit_code == 0


def test_missing_file() -> None:
    result = runner.invoke(app, ["info", "does_not_exist.dem"])
    assert result.exit_code != 0


@pytest.mark.parametrize("part", ["healing", "all"])
def test_summary_healing_json(part: str) -> None:
    result = runner.invoke(
        app, ["summary", str(_require_demo_fixture()), "--part", part, "--json"]
    )
    assert result.exit_code == 0, result.output
    frames = json.loads(result.stdout)
    assert "healing" in frames
    assert all(row["stat_type"] in {"healing", "regen"} for row in frames["healing"])
    assert all(row["amount"] >= 0 for row in frames["healing"])
    assert all("total" in row for row in frames["healing"])


def test_summary_gold_sources_json() -> None:
    result = runner.invoke(
        app,
        ["summary", str(_require_demo_fixture()), "--part", "gold_sources", "--json"],
    )
    assert result.exit_code == 0, result.output
    sources = json.loads(result.stdout)["gold_sources"]
    assert sources
    assert {"snapshot_time_s", "steam_id", "source_id", "gold", "gold_orbs"} <= sources[
        0
    ].keys()
