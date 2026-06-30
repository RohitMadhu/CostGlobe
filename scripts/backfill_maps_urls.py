#!/usr/bin/env python3

from __future__ import annotations

import argparse
import json
import os
import random
import re
import subprocess
import sys
import time
from pathlib import Path
from typing import Any


ROOT_DIR = Path(__file__).resolve().parents[1]

DIRECT_MAPS_RE = re.compile(
    r"(?:google\.com|maps\.google\.com)/(?:maps/place|maps/preview/place)|(?:google\.com|maps\.google\.com)/(?:maps)?\?cid=",
    re.IGNORECASE,
)
MAPS_AT_RE = re.compile(r"@(-?\d+(?:\.\d+)?),(-?\d+(?:\.\d+)?)")
MAPS_BANG_RE = re.compile(r"!3d(-?\d+(?:\.\d+)?)!4d(-?\d+(?:\.\d+)?)")

COUNTRY_LABELS = {
    "AU": "Australia",
    "CA": "Canada",
    "CN": "China",
    "ES": "Spain",
    "FR": "France",
    "GB": "United Kingdom",
    "IS": "Iceland",
    "JP": "Japan",
    "KR": "South Korea",
    "MX": "Mexico",
    "NZ": "New Zealand",
    "SE": "Sweden",
    "TW": "Taiwan",
    "US": "United States",
}


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Backfill direct Google Maps place/CID URLs in a Costco store registry."
    )
    parser.add_argument("--input", required=True, help="Input registry JSON.")
    parser.add_argument("--output", required=True, help="Output registry JSON.")
    parser.add_argument(
        "--failures-output",
        help="Optional JSONL failure log. Defaults to <output>.failures.jsonl.",
    )
    parser.add_argument("--country", action="append", help="Limit to country code. Repeatable.")
    parser.add_argument("--region", action="append", help="Limit to region/state code. Repeatable.")
    parser.add_argument("--store-id", action="append", help="Limit to a specific store id. Repeatable.")
    parser.add_argument("--limit", type=int, help="Maximum stores to attempt in this run.")
    parser.add_argument(
        "--overwrite",
        action="store_true",
        help="Re-resolve stores that already have a direct place/CID URL.",
    )
    parser.add_argument(
        "--min-delay-seconds",
        type=float,
        default=float(os.environ.get("COSTCO_GLOBE_BACKFILL_MIN_DELAY_SECONDS", "15")),
        help="Minimum delay between lookups.",
    )
    parser.add_argument(
        "--max-delay-seconds",
        type=float,
        default=float(os.environ.get("COSTCO_GLOBE_BACKFILL_MAX_DELAY_SECONDS", "30")),
        help="Maximum delay between lookups.",
    )
    parser.add_argument(
        "--node-bin",
        default=os.environ.get("CROWDLENS_NODE_BIN", "node"),
        help="Node executable for CrowdLens.",
    )
    parser.add_argument(
        "--crowdlens-script",
        default=os.environ.get("CROWDLENS_SCRIPT", str(ROOT_DIR.parent / "crowdlens" / "crowdlens.mjs")),
        help="Path to crowdlens.mjs.",
    )
    parser.add_argument(
        "--crowdlens-cdp-url",
        default=os.environ.get("CROWDLENS_CDP_URL", "ws://127.0.0.1:9222/devtools/browser"),
        help="CDP endpoint for Obscura.",
    )
    parser.add_argument(
        "--settle-ms",
        type=int,
        default=int(os.environ.get("CROWDLENS_SETTLE_MS", "750")),
        help="CrowdLens settle time.",
    )
    parser.add_argument(
        "--timeout-ms",
        type=int,
        default=int(os.environ.get("CROWDLENS_TIMEOUT_MS", "30000")),
        help="CrowdLens command timeout.",
    )
    parser.add_argument(
        "--popular-times-wait-ms",
        type=int,
        default=int(os.environ.get("CROWDLENS_POPULAR_TIMES_WAIT_MS", "4000")),
        help="CrowdLens popular-times wait ceiling.",
    )
    parser.add_argument(
        "--block-heavy-resource-profile",
        default=os.environ.get("CROWDLENS_HEAVY_RESOURCE_PROFILE", "safe"),
        choices=["safe", "aggressive"],
        help="CrowdLens heavy resource block profile.",
    )
    return parser.parse_args()


def normalize_text(value: Any) -> str:
    return " ".join(str(value or "").replace("\xa0", " ").split())


def is_direct_maps_url(value: Any) -> bool:
    return isinstance(value, str) and bool(DIRECT_MAPS_RE.search(value)) and "/maps/dir/" not in value.lower()


def country_label(store: dict[str, Any]) -> str:
    return COUNTRY_LABELS.get(str(store.get("country") or "").upper(), normalize_text(store.get("country")))


def lookup_target_for_store(store: dict[str, Any]) -> tuple[str, str]:
    canonical = normalize_text(store.get("canonical_maps_url"))
    gl = str(store.get("country") or "US").upper() or "US"
    if canonical and "/maps/dir/" not in canonical.lower() and "/maps/search/" not in canonical.lower():
        return "url", add_maps_params(canonical, gl=gl)

    lat = store.get("lat")
    lon = store.get("lon")
    if isinstance(lat, (int, float)) and isinstance(lon, (int, float)):
        return "url", add_maps_params(f"https://www.google.com/maps/search/Costco%20Wholesale/@{lat},{lon},17z", gl=gl)

    query_parts = [
        normalize_text(store.get("name")),
        normalize_text(store.get("address")),
        country_label(store),
    ]
    query = ", ".join(part for part in query_parts if part)
    return "query", query


def add_maps_params(url: str, *, gl: str = "US") -> str:
    separator = "&" if "?" in url else "?"
    additions = []
    for key, value in (
        ("hl", "en"),
        ("gl", gl),
        ("pws", "0"),
        ("authuser", "0"),
        ("force", "canvas"),
        ("layer", "none"),
    ):
        if f"{key}=" not in url:
            additions.append(f"{key}={value}")
    return url if not additions else f"{url}{separator}{'&'.join(additions)}"


def extract_place_url(snapshot: dict[str, Any]) -> str | None:
    candidates: list[str] = []
    if isinstance(snapshot.get("url"), str):
        candidates.append(snapshot["url"])
    for value in snapshot.get("placeLinks") or []:
        if isinstance(value, str):
            candidates.append(value)

    for candidate in candidates:
        if is_direct_maps_url(candidate):
            return candidate
    return None


def extract_lat_lon(maps_url: str) -> tuple[float, float] | None:
    for pattern in (MAPS_AT_RE, MAPS_BANG_RE):
        match = pattern.search(maps_url)
        if match:
            return float(match.group(1)), float(match.group(2))
    return None


def run_crowdlens(args: argparse.Namespace, mode: str, target: str) -> dict[str, Any]:
    command = [
        args.node_bin,
        args.crowdlens_script,
        "--cdp-url",
        args.crowdlens_cdp_url,
        "--settle-ms",
        str(args.settle_ms),
        "--timeout-ms",
        str(args.timeout_ms),
        "--popular-times-wait-ms",
        str(args.popular_times_wait_ms),
        "--block-heavy-resources",
        args.block_heavy_resource_profile,
        "--no-post-detach-resample",
    ]
    if mode == "url":
        command.extend(["--url", target])
    elif mode == "query":
        command.extend(["--query", target])
    else:
        raise ValueError(f"Unsupported CrowdLens target mode: {mode}")
    result = subprocess.run(command, capture_output=True, text=True, check=False)
    if result.returncode != 0:
        raise RuntimeError(result.stderr.strip() or f"CrowdLens exited {result.returncode}")
    return json.loads(result.stdout)


def should_attempt(store: dict[str, Any], args: argparse.Namespace) -> bool:
    if not args.overwrite and is_direct_maps_url(store.get("canonical_maps_url")):
        return False
    if args.country and str(store.get("country") or "").upper() not in {value.upper() for value in args.country}:
        return False
    if args.region and str(store.get("region") or "").upper() not in {value.upper() for value in args.region}:
        return False
    if args.store_id and str(store.get("id") or "") not in set(args.store_id):
        return False
    return True


def write_registry(path: Path, stores: list[dict[str, Any]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"{json.dumps(stores, indent=2, ensure_ascii=False)}\n", encoding="utf-8")


def append_failure(path: Path, payload: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a", encoding="utf-8") as handle:
        handle.write(f"{json.dumps(payload, ensure_ascii=False)}\n")


def main() -> int:
    args = parse_args()
    input_path = Path(args.input)
    output_path = Path(args.output)
    failures_path = Path(args.failures_output or f"{args.output}.failures.jsonl")
    script_path = Path(args.crowdlens_script).expanduser()
    if not script_path.exists():
        print(f"Missing CrowdLens script: {script_path}", file=sys.stderr)
        return 2

    stores = json.loads(input_path.read_text(encoding="utf-8"))
    attempt_indexes = [index for index, store in enumerate(stores) if should_attempt(store, args)]
    if args.limit is not None:
        attempt_indexes = attempt_indexes[: args.limit]

    print(
        f"[backfill] {len(attempt_indexes)} stores to attempt from {len(stores)} total",
        file=sys.stderr,
    )

    successes = 0
    failures = 0
    for ordinal, index in enumerate(attempt_indexes, start=1):
        store = stores[index]
        target_mode, target = lookup_target_for_store(store)
        store_id = store.get("id")
        print(
            f"[backfill] {ordinal}/{len(attempt_indexes)} {store_id} {target_mode}:{target}",
            file=sys.stderr,
        )
        try:
            snapshot = run_crowdlens(args, target_mode, target)
            place_url = extract_place_url(snapshot)
            if not place_url:
                raise RuntimeError("CrowdLens did not return a direct place/CID URL")
            store["canonical_maps_url"] = place_url
            lat_lon = extract_lat_lon(place_url)
            if lat_lon and (not store.get("lat") or not store.get("lon")):
                store["lat"], store["lon"] = lat_lon
            successes += 1
            write_registry(output_path, stores)
            print(f"[backfill] ok {store_id}", file=sys.stderr)
        except Exception as exc:  # noqa: BLE001
            failures += 1
            append_failure(
                failures_path,
                {
                    "store_id": store_id,
                    "name": store.get("name"),
                    "country": store.get("country"),
                    "region": store.get("region"),
                    "target_mode": target_mode,
                    "target": target,
                    "error": str(exc),
                },
            )
            print(f"[backfill] fail {store_id}: {exc}", file=sys.stderr)

        if ordinal < len(attempt_indexes):
            delay = random.uniform(args.min_delay_seconds, args.max_delay_seconds)
            print(f"[backfill] sleep {delay:.1f}s", file=sys.stderr)
            time.sleep(delay)

    if successes == 0 and not output_path.exists():
        write_registry(output_path, stores)

    print(f"[backfill] done successes={successes} failures={failures}", file=sys.stderr)
    return 0 if successes or not attempt_indexes else 1


if __name__ == "__main__":
    raise SystemExit(main())
