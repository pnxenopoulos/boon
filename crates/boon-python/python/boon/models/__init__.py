"""Discover and cache versioned deadlock-win-prob releases.

The default and legacy GLMs ship with Boon. Only explicit discovery and a
cache miss for a requested model need the network.
"""

from __future__ import annotations

import json
import re
import shutil
import tempfile
from functools import cache
from http.client import HTTPException
from pathlib import Path
from typing import Any
from urllib.error import HTTPError

from boon import data
from boon.models._glm import ModelError as ModelError
from boon.models._glm import read_glm

__all__ = ["DEFAULT_MODEL", "ModelError", "available", "get", "installed", "remove"]

DEFAULT_MODEL = "model/glm-win-all/v0.1"
_BUNDLED = {
    DEFAULT_MODEL: "glm-win-all-v0.1.json",
    "model/glm-win/1.0": "glm-win-1.0.json",
}
_REPO = "pnxenopoulos/deadlock-win-prob"
_API = f"https://api.github.com/repos/{_REPO}/releases"
_DOWNLOAD = f"https://github.com/{_REPO}/releases/download"
# Only download known inference assets. The first file is the primary artifact.
_FILES = {
    "glm": ("model.json", "metrics.json"),
    "graph": ("model.pt", "model.onnx", "encoder.json"),
    "kumo": ("context.parquet",),
}
_RECEIPT = ".install.json"
_GLM_ONLY = "Boon scores GLMs only. Download other bundles with 'boon models get'."


def _tag(model: str) -> str:
    """Expand shorthand and check that the tag is safe in URLs and cache paths."""
    if (
        not isinstance(model, str)
        or "/" not in model
        or any(
            not re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.+-]*", part)
            or part.endswith(".")
            for part in model.split("/")
        )
    ):
        raise ModelError(f"Invalid model {model!r}. Use a tag from 'boon models list'.")
    if model in ("model/glm-win/v1.0", "glm-win/v1.0"):
        return "model/glm-win/1.0"
    if model.startswith("model/"):
        return model
    # Retain the optional v in shorthand for named releases.
    series, version = model.rsplit("/", 1)
    if "-win-" in series and re.fullmatch(r"[0-9]+\.[0-9]+", version):
        version = "v" + version
    return f"model/{series}/{version}"


def _family(names: set[str]) -> str:
    """Identify the format from the files, independently of the release name."""
    matches = [family for family, files in _FILES.items() if files[0] in names]
    if len(matches) != 1:
        raise ModelError("expected one supported model artifact in the release")
    return matches[0]


def _root() -> Path:
    return data.BOON_DATA_DIR / "models"


def _directory(tag: str) -> Path:
    relative = tag.removeprefix("model/")
    path = _root() / relative
    base = data.BOON_DATA_DIR.resolve()
    if path.resolve() != base / "models" / relative:
        raise ModelError(f"refusing a redirected model cache: {path}")
    return path


def _github(endpoint: str) -> Any:
    try:
        with data._request(_API + endpoint) as response:
            raw = response.read(data._MAX_METADATA_BYTES + 1)
        if len(raw) > data._MAX_METADATA_BYTES:
            raise ModelError("GitHub release metadata exceeds the size limit")
        return json.loads(raw)
    except HTTPError as exc:
        if exc.code == 404:
            raise ModelError(
                "model release not found. Check 'boon models list'."
            ) from exc
        raise ModelError(f"could not read GitHub releases: {exc}") from exc
    except (OSError, HTTPException, json.JSONDecodeError, UnicodeError) as exc:
        raise ModelError(f"could not read GitHub releases: {exc}") from exc


def _release_tag(release: object) -> str | None:
    if not isinstance(release, dict) or release.get("draft"):
        return None
    tag = release.get("tag_name")
    return (
        tag
        if isinstance(tag, str) and tag.startswith("model/") and tag != "model/"
        else None
    )


def available() -> list[str]:
    """List all published tags starting with ``model/``, newest first."""
    tags = []
    page = 1
    while True:
        batch = _github("?per_page=100" + (f"&page={page}" if page > 1 else ""))
        if not isinstance(batch, list):
            raise ModelError("expected a list of GitHub releases")
        tags.extend(tag for item in batch if (tag := _release_tag(item)))
        if len(batch) < 100:
            return tags
        page += 1


def _assets(tag: str) -> dict[str, dict]:
    release = _github(f"/tags/{tag}")
    if _release_tag(release) != tag or not isinstance(release.get("assets"), list):
        raise ModelError(f"unexpected release metadata for {tag}")
    family = _family(
        {
            a["name"]
            for a in release["assets"]
            if isinstance(a, dict) and isinstance(a.get("name"), str)
        }
    )
    assets = {}
    for name in ("manifest.json", *_FILES[family]):
        matches = [
            a
            for a in release["assets"]
            if isinstance(a, dict) and a.get("name") == name
        ]
        if len(matches) != 1:
            raise ModelError(f"expected one {name} in {tag}")
        asset = matches[0]
        digest = asset.get("digest")
        if not isinstance(digest, str) or not digest.startswith("sha256:"):
            raise ModelError(f"missing GitHub SHA-256 for {name}")
        metadata = {"bytes": asset.get("size"), "sha256": digest[7:]}
        data._fingerprint(metadata)
        assets[name] = metadata
    return assets


def _verify(directory: Path, tag: str) -> Path:
    """Check cached bytes against GitHub metadata and the training manifest."""
    receipt = data._local_json(directory / _RECEIPT)
    if not isinstance(receipt, dict):
        raise ModelError("invalid model receipt")
    family = _family(set(receipt))
    names = _FILES[family]
    if receipt.keys() != {"manifest.json", *names}:
        raise ModelError("invalid model receipt")
    for name, metadata in receipt.items():
        data._fingerprint(metadata)
        data._check_file(directory / name, metadata)
    manifest = data._local_json(directory / "manifest.json")
    if (
        not isinstance(manifest, dict)
        or manifest.get("model_version") != tag
        or manifest.get("format_version") != 1
        or not isinstance(manifest.get("sha256"), dict)
    ):
        raise ModelError(f"unexpected model manifest for {tag}")
    for name in names:
        if manifest["sha256"].get(name) != receipt[name]["sha256"]:
            raise ModelError(f"manifest checksum mismatch for {name}")
    if family == "glm":
        dataset = manifest.get("dataset")
        if (
            manifest.get("target") != "archmother_win"
            or not isinstance(dataset, dict)
            or dataset.get("source") != "replay_snapshots"
        ):
            raise ModelError("expected a replay-trained Archmother GLM")
        read_glm(directory / "model.json")
    elif family == "graph" and manifest.get("checkpoint") != "model.pt":
        raise ModelError("invalid graph checkpoint manifest")
    elif family == "kumo" and manifest.get("architecture") != "KumoTabular small":
        raise ModelError("invalid Kumo manifest")
    return directory / names[0]


def _cached(directory: Path, tag: str) -> Path:
    try:
        return _verify(directory, tag)
    except (OSError, ValueError, data.DataError) as exc:
        raise ModelError(
            f"invalid cache for {tag}. Run 'boon models get {tag} --force'. {exc}"
        ) from exc


def installed() -> list[str]:
    """List bundled and verified cached models without contacting GitHub."""
    tags = list(_BUNDLED)
    try:
        root = _root()
        if root.is_symlink() or not root.is_dir():
            return tags
        for receipt in root.rglob(_RECEIPT):
            tag = "model/" + receipt.parent.relative_to(root).as_posix()
            try:
                if _tag(tag) == tag and tag not in _BUNDLED:
                    _cached(_directory(tag), tag)
                    tags.append(tag)
            except ModelError:
                continue
    except OSError as exc:
        raise ModelError(f"could not list the model cache: {exc}") from exc
    return sorted(tags)


def _check_owned(directory: Path) -> None:
    """Never replace or remove another program's directory."""
    files = list(directory.iterdir())
    names = {p.name for p in files}
    if (
        _RECEIPT not in names
        or any(p.is_symlink() or not p.is_file() for p in files)
        or not any(
            names <= {_RECEIPT, "manifest.json", *allowed}
            for allowed in _FILES.values()
        )
    ):
        raise ModelError(
            f"refusing to replace or remove unfamiliar files at {directory}"
        )


def get(model: str, *, force: bool = False) -> Path:
    """Return the primary model file. Download and verify on a cache miss.

    Accepts a release tag or shorthand such as ``glm-win-oracle/v1.0``.
    The parent directory of a downloaded file contains the release manifest
    and supporting model files. Bundled models always return their packaged JSON.
    """
    return _get(_tag(model), force=force)


def _get(tag: str, *, force: bool = False, scoring: bool = False) -> Path:
    if tag in _BUNDLED:
        return Path(__file__).parent / _BUNDLED[tag]
    try:
        destination = _directory(tag)
        if destination.exists() and not force:
            return _cached(destination, tag)
        assets = _assets(tag)
        if scoring and "model.json" not in assets:
            raise ModelError(_GLM_ONLY)
        destination.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(
            dir=destination.parent, prefix=".download-"
        ) as temp:
            stage = Path(temp) / "release"
            stage.mkdir()
            for name, metadata in assets.items():
                data._download(f"{_DOWNLOAD}/{tag}/{name}", stage / name, metadata)
            (stage / _RECEIPT).write_text(json.dumps(assets), encoding="utf-8")
            primary = _verify(stage, tag)
            backup = Path(temp) / "previous"
            if destination.exists():
                if not force:
                    return _cached(destination, tag)
                _check_owned(destination)
                destination.rename(backup)
            try:
                stage.rename(destination)
            except BaseException:
                if backup.exists():
                    backup.rename(destination)
                raise
        return destination / primary.name
    except (
        OSError,
        HTTPException,
        data.DataError,
        json.JSONDecodeError,
        UnicodeError,
    ) as exc:
        raise ModelError(f"could not install {tag}: {exc}") from exc


def remove(model: str) -> Path:
    """Remove a downloaded model offline. Packaged models cannot be removed."""
    tag = _tag(model)
    if tag in _BUNDLED:
        raise ModelError(f"{tag} is bundled with Boon")
    try:
        directory = _directory(tag)
        if not directory.is_dir():
            raise ModelError(f"{tag} is not installed")
        _check_owned(directory)
        shutil.rmtree(directory)
        return directory
    except OSError as exc:
        raise ModelError(f"could not remove {tag}: {exc}") from exc


@cache
def _bundled_parameters(tag: str) -> dict:
    # Only package resources are immutable. Refreshes and local edits must
    # take effect even if a replay was already scored in the same process.
    return read_glm(get(tag))


def _parameters(model: str | Path) -> dict:
    """Resolve a local JSON file or fetch a supported replay GLM by tag."""
    if isinstance(model, Path) or (isinstance(model, str) and model.endswith(".json")):
        return read_glm(Path(model).expanduser())
    tag = _tag(model)
    if tag in _BUNDLED:
        return _bundled_parameters(tag)
    path = _get(tag, scoring=True)
    if path.name != "model.json":
        raise ModelError(_GLM_ONLY)
    return read_glm(path)
