#!/usr/bin/env python3

from __future__ import annotations

import argparse
import json
import re
import unicodedata
from pathlib import Path
from typing import Any


TIME_12H_RE = re.compile(r"^\s*(\d{1,2})(?::(\d{2}))?\s*(AM|PM)\s*$", re.IGNORECASE)
TIME_PREFIX_12H_RE = re.compile(r"^\s*(AM|PM)\s*(\d{1,2})(?::(\d{2}))?\s*$", re.IGNORECASE)
TIME_24H_RE = re.compile(r"^\s*(\d{1,2})(?::(\d{2}))\s*$")
WAREHOUSE_CODE_RE = re.compile(r"(\d+)$")
AU_STATE_RE = re.compile(r"\b(ACT|NSW|NT|QLD|SA|TAS|VIC|WA)\b")
CN_TIME_RANGE_RE = re.compile(
    r"^周([一二三四五六日天])至周([一二三四五六日天])[:：]\s*(\d{1,2}:\d{2})\s*-\s*(\d{1,2}:\d{2})$"
)

WEEKDAY_LABELS = {
    "mon": 0,
    "monday": 0,
    "lun": 0,
    "ma": 0,
    "月": 0,
    "월": 0,
    "tue": 1,
    "tuesday": 1,
    "mar": 1,
    "ti": 1,
    "火": 1,
    "화": 1,
    "wed": 2,
    "wednesday": 2,
    "mer": 2,
    "on": 2,
    "水": 2,
    "수": 2,
    "thu": 3,
    "thursday": 3,
    "jeu": 3,
    "to": 3,
    "木": 3,
    "목": 3,
    "fri": 4,
    "friday": 4,
    "ven": 4,
    "fr": 4,
    "金": 4,
    "금": 4,
    "sat": 5,
    "saturday": 5,
    "sam": 5,
    "lo": 5,
    "土": 5,
    "토": 5,
    "sun": 6,
    "sunday": 6,
    "dim": 6,
    "so": 6,
    "日": 6,
    "일": 6,
}
CN_WEEKDAY_TO_INDEX = {
    "一": 0,
    "二": 1,
    "三": 2,
    "四": 3,
    "五": 4,
    "六": 5,
    "日": 6,
    "天": 6,
}
CN_REGION_BY_NAME = {
    "上海闵行": "Shanghai",
    "上海浦东": "Shanghai",
    "苏州": "Jiangsu",
    "南京": "Jiangsu",
    "宁波": "Zhejiang",
    "杭州": "Zhejiang",
    "深圳": "Guangdong",
}

COUNTRY_CONFIGS: dict[str, dict[str, Any]] = {
    "AU": {
        "store_country": "AU",
        "country_name": "Australia",
        "format": "hybris",
        "name_fields": ["displayName", "name"],
    },
    "CN": {
        "store_country": "CN",
        "country_name": "China",
        "format": "china_api",
    },
    "FR": {
        "store_country": "FR",
        "country_name": "France",
        "format": "hybris",
        "name_fields": ["displayName", "name"],
        "timezone": "Europe/Paris",
    },
    "IS": {
        "store_country": "IS",
        "country_name": "Iceland",
        "format": "hybris",
        "name_fields": ["displayName", "name"],
        "timezone": "Atlantic/Reykjavik",
    },
    "JP": {
        "store_country": "JP",
        "country_name": "Japan",
        "format": "hybris",
        "name_fields": ["name", "displayName"],
        "timezone": "Asia/Tokyo",
    },
    "KR": {
        "store_country": "KR",
        "country_name": "South Korea",
        "format": "hybris",
        "name_fields": ["name", "displayName"],
        "timezone": "Asia/Seoul",
    },
    "NZ": {
        "store_country": "NZ",
        "country_name": "New Zealand",
        "format": "hybris",
        "name_fields": ["displayName", "name"],
        "timezone": "Pacific/Auckland",
    },
    "ES": {
        "store_country": "ES",
        "country_name": "Spain",
        "format": "hybris",
        "name_fields": ["displayName", "name"],
        "timezone": "Europe/Madrid",
    },
    "SE": {
        "store_country": "SE",
        "country_name": "Sweden",
        "format": "hybris",
        "name_fields": ["displayName", "name"],
        "timezone": "Europe/Stockholm",
    },
    "TW": {
        "store_country": "TW",
        "country_name": "Taiwan",
        "format": "hybris",
        "name_fields": ["displayName", "name"],
        "timezone": "Asia/Taipei",
    },
    "UK": {
        "store_country": "GB",
        "country_name": "United Kingdom",
        "format": "hybris",
        "name_fields": ["displayName", "name"],
        "timezone": "Europe/London",
    },
}


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Import international Costco store exports into the shared registry format."
    )
    parser.add_argument("--country", required=True, help="Importer country key, for example AU or JP.")
    parser.add_argument("--input", required=True, help="Path to the source JSON file.")
    parser.add_argument("--output", required=True, help="Path to write the normalized registry JSON.")
    return parser.parse_args()


def normalize_whitespace(value: str | None) -> str:
    return " ".join(str(value or "").replace("\xa0", " ").split())


def fold_text(value: str | None) -> str:
    if not value:
        return ""
    normalized = unicodedata.normalize("NFKD", value)
    return "".join(ch for ch in normalized if not unicodedata.combining(ch))


def normalized_key(value: str | None) -> str:
    cleaned = normalize_whitespace(fold_text(value))
    cleaned = cleaned.replace(".", "").replace(",", "").replace(":", "")
    return cleaned.strip().lower()


def slugify(value: str) -> str:
    folded = fold_text(value).lower()
    cleaned = re.sub(r"[^a-z0-9]+", "-", folded)
    return cleaned.strip("-")


def preferred_name(raw_store: dict[str, Any], config: dict[str, Any]) -> str:
    for field in config.get("name_fields", []):
        candidate = normalize_whitespace(raw_store.get(field))
        if candidate:
            return candidate
    for field in ("displayName", "name", "shortName"):
        candidate = normalize_whitespace(raw_store.get(field))
        if candidate:
            return candidate
    return "Unknown"


def parse_formatted_time(value: str | None) -> int | None:
    if not value:
        return None

    normalized = normalize_whitespace(value)
    normalized = (
        normalized.replace("오전", "AM ")
        .replace("오후", "PM ")
        .replace("上午", "AM ")
        .replace("下午", "PM ")
        .replace("am", "AM")
        .replace("pm", "PM")
    )
    normalized = normalize_whitespace(fold_text(normalized))

    match_12h = TIME_12H_RE.match(normalized)
    if match_12h:
        hour = int(match_12h.group(1))
        minute = int(match_12h.group(2) or 0)
        meridiem = match_12h.group(3).upper()
        if hour == 12:
            hour = 0
        if meridiem == "PM":
            hour += 12
        return hour * 60 + minute

    match_prefix_12h = TIME_PREFIX_12H_RE.match(normalized)
    if match_prefix_12h:
        meridiem = match_prefix_12h.group(1).upper()
        hour = int(match_prefix_12h.group(2))
        minute = int(match_prefix_12h.group(3) or 0)
        if hour == 12:
            hour = 0
        if meridiem == "PM":
            hour += 12
        return hour * 60 + minute

    match_24h = TIME_24H_RE.match(normalized)
    if match_24h:
        hour = int(match_24h.group(1))
        minute = int(match_24h.group(2))
        if hour >= 24 or minute >= 60:
            return None
        return hour * 60 + minute

    return None


def parse_time_entry(entry: dict[str, Any] | None) -> int | None:
    if not entry:
        return None

    formatted = parse_formatted_time(entry.get("formattedHour"))
    if formatted is not None:
        return formatted

    hour = entry.get("hour")
    minute = entry.get("minute")
    if hour is None or minute is None:
        return None

    hour = int(hour)
    minute = int(minute)
    if hour >= 24 or minute >= 60:
        return None
    return hour * 60 + minute


def parse_weekday_index(label: str | None) -> int | None:
    raw_key = normalize_whitespace(label).replace(".", "").replace(",", "").replace(":", "").strip().lower()
    if raw_key in WEEKDAY_LABELS:
        return WEEKDAY_LABELS[raw_key]
    return WEEKDAY_LABELS.get(normalized_key(label))


def build_store_id(country_code: str, external_key: str | None, fallback_name: str, address_id: str | None) -> str:
    if external_key:
        match = WAREHOUSE_CODE_RE.search(external_key)
        if match:
            return f"costco-{country_code.lower()}-{match.group(1)}"
        return f"costco-{country_code.lower()}-{slugify(external_key)}"

    if address_id:
        return f"costco-{country_code.lower()}-addr-{address_id}"

    return f"costco-{country_code.lower()}-{slugify(fallback_name)}"


def append_unique(parts: list[str], value: str | None) -> None:
    normalized = normalize_whitespace(value)
    if not normalized:
        return
    joined = " ".join(parts)
    if normalized in joined:
        return
    parts.append(normalized)


def infer_au_region(address: dict[str, Any], city: str) -> str | None:
    candidates = [
        normalize_whitespace(address.get("town")),
        normalize_whitespace(address.get("formattedAddress")),
        city,
    ]
    for candidate in candidates:
        match = AU_STATE_RE.search(candidate)
        if match:
            return match.group(1)

    city_key = normalized_key(city)
    if "perth" in city_key or "casuarina" in city_key:
        return "WA"
    return None


def timezone_for_hybris(country_key: str, city: str, region: str | None) -> str:
    if country_key == "AU":
        region_key = (region or "").upper()
        if region_key == "QLD":
            return "Australia/Brisbane"
        if region_key in {"NSW", "ACT", "TAS"}:
            return "Australia/Sydney"
        if region_key == "VIC":
            return "Australia/Melbourne"
        if region_key in {"SA", "NT"}:
            return "Australia/Adelaide"
        return "Australia/Perth"

    return COUNTRY_CONFIGS[country_key]["timezone"]


def hybris_region(country_key: str, raw_store: dict[str, Any], city: str) -> str | None:
    address = raw_store.get("address") or {}
    if country_key == "AU":
        return infer_au_region(address, city)
    return None


def hybris_city(country_key: str, raw_store: dict[str, Any], config: dict[str, Any]) -> str | None:
    address = raw_store.get("address") or {}
    for field in ("town", "districtName"):
        candidate = normalize_whitespace(address.get(field))
        if candidate:
            return candidate

    if country_key in {"JP", "KR", "SE", "TW"}:
        candidate = preferred_name(raw_store, config)
        return normalize_whitespace(candidate) or None

    if country_key == "IS":
        candidate = normalize_whitespace(address.get("line2"))
        return candidate or None

    line2 = normalize_whitespace(address.get("line2"))
    if line2 and not line2.isdigit():
        return line2

    candidate = normalize_whitespace(raw_store.get("displayName") or raw_store.get("name"))
    return candidate or None


def build_hybris_address(
    country_key: str,
    raw_store: dict[str, Any],
    config: dict[str, Any],
    city: str | None,
    region: str | None,
) -> str:
    address = raw_store.get("address") or {}
    formatted = normalize_whitespace(address.get("formattedAddress"))
    line1 = normalize_whitespace(address.get("line1"))
    line2 = normalize_whitespace(address.get("line2"))
    line3 = normalize_whitespace(address.get("line3"))
    line4 = normalize_whitespace(address.get("line4"))
    postal_code = normalize_whitespace(address.get("postalCode"))
    country_name = config["country_name"]

    if country_key == "SE" and line2.isdigit() and formatted:
        return formatted

    if country_key == "JP" and line2:
        parts: list[str] = []
        append_unique(parts, line2)
        append_unique(parts, city)
        append_unique(parts, country_name)
        append_unique(parts, line1)
        return ", ".join(parts)

    parts = []
    for value in (line1, line2, line3, line4, city, region, country_name, postal_code):
        append_unique(parts, value)

    if parts:
        return ", ".join(parts)

    return formatted


def hybris_business_hours(raw_store: dict[str, Any]) -> list[dict[str, int]]:
    opening_hours = raw_store.get("openingHours") or {}
    weekday_entries = opening_hours.get("weekDayOpeningList") or []
    periods: list[dict[str, int]] = []

    for entry in weekday_entries:
        if entry.get("closed"):
            continue

        day_index = parse_weekday_index(entry.get("weekDay"))
        open_minutes = parse_time_entry(entry.get("openingTime"))
        close_minutes = parse_time_entry(entry.get("closingTime"))
        if day_index is None or open_minutes is None or close_minutes is None:
            continue
        if close_minutes <= open_minutes:
            continue
        periods.append(
            {
                "day_of_week": day_index,
                "open_minutes": open_minutes,
                "close_minutes": close_minutes,
            }
        )

    periods.sort(key=lambda period: (period["day_of_week"], period["open_minutes"]))
    return periods


def hybris_is_active(raw_store: dict[str, Any]) -> bool:
    geo = raw_store.get("geoPoint") or {}
    hours = (raw_store.get("openingHours") or {}).get("weekDayOpeningList") or []
    if geo.get("latitude") is None or geo.get("longitude") is None:
        return False
    return bool(hours)


def import_hybris(country_key: str, config: dict[str, Any], source: dict[str, Any]) -> list[dict[str, Any]]:
    stores = source.get("stores")
    if not isinstance(stores, list):
        raise ValueError("Expected top-level 'stores' list for hybris importer")

    normalized_stores = []
    for raw_store in stores:
        address = raw_store.get("address") or {}
        geo = raw_store.get("geoPoint") or {}
        city = hybris_city(country_key, raw_store, config)
        region = hybris_region(country_key, raw_store, city or "")
        external_place_id = normalize_whitespace(raw_store.get("warehouseCode")) or normalize_whitespace(address.get("id")) or None
        name = preferred_name(raw_store, config)
        lat = geo.get("latitude")
        lon = geo.get("longitude")
        if lat is None or lon is None:
            raise ValueError(f"{name}: missing geoPoint latitude/longitude")

        normalized_stores.append(
            {
                "id": build_store_id(config["store_country"], external_place_id, name, normalize_whitespace(address.get("id")) or None),
                "name": name,
                "address": build_hybris_address(country_key, raw_store, config, city, region),
                "country": config["store_country"],
                "region": region,
                "city": city,
                "timezone": timezone_for_hybris(country_key, city or "", region),
                "lat": float(lat),
                "lon": float(lon),
                "canonical_maps_url": None,
                "external_place_id": external_place_id,
                "is_active": hybris_is_active(raw_store),
                "business_hours": hybris_business_hours(raw_store),
            }
        )

    return normalized_stores


def parse_cn_time_range(value: str | None) -> tuple[list[int], int, int] | None:
    if not value:
        return None

    normalized = normalize_whitespace(value).replace(" ", "")
    match = CN_TIME_RANGE_RE.match(normalized)
    if not match:
        return None

    start_day = CN_WEEKDAY_TO_INDEX[match.group(1)]
    end_day = CN_WEEKDAY_TO_INDEX[match.group(2)]
    open_minutes = parse_formatted_time(match.group(3))
    close_minutes = parse_formatted_time(match.group(4))
    if open_minutes is None or close_minutes is None:
        return None

    if start_day <= end_day:
        days = list(range(start_day, end_day + 1))
    else:
        days = list(range(start_day, 7)) + list(range(0, end_day + 1))

    return days, open_minutes, close_minutes


def cn_business_hours(raw_store: dict[str, Any]) -> list[dict[str, int]]:
    periods: list[dict[str, int]] = []
    for field in ("businessTime1", "businessTime2"):
        parsed = parse_cn_time_range(raw_store.get(field))
        if not parsed:
            continue
        days, open_minutes, close_minutes = parsed
        if close_minutes <= open_minutes:
            continue
        for day_of_week in days:
            periods.append(
                {
                    "day_of_week": day_of_week,
                    "open_minutes": open_minutes,
                    "close_minutes": close_minutes,
                }
            )

    periods.sort(key=lambda period: (period["day_of_week"], period["open_minutes"]))
    return periods


def cn_region(raw_store: dict[str, Any]) -> str | None:
    name = normalize_whitespace(raw_store.get("name"))
    return CN_REGION_BY_NAME.get(name)


def import_china_api(config: dict[str, Any], source: dict[str, Any]) -> list[dict[str, Any]]:
    stores = source.get("data")
    if not isinstance(stores, list):
        raise ValueError("Expected top-level 'data' list for China importer")

    normalized_stores = []
    for raw_store in stores:
        name = normalize_whitespace(raw_store.get("name") or raw_store.get("shortName"))
        if not name:
            raise ValueError("China store record missing name")

        lat = raw_store.get("latitude")
        lon = raw_store.get("longitude")
        if lat is None or lon is None:
            raise ValueError(f"{name}: missing latitude/longitude")

        warehouse_number = normalize_whitespace(raw_store.get("warehouseNumber")) or normalize_whitespace(raw_store.get("serialNumber")) or None
        city = name
        region = cn_region(raw_store)
        normalized_stores.append(
            {
                "id": build_store_id(config["store_country"], warehouse_number, name, None),
                "name": name,
                "address": normalize_whitespace(raw_store.get("address")),
                "country": config["store_country"],
                "region": region,
                "city": city,
                "timezone": "Asia/Shanghai",
                "lat": float(lat),
                "lon": float(lon),
                "canonical_maps_url": None,
                "external_place_id": warehouse_number or normalize_whitespace(raw_store.get("id")) or None,
                "is_active": int(raw_store.get("status") or 0) == 1,
                "business_hours": cn_business_hours(raw_store),
            }
        )

    return normalized_stores


def main() -> int:
    args = parse_args()
    country_key = args.country.upper()
    if country_key not in COUNTRY_CONFIGS:
        raise ValueError(f"Unsupported country key: {country_key}")

    config = COUNTRY_CONFIGS[country_key]
    source = json.loads(Path(args.input).read_text(encoding="utf-8"))

    if config["format"] == "hybris":
        stores = import_hybris(country_key, config, source)
    elif config["format"] == "china_api":
        stores = import_china_api(config, source)
    else:
        raise ValueError(f"Unsupported source format: {config['format']}")

    stores.sort(
        key=lambda store: (
            store["country"],
            store.get("region") or "",
            store.get("city") or "",
            store["name"],
        )
    )

    output_path = Path(args.output)
    output_path.parent.mkdir(parents=True, exist_ok=True)
    output_path.write_text(json.dumps(stores, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")

    active_count = sum(1 for store in stores if store["is_active"])
    with_hours_count = sum(1 for store in stores if store["business_hours"])
    print(
        f"wrote {len(stores)} {country_key} stores to {output_path} "
        f"({active_count} active, {with_hours_count} with business hours)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
