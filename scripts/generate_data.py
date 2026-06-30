#!/usr/bin/env python3

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from dataclasses import dataclass
from html.parser import HTMLParser
from pathlib import Path
from typing import Any, Iterable
from urllib.parse import parse_qs, urlencode, urljoin, urlparse, urlunparse
from urllib.request import Request, urlopen


US_BASE_URL = "https://www.costco.com"
CA_BASE_URL = "https://www.costco.ca"
US_WAREHOUSE_SITEMAP_URL = f"{US_BASE_URL}/sitemaps/warehouses-by-state"
CA_WAREHOUSE_SITEMAP_URL = f"{CA_BASE_URL}/sitemaps/warehouses-by-state"
USER_AGENT = "CostcoGlobeRegistryBuilder/0.1"
WAREHOUSE_PATH_RE = re.compile(r"/w/-/([a-z]{2})/([^/]+)/(\d+)")
STATE_SITEMAP_RE = re.compile(r"/sitemaps/warehouses-by-state/([A-Z]{2})$")
MAPS_AT_RE = re.compile(r"@(-?\d+\.\d+),(-?\d+\.\d+)")
MAPS_BANG_RE = re.compile(r"!3d(-?\d+\.\d+)!4d(-?\d+\.\d+)")
DAY_LABEL_RE = re.compile(
    r"^(Mon|Tue|Wed|Thu|Fri|Sat|Sun)(?:\s*-\s*(Mon|Tue|Wed|Thu|Fri|Sat|Sun))?$",
    re.IGNORECASE,
)
DAY_AND_TIME_RE = re.compile(
    r"^(Mon|Tue|Wed|Thu|Fri|Sat|Sun)(?:\s*-\s*(Mon|Tue|Wed|Thu|Fri|Sat|Sun))?\s*:\s*(.+)$",
    re.IGNORECASE,
)
TIME_RE = re.compile(r"^(\d{1,2})(?::(\d{2}))?\s*([AP])\.?\s*M\.?$", re.IGNORECASE)
TIME_RANGE_RE = re.compile(
    r"^(\d{1,2}(?::\d{2})?\s*[AP]\.?\s*M\.?)\s*-\s*(\d{1,2}(?::\d{2})?\s*[AP]\.?\s*M\.?)$",
    re.IGNORECASE,
)
DAY_ORDER = ("Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun")
DAY_TO_INDEX = {label: index for index, label in enumerate(DAY_ORDER)}
HOURS_SCAN_LIMIT = 18
SECTION_BREAK_MARKERS = {
    "departments and specialty items",
    "warehouse services",
    "special order kiosk",
    "gas hours",
    "pharmacy hours",
    "pharmacy",
    "optical department",
    "optical",
    "food court",
    "hearing aids",
    "tire service center",
}

US_REGION_TIMEZONES = {
    "AK": "America/Anchorage",
    "AL": "America/Chicago",
    "AR": "America/Chicago",
    "AZ": "America/Phoenix",
    "CA": "America/Los_Angeles",
    "CO": "America/Denver",
    "CT": "America/New_York",
    "DC": "America/New_York",
    "DE": "America/New_York",
    "FL": "America/New_York",
    "GA": "America/New_York",
    "HI": "Pacific/Honolulu",
    "IA": "America/Chicago",
    "ID": "America/Denver",
    "IL": "America/Chicago",
    "IN": "America/New_York",
    "KS": "America/Chicago",
    "KY": "America/New_York",
    "LA": "America/Chicago",
    "MA": "America/New_York",
    "MD": "America/New_York",
    "ME": "America/New_York",
    "MI": "America/New_York",
    "MN": "America/Chicago",
    "MO": "America/Chicago",
    "NC": "America/New_York",
    "NE": "America/Chicago",
    "NH": "America/New_York",
    "NJ": "America/New_York",
    "NV": "America/Los_Angeles",
    "NY": "America/New_York",
    "OH": "America/New_York",
    "OK": "America/Chicago",
    "OR": "America/Los_Angeles",
    "PA": "America/New_York",
    "SC": "America/New_York",
    "SD": "America/Chicago",
    "TN": "America/Chicago",
    "TX": "America/Chicago",
    "UT": "America/Denver",
    "VA": "America/New_York",
    "VT": "America/New_York",
    "WA": "America/Los_Angeles",
    "WI": "America/Chicago",
    "PR": "America/Puerto_Rico",
}

CA_REGION_TIMEZONES = {
    "AB": "America/Edmonton",
    "BC": "America/Vancouver",
    "MB": "America/Winnipeg",
    "NB": "America/Moncton",
    "NL": "America/St_Johns",
    "NS": "America/Halifax",
    "NT": "America/Yellowknife",
    "NU": "America/Iqaluit",
    "ON": "America/Toronto",
    "PE": "America/Halifax",
    "QC": "America/Montreal",
    "SK": "America/Regina",
    "YT": "America/Whitehorse",
}

COMMAND_CONFIGS = {
    "costco-us-registry": {
        "country": "US",
        "source": US_WAREHOUSE_SITEMAP_URL,
        "uses_crowdlens": True,
    },
    "costco-us-hours-enrich": {
        "country": "US",
        "source": US_WAREHOUSE_SITEMAP_URL,
        "uses_crowdlens": False,
    },
    "costco-ca-registry": {
        "country": "CA",
        "source": CA_WAREHOUSE_SITEMAP_URL,
        "uses_crowdlens": True,
    },
    "costco-ca-hours-enrich": {
        "country": "CA",
        "source": CA_WAREHOUSE_SITEMAP_URL,
        "uses_crowdlens": False,
    },
}


def normalize_whitespace(value: str) -> str:
    return " ".join(value.replace("\xa0", " ").split())


def absolute_url(href: str, page_url: str) -> str:
    return urljoin(page_url, href.strip())


def page_origin(page_url: str) -> str:
    parsed = urlparse(page_url)
    return f"{parsed.scheme}://{parsed.netloc}"


class LinkParser(HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.links: list[str] = []
        self.text_chunks: list[str] = []
        self._title_parts: list[str] = []
        self._in_title = False
        self._in_h1 = False
        self.h1_texts: list[str] = []
        self._current_h1_parts: list[str] = []
        self._ignored_depth = 0

    @property
    def title_text(self) -> str | None:
        if not self._title_parts:
            return None
        return normalize_whitespace(" ".join(self._title_parts))

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attr_map = dict(attrs)
        if tag == "a" and attr_map.get("href"):
            self.links.append(attr_map["href"] or "")
        elif tag == "title":
            self._in_title = True
        elif tag == "h1":
            self._in_h1 = True
            self._current_h1_parts = []

        if tag in {"script", "style", "noscript"}:
            self._ignored_depth += 1

    def handle_endtag(self, tag: str) -> None:
        if tag == "title":
            self._in_title = False
        elif tag == "h1":
            if self._current_h1_parts:
                self.h1_texts.append(normalize_whitespace(" ".join(self._current_h1_parts)))
            self._in_h1 = False
            self._current_h1_parts = []

        if tag in {"script", "style", "noscript"} and self._ignored_depth > 0:
            self._ignored_depth -= 1

    def handle_data(self, data: str) -> None:
        if self._ignored_depth > 0:
            return

        value = normalize_whitespace(data)
        if value:
            self.text_chunks.append(value)

        if self._in_title:
            self._title_parts.append(data)
        if self._in_h1:
            self._current_h1_parts.append(data)


@dataclass
class WarehousePage:
    warehouse_url: str
    warehouse_id: str
    region_code: str
    city_slug: str
    name: str
    address: str
    directions_url: str
    business_hours: list[dict]
    lat: float | None
    lon: float | None


def parse_time_minutes(value: str) -> int | None:
    normalized = normalize_whitespace(value).replace(".", "")
    match = TIME_RE.match(normalized.upper())
    if not match:
        return None

    hour = int(match.group(1))
    minute = int(match.group(2) or "0")
    meridiem = match.group(3).upper()
    if hour == 12:
        hour = 0
    if meridiem == "P":
        hour += 12
    return hour * 60 + minute


def parse_time_range(value: str) -> tuple[int, int] | None:
    normalized = normalize_whitespace(value).replace("–", "-").replace("—", "-")
    match = TIME_RANGE_RE.match(normalized)
    if not match:
        return None

    open_minutes = parse_time_minutes(match.group(1))
    close_minutes = parse_time_minutes(match.group(2))
    if open_minutes is None or close_minutes is None:
        return None
    return (open_minutes, close_minutes)


def expand_day_label(value: str) -> list[int]:
    normalized = normalize_whitespace(value).rstrip(":")
    match = DAY_LABEL_RE.match(normalized)
    if not match:
        return []

    start_day = DAY_TO_INDEX[match.group(1).title()]
    end_group = match.group(2)
    if end_group is None:
        return [start_day]

    end_day = DAY_TO_INDEX[end_group.title()]
    if start_day <= end_day:
        return list(range(start_day, end_day + 1))
    return list(range(start_day, 7)) + list(range(0, end_day + 1))


def is_gold_star_hours_header(value: str) -> bool:
    lower = normalize_whitespace(value).lower()
    return lower in {
        "gold star & business member hours",
        "gold star and business member hours",
    }


def is_general_hours_header(value: str) -> bool:
    lower = normalize_whitespace(value).lower()
    return lower == "hours" or lower == "warehouse hours"


def is_section_break(value: str) -> bool:
    lower = normalize_whitespace(value).lower()
    if lower in SECTION_BREAK_MARKERS:
        return True
    return (
        lower.endswith("hours")
        and lower not in {"hours", "warehouse hours"}
        and "gold star" not in lower
    )


def build_business_hour_periods(days: list[int], hours: tuple[int, int]) -> list[dict]:
    open_minutes, close_minutes = hours
    return [
        {
            "day_of_week": day,
            "open_minutes": open_minutes,
            "close_minutes": close_minutes,
        }
        for day in days
    ]


def parse_iso_time_minutes(value: str | None) -> int | None:
    if not value:
        return None

    match = re.match(r"^(\d{1,2}):(\d{2})(?::\d{2})?$", value)
    if not match:
        return None
    return int(match.group(1)) * 60 + int(match.group(2))


def normalize_schema_day(day_name: str) -> str:
    return day_name.rsplit("/", 1)[-1].strip().title()


def opening_hours_from_schema(specs: Any) -> list[dict]:
    if not isinstance(specs, list):
        return []

    day_name_to_index = {
        "Monday": 0,
        "Tuesday": 1,
        "Wednesday": 2,
        "Thursday": 3,
        "Friday": 4,
        "Saturday": 5,
        "Sunday": 6,
    }

    periods: list[dict] = []
    for spec in specs:
        if not isinstance(spec, dict):
            continue
        opens = parse_iso_time_minutes(spec.get("opens"))
        closes = parse_iso_time_minutes(spec.get("closes"))
        if opens is None or closes is None:
            continue

        raw_days = spec.get("dayOfWeek")
        if isinstance(raw_days, str):
            raw_days = [raw_days]
        if not isinstance(raw_days, list):
            continue

        days = [
            day_name_to_index[normalize_schema_day(day)]
            for day in raw_days
            if isinstance(day, str) and normalize_schema_day(day) in day_name_to_index
        ]
        periods.extend(build_business_hour_periods(days, (opens, closes)))

    unique_periods = {
        (period["day_of_week"], period["open_minutes"], period["close_minutes"]): period
        for period in periods
    }
    return [unique_periods[key] for key in sorted(unique_periods)]


def iter_jsonld_objects(value: Any) -> Iterable[dict[str, Any]]:
    if isinstance(value, dict):
        yield value
        for nested in value.values():
            yield from iter_jsonld_objects(nested)
    elif isinstance(value, list):
        for item in value:
            yield from iter_jsonld_objects(item)


def extract_structured_store_metadata(html: str) -> tuple[float | None, float | None, list[dict]]:
    matches = re.findall(
        r"<script[^>]*type=[\"']application/ld\+json[\"'][^>]*>(.*?)</script>",
        html,
        flags=re.IGNORECASE | re.DOTALL,
    )

    for raw_json in matches:
        try:
            payload = json.loads(raw_json.strip())
        except json.JSONDecodeError:
            continue

        for obj in iter_jsonld_objects(payload):
            geo = obj.get("geo")
            if not isinstance(geo, dict):
                continue

            try:
                lat = float(geo.get("latitude"))
                lon = float(geo.get("longitude"))
            except (TypeError, ValueError):
                continue

            business_hours = opening_hours_from_schema(obj.get("openingHoursSpecification"))
            return lat, lon, business_hours

    return None, None, []


def extract_business_hours(text_chunks: Iterable[str]) -> list[dict]:
    chunks = [normalize_whitespace(chunk) for chunk in text_chunks if normalize_whitespace(chunk)]
    header_index = next(
        (index for index, chunk in enumerate(chunks) if is_gold_star_hours_header(chunk)),
        None,
    )
    if header_index is None:
        header_index = next(
            (index for index, chunk in enumerate(chunks) if is_general_hours_header(chunk)),
            None,
        )
    if header_index is None:
        return []

    periods: list[dict] = []
    pending_days: list[int] | None = None
    scan_window = chunks[header_index + 1 : header_index + 1 + HOURS_SCAN_LIMIT]
    for chunk in scan_window:
        value = chunk.replace("–", "-").replace("—", "-")

        inline_match = DAY_AND_TIME_RE.match(value)
        if inline_match:
            day_label = inline_match.group(1)
            if inline_match.group(2):
                day_label = f"{day_label}-{inline_match.group(2)}"
            hours = parse_time_range(inline_match.group(3))
            if hours is not None:
                periods.extend(build_business_hour_periods(expand_day_label(day_label), hours))
                pending_days = None
                continue

        day_values = expand_day_label(value)
        if day_values:
            pending_days = day_values
            continue

        hours = parse_time_range(value)
        if pending_days and hours is not None:
            periods.extend(build_business_hour_periods(pending_days, hours))
            pending_days = None
            continue

        if periods and is_section_break(value):
            break

    unique_periods = {
        (period["day_of_week"], period["open_minutes"], period["close_minutes"]): period
        for period in periods
    }
    return [unique_periods[key] for key in sorted(unique_periods)]


def fetch_text(url: str, timeout: int) -> str:
    request = Request(
        url,
        headers={
            "User-Agent": USER_AGENT,
            "Accept": "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            "Accept-Language": "en-US,en;q=0.9",
            "Cache-Control": "no-cache",
        },
    )
    with urlopen(request, timeout=timeout) as response:
        charset = response.headers.get_content_charset() or "utf-8"
        return response.read().decode(charset, errors="replace")


def parse_links(html: str) -> LinkParser:
    parser = LinkParser()
    parser.feed(html)
    return parser


def discover_state_pages(html: str, page_url: str) -> list[str]:
    parser = parse_links(html)
    state_pages: set[str] = set()
    origin = page_origin(page_url)
    for href in parser.links:
        url = absolute_url(href, page_url)
        parsed = urlparse(url)
        if parsed.netloc != urlparse(origin).netloc:
            continue
        if STATE_SITEMAP_RE.search(parsed.path):
            state_pages.add(f"{origin}{parsed.path}")
    return sorted(state_pages)


def discover_warehouse_pages(html: str, page_url: str) -> list[str]:
    parser = parse_links(html)
    warehouse_pages: set[str] = set()
    origin = page_origin(page_url)
    for href in parser.links:
        url = absolute_url(href, page_url)
        parsed = urlparse(url)
        if parsed.netloc != urlparse(origin).netloc:
            continue
        if WAREHOUSE_PATH_RE.search(parsed.path):
            warehouse_pages.add(f"{origin}{parsed.path}")
    return sorted(warehouse_pages)


def discover_all_warehouse_pages(
    source: str,
    timeout: int,
    requested_states: set[str],
) -> list[str]:
    index_html = fetch_text(source, timeout)
    state_pages = discover_state_pages(index_html, source)

    if requested_states:
        state_pages = [
            url
            for url in state_pages
            if urlparse(url).path.rsplit("/", 1)[-1].upper() in requested_states
        ]

    warehouse_pages: list[str] = []
    for state_page in state_pages:
        print(f"[costco] state page {state_page}", file=sys.stderr)
        state_html = fetch_text(state_page, timeout)
        warehouse_pages.extend(discover_warehouse_pages(state_html, state_page))

    return sorted(set(warehouse_pages))


def warehouse_url_by_id(warehouse_pages: Iterable[str]) -> dict[str, str]:
    urls_by_id: dict[str, str] = {}
    for warehouse_url in warehouse_pages:
        match = WAREHOUSE_PATH_RE.search(urlparse(warehouse_url).path)
        if not match:
            continue
        urls_by_id[match.group(3)] = warehouse_url
    return urls_by_id


def clean_warehouse_name(title_text: str | None, h1_texts: Iterable[str], city_slug: str) -> str:
    for candidate in [title_text, *h1_texts]:
        if not candidate:
            continue
        value = normalize_whitespace(candidate)
        value = re.sub(r"\s*[\|\-]\s*Costco.*$", "", value, flags=re.IGNORECASE)
        value = re.sub(r"\s*::\s*Costco.*$", "", value, flags=re.IGNORECASE)
        if "warehouse" in value.lower():
            return value
    city_name = city_slug.replace("-", " ").title()
    return f"{city_name} Warehouse"


def extract_google_directions_url(links: Iterable[str], page_url: str) -> str | None:
    for href in links:
        url = absolute_url(href, page_url)
        if "google.com/maps/dir/" in url:
            return url
    return None


def extract_directions_address(directions_url: str, warehouse_name: str) -> str | None:
    prefixes = [
        "Costco Wholesale, ",
        f"{warehouse_name}, ",
        f"{warehouse_name.replace(' Warehouse', '')}, ",
    ]

    query = parse_qs(urlparse(directions_url).query)
    values = query.get("destination")
    if not values:
        return None
    destination = normalize_whitespace(values[0])
    for prefix in prefixes:
        if destination.startswith(prefix):
            destination = destination[len(prefix) :]
            break
    return destination


def parse_warehouse_page(html: str, warehouse_url: str) -> WarehousePage:
    match = WAREHOUSE_PATH_RE.search(urlparse(warehouse_url).path)
    if not match:
        raise ValueError(f"Could not parse warehouse URL: {warehouse_url}")

    region_code, city_slug, warehouse_id = match.groups()
    parser = parse_links(html)
    name = clean_warehouse_name(parser.title_text, parser.h1_texts, city_slug)
    directions_url = extract_google_directions_url(parser.links, warehouse_url)
    address = (
        extract_directions_address(directions_url, name) if directions_url else None
    )
    lat, lon, schema_hours = extract_structured_store_metadata(html)
    business_hours = schema_hours or extract_business_hours(parser.text_chunks)
    if not address:
        raise ValueError(f"Could not find Google directions address on warehouse page: {warehouse_url}")

    return WarehousePage(
        warehouse_url=warehouse_url,
        warehouse_id=warehouse_id,
        region_code=region_code.upper(),
        city_slug=city_slug,
        name=name,
        address=address,
        directions_url=directions_url,
        business_hours=business_hours,
        lat=lat,
        lon=lon,
    )


def extract_warehouse_business_hours(html: str) -> list[dict]:
    return extract_business_hours(parse_links(html).text_chunks)


def timezone_for_region(country_code: str, region_code: str) -> str:
    if country_code == "CA":
        return CA_REGION_TIMEZONES.get(region_code.upper(), "America/Toronto")
    return US_REGION_TIMEZONES.get(region_code.upper(), "America/New_York")


def extract_maps_place_url(snapshot: dict) -> str | None:
    candidates = []
    if isinstance(snapshot.get("url"), str):
        candidates.append(snapshot["url"])
    for value in snapshot.get("placeLinks", []):
        if isinstance(value, str):
            candidates.append(value)

    for candidate in candidates:
        normalized = candidate.lower()
        if "/maps/place/" in normalized or "/maps/preview/place/" in normalized or "?cid=" in normalized:
            return candidate
    return None


def extract_lat_lon(maps_url: str) -> tuple[float, float] | None:
    for pattern in (MAPS_AT_RE, MAPS_BANG_RE):
        match = pattern.search(maps_url)
        if match:
            return (float(match.group(1)), float(match.group(2)))
    return None


def maps_country_label(country_code: str) -> str:
    if country_code == "CA":
        return "Canada"
    return "United States"


def directions_lookup_url(directions_url: str, country_code: str) -> str:
    parsed = urlparse(directions_url)
    query = parse_qs(parsed.query)
    destination_values = query.get("destination")
    if not destination_values:
        return directions_url

    country_label = maps_country_label(country_code)
    destination = normalize_whitespace(destination_values[0])
    if country_label.lower() not in destination.lower():
        query["destination"] = [f"{destination}, {country_label}"]

    return urlunparse(parsed._replace(query=urlencode(query, doseq=True)))


def run_crowdlens_lookup(
    *,
    query: str | None = None,
    url: str | None = None,
    node_bin: str,
    crowdlens_script: str,
    cdp_url: str,
    settle_ms: int | None,
    timeout_ms: int | None,
) -> dict:
    fallback_output_path = Path("/tmp/crowdlens_last_output.json")
    fallback_error_path = Path("/tmp/crowdlens_last_error.json")
    for path in (fallback_output_path, fallback_error_path):
        try:
            path.unlink()
        except FileNotFoundError:
            pass

    if bool(query) == bool(url):
        raise ValueError("CrowdLens lookup requires exactly one of query or url")

    command = [node_bin, crowdlens_script, "--cdp-url", cdp_url]
    if query:
        command.extend(["--query", query])
    if url:
        command.extend(["--url", url])
    if settle_ms is not None:
        command.extend(["--settle-ms", str(settle_ms)])
    if timeout_ms is not None:
        command.extend(["--timeout-ms", str(timeout_ms)])

    result = subprocess.run(
        command,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        message = result.stderr.strip() or "CrowdLens returned a non-zero exit code"
        if message == "CrowdLens returned a non-zero exit code" and fallback_error_path.exists():
            message = fallback_error_path.read_text(encoding="utf-8").strip() or message
        raise RuntimeError(message)

    payload = result.stdout.strip()
    if not payload:
        if not fallback_output_path.exists():
            raise RuntimeError("CrowdLens did not return JSON on stdout or write /tmp/crowdlens_last_output.json")
        payload = fallback_output_path.read_text(encoding="utf-8")

    try:
        return json.loads(payload)
    except json.JSONDecodeError as exc:
        raise RuntimeError(f"CrowdLens returned invalid JSON: {exc}") from exc


def build_store_record(
    warehouse: WarehousePage,
    *,
    country_code: str,
    node_bin: str,
    crowdlens_script: str,
    cdp_url: str,
    settle_ms: int | None,
    timeout_ms: int | None,
) -> dict:
    maps_url = warehouse.directions_url
    lat_lon = (
        (warehouse.lat, warehouse.lon)
        if warehouse.lat is not None and warehouse.lon is not None
        else None
    )

    if lat_lon is None:
        query = f"Costco Wholesale, {warehouse.address}, {maps_country_label(country_code)}"
        lookup_url = directions_lookup_url(warehouse.directions_url, country_code)
        snapshot = run_crowdlens_lookup(
            query=None if lookup_url else query,
            url=lookup_url,
            node_bin=node_bin,
            crowdlens_script=crowdlens_script,
            cdp_url=cdp_url,
            settle_ms=settle_ms,
            timeout_ms=timeout_ms,
        )

        maps_url = extract_maps_place_url(snapshot)
        if not maps_url:
            raise RuntimeError(f"CrowdLens did not resolve a place URL for {warehouse.name}")

        lat_lon = extract_lat_lon(maps_url)
        if not lat_lon:
            raise RuntimeError(f"Could not parse coordinates from resolved maps URL for {warehouse.name}")

    return {
        "id": f"costco-{country_code.lower()}-{warehouse.warehouse_id}",
        "name": warehouse.name,
        "address": warehouse.address,
        "country": country_code,
        "region": warehouse.region_code,
        "city": warehouse.city_slug.replace("-", " ").title(),
        "timezone": timezone_for_region(country_code, warehouse.region_code),
        "lat": lat_lon[0],
        "lon": lat_lon[1],
        "canonical_maps_url": maps_url,
        "external_place_id": warehouse.warehouse_id,
        "is_active": True,
        "business_hours": warehouse.business_hours,
    }


def enrich_store_business_hours(
    stores: list[dict],
    *,
    warehouse_url_lookup: dict[str, str],
    timeout: int,
    requested_regions: set[str],
) -> tuple[list[dict], list[str]]:
    enriched_stores: list[dict] = []
    failures: list[str] = []

    stores_to_enrich = [
        store
        for store in stores
        if not requested_regions
        or str(store.get("region") or "").upper() in requested_regions
    ]

    for index, store in enumerate(stores, start=1):
        if store not in stores_to_enrich:
            enriched_stores.append(store)
            continue

        warehouse_id = str(store.get("external_place_id") or "").strip()
        updated_store = dict(store)
        if not warehouse_id:
            failures.append(f"{store.get('id', 'unknown-store')}: missing external_place_id")
            enriched_stores.append(updated_store)
            continue

        warehouse_url = warehouse_url_lookup.get(warehouse_id)
        if not warehouse_url:
            failures.append(f"{store.get('id', 'unknown-store')}: no sitemap match for warehouse {warehouse_id}")
            enriched_stores.append(updated_store)
            continue

        print(
            f"[costco] enriching {index}/{len(stores)} {warehouse_url}",
            file=sys.stderr,
        )
        try:
            warehouse_html = fetch_text(warehouse_url, timeout)
            updated_store["business_hours"] = extract_warehouse_business_hours(warehouse_html)
        except Exception as exc:  # noqa: BLE001
            failures.append(f"{warehouse_url}: {exc}")
        enriched_stores.append(updated_store)

    return enriched_stores, failures


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Generate Costco store registries from the official warehouse sitemaps."
    )
    parser.add_argument(
        "command",
        choices=sorted(COMMAND_CONFIGS),
        help="Dataset to generate.",
    )
    parser.add_argument(
        "--input",
        help="Existing JSON store registry to read and enrich.",
    )
    parser.add_argument(
        "--output",
        required=True,
        help="Path to the JSON store registry output file.",
    )
    parser.add_argument(
        "--source",
        help="Warehouse sitemap index URL. Defaults to the country-specific sitemap for the chosen command.",
    )
    parser.add_argument(
        "--state",
        dest="states",
        action="append",
        help="Optional two-letter state or province filter. Repeat for multiple regions.",
    )
    parser.add_argument(
        "--limit",
        type=int,
        help="Optional maximum number of warehouse pages to resolve.",
    )
    parser.add_argument(
        "--http-timeout",
        type=int,
        default=30,
        help="HTTP fetch timeout in seconds.",
    )
    parser.add_argument(
        "--node-bin",
        default=os.environ.get("CROWDLENS_NODE_BIN", "node"),
        help="Node executable used to run CrowdLens.",
    )
    parser.add_argument(
        "--crowdlens-script",
        default=os.environ.get("CROWDLENS_SCRIPT", "/tmp/crowdlens/crowdlens.mjs"),
        help="Path to the CrowdLens script.",
    )
    parser.add_argument(
        "--crowdlens-cdp-url",
        default=os.environ.get("CROWDLENS_CDP_URL", "http://127.0.0.1:9222"),
        help="CDP endpoint for the live Obscura session.",
    )
    parser.add_argument(
        "--settle-ms",
        type=int,
        default=int(os.environ.get("CROWDLENS_SETTLE_MS", "8000")),
        help="Optional CrowdLens page settle delay in milliseconds.",
    )
    parser.add_argument(
        "--crowdlens-timeout-ms",
        type=int,
        default=int(os.environ.get("CROWDLENS_TIMEOUT_MS", "30000")),
        help="Optional CrowdLens timeout in milliseconds.",
    )
    return parser.parse_args(argv)


def main(argv: list[str]) -> int:
    args = parse_args(argv)
    if args.command not in COMMAND_CONFIGS:
        raise ValueError(f"Unsupported command: {args.command}")

    command_config = COMMAND_CONFIGS[args.command]
    country_code = command_config["country"]
    source = args.source or command_config["source"]
    requested_regions = {state.upper() for state in args.states or []}
    warehouse_pages = discover_all_warehouse_pages(source, args.http_timeout, requested_regions)
    if args.limit is not None:
        warehouse_pages = warehouse_pages[: args.limit]

    failures: list[str] = []
    if command_config["uses_crowdlens"]:
        script_path = Path(args.crowdlens_script).expanduser().resolve()
        if not script_path.exists():
            print(f"CrowdLens script not found: {script_path}", file=sys.stderr)
            return 2

        stores = []
        for index, warehouse_url in enumerate(warehouse_pages, start=1):
            print(
                f"[costco] resolving {index}/{len(warehouse_pages)} {warehouse_url}",
                file=sys.stderr,
            )
            try:
                warehouse_html = fetch_text(warehouse_url, args.http_timeout)
                warehouse = parse_warehouse_page(warehouse_html, warehouse_url)
                store = build_store_record(
                    warehouse,
                    country_code=country_code,
                    node_bin=args.node_bin,
                    crowdlens_script=str(script_path),
                    cdp_url=args.crowdlens_cdp_url,
                    settle_ms=args.settle_ms,
                    timeout_ms=args.crowdlens_timeout_ms,
                )
                stores.append(store)
            except Exception as exc:  # noqa: BLE001
                message = f"{warehouse_url}: {exc}"
                failures.append(message)
                print(f"[costco] skip {message}", file=sys.stderr)
    else:
        if not args.input:
            print("--input is required for costco-us-hours-enrich", file=sys.stderr)
            return 2

        input_path = Path(args.input)
        stores = json.loads(input_path.read_text(encoding="utf-8"))
        stores, failures = enrich_store_business_hours(
            stores,
            warehouse_url_lookup=warehouse_url_by_id(warehouse_pages),
            timeout=args.http_timeout,
            requested_regions=requested_regions,
        )

    output_path = Path(args.output)
    output_path.parent.mkdir(parents=True, exist_ok=True)
    output_path.write_text(f"{json.dumps(stores, indent=2)}\n", encoding="utf-8")

    print(
        f"[costco] wrote {len(stores)} stores to {output_path}",
        file=sys.stderr,
    )
    if failures:
        print(
            f"[costco] skipped {len(failures)} warehouses",
            file=sys.stderr,
        )
        for failure in failures[:20]:
            print(f"[costco] {failure}", file=sys.stderr)
    return 0 if stores else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
