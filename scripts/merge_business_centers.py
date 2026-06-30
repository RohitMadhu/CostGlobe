#!/usr/bin/env python3

from __future__ import annotations

import argparse
import json
import re
from pathlib import Path
from typing import Any

from generate_data import CA_REGION_TIMEZONES, US_REGION_TIMEZONES, opening_hours_from_schema


COUNTRY_FILES = {
    "AU": "assets/au/costco_warehouses_au.json",
    "CA": "assets/ca/costco_warehouses_ca.json",
    "CN": "assets/cn/costco_warehouses_cn.json",
    "ES": "assets/es/costco_warehouses_es.json",
    "FR": "assets/fr/costco_warehouses_fr.json",
    "GB": "assets/uk/costco_warehouses_uk.json",
    "IS": "assets/is/costco_warehouses_is.json",
    "JP": "assets/jp/costco_warehouses_jp.json",
    "KR": "assets/kr/costco_warehouses_kr.json",
    "MX": "assets/mx/costco_warehouses_mx.json",
    "NZ": "assets/nz/costco_warehouses_nz.json",
    "SE": "assets/se/costco_warehouses_se.json",
    "TW": "assets/tw/costco_warehouses_tw.json",
    "US": "assets/us/costco_warehouses_us.json",
}


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Merge official Costco Business Center locator records into the registries."
    )
    parser.add_argument("--input", required=True, help="Browser-extracted official locator JSON")
    parser.add_argument("--root", default=".", help="Repository root")
    return parser.parse_args()


def write_json(path: Path, value: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"{json.dumps(value, indent=2)}\n", encoding="utf-8")


def title_case_city(value: str) -> str:
    return value.title().replace("St. ", "St. ")


def center_name(local: dict[str, Any], city: str, region: str) -> str:
    value = str(local["name"])
    suffix = re.compile(
        rf"\s+{re.escape(city)},\s*{re.escape(region)}\s+Warehouse\s*\|\s*Costco$",
        re.IGNORECASE,
    )
    value = suffix.sub("", value).strip()
    if value.lower().endswith("warehouse"):
        return value
    return f"{value} Warehouse"


def normalize_center(record: dict[str, Any]) -> dict[str, Any]:
    country = record["country"]
    local = record["local"]
    address = local["address"]
    geo = local["geo"]
    warehouse_id = record["href"].rstrip("/").rsplit("/", 1)[-1]
    region = str(address["addressRegion"]).upper()
    city_raw = str(address["addressLocality"])
    city = title_case_city(city_raw)
    timezone_map = CA_REGION_TIMEZONES if country == "CA" else US_REGION_TIMEZONES
    full_address = ", ".join(
        [
            str(address["streetAddress"]),
            city_raw,
            f'{region} {address["postalCode"]}',
        ]
    )

    return {
        "id": f"costco-{country.lower()}-{warehouse_id}",
        "name": center_name(local, city_raw, region),
        "address": full_address,
        "country": country,
        "region": region,
        "city": city,
        "timezone": timezone_map[region],
        "lat": float(geo["latitude"]),
        "lon": float(geo["longitude"]),
        "canonical_maps_url": record["directions"],
        "external_place_id": warehouse_id,
        "is_active": True,
        "business_hours": opening_hours_from_schema(
            local.get("openingHoursSpecification")
        ),
    }


def merge_country(existing: list[dict[str, Any]], additions: list[dict[str, Any]]) -> list[dict[str, Any]]:
    by_id = {store["id"]: store for store in existing}
    for store in additions:
        by_id[store["id"]] = store
    return sorted(by_id.values(), key=lambda store: (store["region"], store["city"], store["id"]))


def validate(
    stores: list[dict[str, Any]], label: str, *, require_complete: bool = True
) -> None:
    ids = [store["id"] for store in stores]
    external_ids = [
        (store["country"], store.get("external_place_id")) for store in stores
    ]
    if len(ids) != len(set(ids)):
        raise ValueError(f"{label}: duplicate store IDs")
    if len(external_ids) != len(set(external_ids)):
        raise ValueError(f"{label}: duplicate external store IDs within a country")

    if not require_complete:
        return

    required = ("name", "address", "timezone", "lat", "lon", "canonical_maps_url")
    for store in stores:
        missing = [field for field in required if store.get(field) in (None, "")]
        if missing:
            raise ValueError(f'{label}: {store["id"]} missing {missing}')
        if store["is_active"] and not store.get("business_hours"):
            raise ValueError(f'{label}: active store {store["id"]} has no business hours')


def main() -> int:
    args = parse_args()
    root = Path(args.root).resolve()
    source = json.loads(Path(args.input).read_text(encoding="utf-8"))
    if source.get("errors"):
        raise ValueError(f'Locator extraction contained errors: {source["errors"]}')

    centers = [normalize_center(record) for record in source["records"]]
    us_centers = [store for store in centers if store["country"] == "US"]
    ca_centers = [store for store in centers if store["country"] == "CA"]
    if len(us_centers) != 26 or len(ca_centers) != 11:
        raise ValueError(
            f"Expected 26 US and 11 Canadian centers, got {len(us_centers)} and {len(ca_centers)}"
        )

    us_path = root / COUNTRY_FILES["US"]
    ca_path = root / COUNTRY_FILES["CA"]
    us_existing = json.loads(us_path.read_text(encoding="utf-8"))
    ca_existing = json.loads(ca_path.read_text(encoding="utf-8"))

    for store in us_existing:
        if "home showroom" in store["name"].lower():
            store["is_active"] = False

    us_stores = merge_country(us_existing, us_centers)
    ca_stores = merge_country(ca_existing, ca_centers)
    validate(us_stores, "US")
    validate(ca_stores, "CA")

    write_json(root / "assets/us/costco_business_centers_us.json", us_centers)
    write_json(root / "assets/ca/costco_business_centers_ca.json", ca_centers)
    write_json(us_path, us_stores)
    write_json(ca_path, ca_stores)

    all_countries: list[dict[str, Any]] = []
    for country, relative_path in COUNTRY_FILES.items():
        country_stores = json.loads((root / relative_path).read_text(encoding="utf-8"))
        if any(store["country"] != country for store in country_stores):
            raise ValueError(f"{relative_path}: unexpected country code")
        all_countries.extend(country_stores)

    all_countries.sort(key=lambda store: (store["country"], store["region"] or "", store["city"] or "", store["id"]))
    validate(all_countries, "global", require_complete=False)
    write_json(root / "assets/global/costco_warehouses_global.json", all_countries)

    north_america = [
        store for store in all_countries if store["country"] in {"US", "CA", "MX"}
    ]
    write_json(root / "assets/na/costco_warehouses_na.json", north_america)

    active_us = sum(store["is_active"] for store in us_stores)
    active_ca = sum(store["is_active"] for store in ca_stores)
    active_global = sum(store["is_active"] for store in all_countries)
    print(
        f"Merged {len(us_centers)} US and {len(ca_centers)} Canadian business centers; "
        f"active totals US={active_us}, CA={active_ca}, global={active_global}."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
