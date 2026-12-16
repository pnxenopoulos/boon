"""Validation for the portable replay GLM format used by deadlock-win-prob."""

import math
from pathlib import Path

from boon import data

EXTRA_FEATURES = frozenset(
    {
        "zipline_control",
        "guardian_standing",
        "mid_boss_captures",
        "rejuvenators",
        "bridge_buffs",
        "urn_returns",
        "permanent_buff_gains",
    }
)
_BASE = {
    "mean_level",
    "team_health_fraction",
    "patron_remaining_bars",
    "walker_standing",
    "walker_health_fraction",
    "barracks_standing",
    "barracks_health_fraction",
    "shrine_standing",
    "shrine_health_fraction",
}


class ModelError(ValueError):
    """A model identifier, release, download or local installation is invalid."""


def _number(value: object) -> bool:
    return (
        isinstance(value, (float, int))
        and not isinstance(value, bool)
        and math.isfinite(value)
    )


def read_glm(path: Path) -> dict:
    """Require supported inputs before Boon reads any replay data."""
    try:
        if not path.is_file():
            raise ModelError(f"expected a local GLM JSON file: {path}")
        params = data._local_json(path)
        if not isinstance(params, dict) or type(params.get("varying")) is not bool:
            raise ModelError("expected a replay GLM with a boolean varying field")
        weights = params.get("coefficients")
        heroes = params.get("hero_weights")
        if not _number(params.get("intercept")) or not isinstance(weights, dict):
            raise ModelError("invalid GLM intercept or coefficients")
        if not isinstance(heroes, dict) or any(
            not key.isdecimal() or not _number(value) for key, value in heroes.items()
        ):
            raise ModelError("invalid GLM hero weights")
        clock = {"net_worth_10k", "living_heroes"}
        if params["varying"]:
            clock = {f"{name}_{phase}" for name in clock for phase in ("early", "late")}
        required = _BASE | clock
        if missing := required - weights.keys():
            raise ModelError(f"missing GLM coefficients: {sorted(missing)}")
        if unknown := weights.keys() - required - EXTRA_FEATURES:
            raise ModelError(f"unsupported GLM coefficients: {sorted(unknown)}")
        if any(not _number(v) or v < 0 for v in weights.values()):
            raise ModelError("GLM coefficients must be finite and nonnegative")
        return params
    except ModelError:
        raise
    except (data.DataError, OSError, ValueError, OverflowError) as exc:
        raise ModelError(f"could not read GLM {path}: {exc}") from exc
