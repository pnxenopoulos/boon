"""Offline coverage for model releases, verified installation and GLM scoring."""

import hashlib
import io
import json
import shutil
from pathlib import Path
from urllib.error import HTTPError

import pytest
from boon import data, models
from boon.cli import app
from polars.testing import assert_frame_equal
from test_win_prob import Replay
from typer.testing import CliRunner

TAG = "model/glm-win-oracle/v1.0"
SHORT = "glm-win-oracle/v1.0"
API = "https://api.github.com/repos/pnxenopoulos/deadlock-win-prob/releases"
DOWNLOAD = "https://github.com/pnxenopoulos/deadlock-win-prob/releases/download"


def encoded(value):
    return json.dumps(value).encode()


def publish(files, tag=TAG, *, manifest_changes=None, params=None):
    """Build release metadata and checksums independently of the Boon loader."""
    if tag.startswith("model/graph-"):
        assets = {
            "model.pt": b"checkpoint",
            "model.onnx": b"graph",
            "encoder.json": b"{}",
        }
        info = {"checkpoint": "model.pt"}
    elif tag.startswith("model/kumo-"):
        assets = {"context.parquet": b"training context"}
        info = {"architecture": "KumoTabular small"}
    else:
        if params is None:
            params = json.loads(models.get(models.DEFAULT_MODEL).read_bytes())
            params["intercept"] = 1.0
        assets = {"model.json": encoded(params), "metrics.json": b"{}"}
        info = {"target": "archmother_win", "dataset": {"source": "replay_snapshots"}}
    manifest = {
        "format_version": 1,
        "model_version": tag,
        "sha256": {
            name: hashlib.sha256(raw).hexdigest() for name, raw in assets.items()
        },
        **info,
        **(manifest_changes or {}),
    }
    assets["manifest.json"] = encoded(manifest)
    release = {"tag_name": tag, "draft": False, "assets": []}
    for name, raw in assets.items():
        files[f"{DOWNLOAD}/{tag}/{name}"] = raw
        release["assets"].append(
            {
                "name": name,
                "size": len(raw),
                "digest": "sha256:" + hashlib.sha256(raw).hexdigest(),
                "browser_download_url": "https://invalid.example/unused",
            }
        )
    files[f"{API}/tags/{tag}"] = encoded(release)
    return release


@pytest.fixture
def upstream(tmp_path, monkeypatch, name_catalog_cache):
    # The expanded GLM uses game catalogs independently of the model cache.
    shutil.copytree(name_catalog_cache, tmp_path, dirs_exist_ok=True)
    monkeypatch.setattr(data, "BOON_DATA_DIR", tmp_path)
    responses = {}
    release = publish(responses)
    responses[API + "?per_page=100"] = encoded(
        [release, {"tag_name": models.DEFAULT_MODEL}]
    )

    def request(url):
        return io.BytesIO(responses[url])

    monkeypatch.setattr(data, "_request", request)
    return responses


def test_discovery_uses_only_the_model_prefix_for_published_tags(upstream):
    page = [
        {"tag_name": TAG},
        {"tag_name": "model/glm-win-early/v1.0", "draft": True},
        {"tag_name": "model/kumo-win/v1.2.0"},
        {"tag_name": "model/kumo-win/v1.1.0"},
        {"tag_name": "model/experiment"},
        {"tag_name": "model/other/series/nightly"},
        {"tag_name": "model/"},
        {"tag_name": "model-40628470086-1"},
        {"tag_name": SHORT},
        {"tag_name": "other/v1.0"},
    ]
    upstream[API + "?per_page=100"] = encoded(page + [{}] * (100 - len(page)))
    upstream[API + "?per_page=100&page=2"] = encoded(
        [{"tag_name": "model/graph-win/2.0"}]
    )
    expected = [
        TAG,
        "model/kumo-win/v1.2.0",
        "model/kumo-win/v1.1.0",
        "model/experiment",
        "model/other/series/nightly",
        "model/graph-win/2.0",
    ]
    assert models.available() == expected
    result = CliRunner().invoke(app, ["models", "list", "--json"])
    assert result.exit_code == 0
    assert json.loads(result.stdout) == expected


@pytest.mark.parametrize("tag", ["model/experiment", "model/other/series/nightly"])
def test_release_format_is_independent_of_tag(upstream, tag):
    publish(upstream, tag)
    path = models.get(tag)
    assert path.name == "model.json"
    upstream.clear()
    assert tag in models.installed()
    assert_frame_equal(
        Replay().win_probability(model=tag), Replay().win_probability(model=path)
    )
    assert models.remove(tag) == path.parent
    assert tag not in models.installed()


def test_bundled_models_need_no_network_or_cache(tmp_path, monkeypatch):
    monkeypatch.setattr(data, "BOON_DATA_DIR", tmp_path)
    assert models.get("glm-win-all/0.1") == models.get(models.DEFAULT_MODEL)
    assert models.get("glm-win/v1.0") == models.get("model/glm-win/1.0")
    assert models.installed() == [models.DEFAULT_MODEL, "model/glm-win/1.0"]
    assert models.get(models.DEFAULT_MODEL, force=True).is_file()
    with pytest.raises(models.ModelError, match="bundled"):
        models.remove("glm-win-all/v0.1")
    assert not list(tmp_path.iterdir())


def test_first_score_fetches_then_reuses_verified_release_offline(upstream, tmp_path):
    demo = Replay()
    frame = demo.win_probability(model=SHORT)
    assert frame["archmother_win_probability"][0] == pytest.approx(0.7310585786300049)
    assert demo.win_probability()["archmother_win_probability"][0] == 0.5
    upstream.clear()
    assert TAG in models.installed()
    path = models.get(TAG)
    assert path == tmp_path / "models" / "glm-win-oracle" / "v1.0" / "model.json"
    for ref in (TAG, "glm-win-oracle/1.0", path, str(path)):
        assert_frame_equal(demo.win_probability(model=ref), frame)
    assert models.remove(SHORT) == path.parent
    assert not path.exists() and TAG not in models.installed()


def test_plot_uses_downloaded_model(upstream):
    import matplotlib.pyplot as plt
    from boon import plot

    fig, ax = plot.win_probability(Replay(), model=TAG)
    try:
        assert ax.lines[-1].get_ydata()[0] == pytest.approx(0.7310585786300049)
    finally:
        plt.close(fig)


@pytest.mark.parametrize("name", ["model.json", "metrics.json", "manifest.json"])
def test_corrupt_cache_needs_force(upstream, name):
    path = models.get(TAG)
    other = path.with_name(name)
    raw = other.read_bytes()
    other.write_bytes(b"!" * len(raw))
    assert TAG not in models.installed()
    with pytest.raises(models.ModelError, match="--force"):
        models.get(SHORT)
    assert models.get(TAG, force=True) == path
    assert other.read_bytes() == raw


def test_failed_refresh_keeps_previous_release(upstream):
    path = models.get(TAG)
    url = f"{DOWNLOAD}/{TAG}/model.json"
    upstream[url] = b"x" * len(upstream[url])
    with pytest.raises(models.ModelError, match="checksum"):
        models.get(TAG, force=True)
    assert models.get(TAG) == path
    assert not list(path.parent.parent.glob(".download-*"))


def test_refresh_changes_scores_in_the_same_process(upstream):
    demo = Replay()
    old = demo.win_probability(model=TAG)
    params = json.loads(models.get(TAG).read_bytes())
    params["intercept"] = -1
    publish(upstream, params=params)
    assert_frame_equal(demo.win_probability(model=TAG), old)
    models.get(SHORT, force=True)
    assert demo.win_probability(model=TAG)["archmother_win_probability"][0] < 0.5


def test_missing_github_digest_is_rejected_before_downloading(upstream):
    url = f"{API}/tags/{TAG}"
    release = json.loads(upstream[url])
    release["assets"][0]["digest"] = None
    upstream.clear()
    upstream[url] = encoded(release)
    with pytest.raises(models.ModelError, match="SHA-256"):
        models.get(TAG)


def test_redirected_model_cache_is_rejected(upstream, tmp_path):
    target = tmp_path / "unrelated"
    target.mkdir()
    try:
        (tmp_path / "models").symlink_to(target, target_is_directory=True)
    except OSError:
        pytest.skip("symlinks unavailable on this platform")
    for operation in (models.get, models.remove):
        with pytest.raises(models.ModelError, match="redirected"):
            operation(TAG)
    assert not list(target.iterdir())


@pytest.mark.parametrize(
    "changes",
    [
        {"model_version": "model/glm-win-other/v1.0"},
        {"target": "wrong_side"},
        {"dataset": {"source": "events"}},
        {"format_version": 42},
        {"sha256": {"model.json": "0" * 64}},
    ],
)
def test_invalid_manifest_never_installed(upstream, changes):
    publish(upstream, manifest_changes=changes)
    with pytest.raises(models.ModelError):
        models.get(TAG)
    assert TAG not in models.installed()


def test_invalid_model_bytes_never_installed(upstream):
    params = json.loads(models.get(models.DEFAULT_MODEL).read_bytes())
    params["coefficients"]["future_feature"] = 1
    publish(upstream, params=params)
    with pytest.raises(models.ModelError, match="future_feature"):
        models.get(TAG)
    assert TAG not in models.installed()


def test_local_model_without_clock_or_all_bonus_fields(tmp_path):
    params = json.loads(models.get(models.DEFAULT_MODEL).read_bytes())
    params["varying"] = False
    weights = params["coefficients"]
    for name in ("living_heroes", "net_worth_10k"):
        weights[name] = weights.pop(name + "_early")
        del weights[name + "_late"]
    del weights["urn_returns"]
    path = tmp_path / "custom.json"
    path.write_bytes(encoded(params))
    assert_frame_equal(Replay().win_probability(model=path), Replay().win_probability())
    params["intercept"] = float("nan")
    path.write_bytes(encoded(params))
    with pytest.raises(models.ModelError, match="intercept"):
        Replay().win_probability(model=path)


@pytest.mark.parametrize(
    "tag",
    [
        "../glm-win/1.0",
        "model/glm-win/../../1.0",
        "model-1234-1",
        "model/",
        "model/../v1.0",
        "https://example.org/model",
        "glm-win-foo/v1.0?x",
        "glm-win//2.0",
    ],
)
def test_rejects_invalid_tags_before_network_access(tag):
    for operation in (models.get, models.remove):
        with pytest.raises(models.ModelError, match="Invalid model"):
            operation(tag)


def test_unknown_release(monkeypatch):
    def missing(url):
        raise HTTPError(url, 404, "not found", {}, None)

    monkeypatch.setattr(data, "_request", missing)
    with pytest.raises(models.ModelError, match="not found"):
        Replay().win_probability(model="model/glm-win/9.0")


@pytest.mark.parametrize(
    "tag, name",
    [
        ("model/kumo-win/v1.2.0", "context.parquet"),
        ("model/kumo-win/v1.1.0", "context.parquet"),
        ("model/kumo-win-new/v2.0", "context.parquet"),
        ("model/graph-win/2.0", "model.pt"),
    ],
)
def test_non_glm_bundles_are_download_only(upstream, tag, name):
    publish(upstream, tag)
    with pytest.raises(models.ModelError, match="scores GLMs only"):
        Replay().win_probability(model=tag)
    assert tag not in models.installed()
    assert models.get(tag).name == name
    assert tag in models.installed()
    with pytest.raises(models.ModelError, match="scores GLMs only"):
        Replay().win_probability(model=tag)


def test_preserves_unrelated_files_on_remove_and_refresh(upstream):
    note = models.get(TAG).with_name("notes.txt")
    note.write_text("local notes")
    with pytest.raises(models.ModelError, match="unfamiliar"):
        models.remove(TAG)
    with pytest.raises(models.ModelError, match="unfamiliar"):
        models.get(TAG, force=True)
    assert note.read_text() == "local notes"


def test_cli_model_management(upstream):
    def run(*args):
        result = CliRunner().invoke(app, ["models", *args, "--json"])
        assert result.exit_code == 0, result.output
        return json.loads(result.stdout)

    assert run("list") == [TAG, models.DEFAULT_MODEL]
    downloaded = run("get", SHORT)
    assert Path(downloaded["path"]).is_file()
    assert downloaded["model"] == TAG
    upstream.clear()
    assert TAG in run("installed")
    assert run("remove", TAG)["removed"]
    assert TAG not in run("installed")
    failure = CliRunner().invoke(app, ["models", "remove", models.DEFAULT_MODEL])
    assert failure.exit_code == 1
    assert "bundled" in failure.output
