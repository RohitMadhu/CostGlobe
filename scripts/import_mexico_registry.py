#!/usr/bin/env python3

from __future__ import annotations

import argparse
import json
import re
import unicodedata
from pathlib import Path


TIME_RE = re.compile(r"^\s*(\d{1,2})(?::(\d{2}))?\s*([AP])\.?\s*M\.?\s*$", re.IGNORECASE)
WAREHOUSE_CODE_RE = re.compile(r"(\d+)$")
SPANISH_WEEKDAY_TO_INDEX = {
    "LUN": 0,
    "MAR": 1,
    "MIE": 2,
    "JUE": 3,
    "VIE": 4,
    "SAB": 5,
    "DOM": 6,
}
MEXICO_REGION_TIMEZONES = {
    "AGU": "America/Mexico_City",
    "BCN": "America/Tijuana",
    "BCS": "America/Mazatlan",
    "CHH": "America/Chihuahua",
    "CMX": "America/Mexico_City",
    "COA": "America/Monterrey",
    "GUA": "America/Mexico_City",
    "JAL": "America/Mexico_City",
    "MEX": "America/Mexico_City",
    "MIC": "America/Mexico_City",
    "MOR": "America/Mexico_City",
    "NLE": "America/Monterrey",
    "PUE": "America/Mexico_City",
    "QUE": "America/Mexico_City",
    "ROO": "America/Cancun",
    "SIN": "America/Mazatlan",
    "SLP": "America/Mexico_City",
    "SON": "America/Hermosillo",
    "TAB": "America/Mexico_City",
    "VER": "America/Mexico_City",
    "YUC": "America/Merida",
}


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Import Costco Mexico store JSON into the shared registry format."
    )
    parser.add_argument("--input", required=True, help="Path to the source Mexico store JSON.")
    parser.add_argument("--output", required=True, help="Path to write the normalized registry JSON.")
    return parser.parse_args()


def normalize_whitespace(value: str) -> str:
    return " ".join(str(value).replace("\xa0", " ").split())


def fold_text(value: str | None) -> str:
    if not value:
        return ""
    normalized = unicodedata.normalize("NFKD", value)
    return "".join(ch for ch in normalized if not unicodedata.combining(ch))


def normalized_key(value: str | None) -> str:
    return normalize_whitespace(fold_text(value)).upper()


def slugify(value: str) -> str:
    folded = fold_text(value).lower()
    cleaned = re.sub(r"[^a-z0-9]+", "-", folded)
    return cleaned.strip("-")


def parse_time_minutes(value: str | None) -> int | None:
    if not value:
        return None
    match = TIME_RE.match(fold_text(value))
    if not match:
        return None

    hour = int(match.group(1))
    minute = int(match.group(2) or 0)
    meridiem = match.group(3).upper()

    if hour == 12:
        hour = 0
    if meridiem == "P":
        hour += 12

    return hour * 60 + minute


def business_hours_for_store(raw_store: dict) -> list[dict]:
    opening_hours = raw_store.get("openingHours") or {}
    weekday_entries = opening_hours.get("weekDayOpeningList") or []
    periods: list[dict] = []

    for entry in weekday_entries:
        if entry.get("closed"):
            continue

        day_of_week = SPANISH_WEEKDAY_TO_INDEX.get(normalized_key(entry.get("weekDay")))
        if day_of_week is None:
            continue

        open_minutes = parse_time_minutes(
            ((entry.get("openingTime") or {}).get("formattedHour"))
        )
        close_minutes = parse_time_minutes(
            ((entry.get("closingTime") or {}).get("formattedHour"))
        )
        if open_minutes is None or close_minutes is None or close_minutes <= open_minutes:
            continue

        periods.append(
            {
                "day_of_week": day_of_week,
                "open_minutes": open_minutes,
                "close_minutes": close_minutes,
            }
        )

    periods.sort(key=lambda period: (period["day_of_week"], period["open_minutes"]))
    return periods


def timezone_for_store(region_code: str | None, name: str, city: str | None) -> str:
    region_key = (region_code or "").upper()
    if region_key == "CHH":
        location_key = normalized_key(f"{name} {city or ''}")
        if "JUAREZ" in location_key:
            return "America/Ciudad_Juarez"

    return MEXICO_REGION_TIMEZONES.get(region_key, "America/Mexico_City")


def canonical_store_name(raw_store: dict) -> str:
    return normalize_whitespace(raw_store.get("displayName") or raw_store.get("name") or "Unknown")


def build_store_id(raw_store: dict) -> str:
    warehouse_code = str(raw_store.get("warehouseCode") or "").strip()
    if warehouse_code:
        match = WAREHOUSE_CODE_RE.search(warehouse_code)
        if match:
            return f"costco-mx-{match.group(1)}"
        return f"costco-mx-{slugify(warehouse_code)}"

    address_id = str(((raw_store.get("address") or {}).get("id")) or "").strip()
    if address_id:
        return f"costco-mx-addr-{address_id}"

    fallback = canonical_store_name(raw_store)
    return f"costco-mx-{slugify(fallback)}"


def build_address(raw_store: dict) -> str:
    address = raw_store.get("address") or {}
    parts = [
        address.get("line1"),
        address.get("line3"),
        address.get("town"),
        (address.get("region") or {}).get("name"),
        (address.get("country") or {}).get("name"),
        address.get("postalCode"),
    ]
    structured = normalize_whitespace(", ".join(str(part).strip() for part in parts if part))
    if structured:
        return structured

    return normalize_whitespace(address.get("formattedAddress") or "")


def is_active_store(raw_store: dict) -> bool:
    store_content = normalized_key(raw_store.get("storeContent"))
    return bool(raw_store.get("availableForBopis")) and "PROXIMA APERTURA" not in store_content


def normalize_store(raw_store: dict) -> dict:
    address = raw_store.get("address") or {}
    region = address.get("region") or {}
    country = address.get("country") or {}
    geo = raw_store.get("geoPoint") or {}

    name = canonical_store_name(raw_store)
    city = normalize_whitespace(address.get("town") or "") or None
    region_code = normalize_whitespace(region.get("isocodeShort") or "") or None
    latitude = geo.get("latitude")
    longitude = geo.get("longitude")

    if latitude is None or longitude is None:
        raise ValueError(f"{name}: missing geoPoint latitude/longitude")

    external_place_id = str(raw_store.get("warehouseCode") or "").strip() or None
    if external_place_id is None:
        address_id = str(address.get("id") or "").strip()
        external_place_id = address_id or None

    return {
        "id": build_store_id(raw_store),
        "name": name,
        "address": build_address(raw_store),
        "country": normalize_whitespace(country.get("isocode") or "MX") or "MX",
        "region": region_code,
        "city": city,
        "timezone": timezone_for_store(region_code, name, city),
        "lat": float(latitude),
        "lon": float(longitude),
        "canonical_maps_url": None,
        "external_place_id": external_place_id,
        "is_active": is_active_store(raw_store),
        "business_hours": business_hours_for_store(raw_store),
    }


def main() -> int:
    args = parse_args()
    input_path = Path(args.input)
    output_path = Path(args.output)

    source = json.loads(input_path.read_text(encoding="utf-8"))
    raw_stores = source.get("stores")
    if not isinstance(raw_stores, list):
        raise ValueError("Source JSON is missing a top-level 'stores' list")

    stores = [normalize_store(raw_store) for raw_store in raw_stores]
    stores.sort(
        key=lambda store: (
            store["country"],
            store.get("region") or "",
            store.get("city") or "",
            store["name"],
        )
    )

    output_path.parent.mkdir(parents=True, exist_ok=True)
    output_path.write_text(json.dumps(stores, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")

    active_count = sum(1 for store in stores if store["is_active"])
    with_hours_count = sum(1 for store in stores if store["business_hours"])
    print(
        f"wrote {len(stores)} Mexico stores to {output_path} "
        f"({active_count} active, {with_hours_count} with business hours)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
