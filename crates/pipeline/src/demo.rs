use chrono::{DateTime, Datelike, Duration, Timelike, Utc};
use chrono_tz::Tz;
use serde_json::json;

use costco_globe_shared::{
    FetchStatus, MonitorDataset, PopularitySnapshot, SignalType, Store, WeeklyBaseline,
};

use crate::crowdlens::{CrowdLensPayload, HourlyPopularitySample};
use crate::normalize::{build_latest_state, build_popularity_snapshot, payload_signal_type};

#[derive(Clone, Copy)]
struct StoreSeed {
    id: &'static str,
    name: &'static str,
    address: &'static str,
    country: &'static str,
    region: &'static str,
    city: &'static str,
    timezone: &'static str,
    lat: f64,
    lon: f64,
    maps_url: &'static str,
    place_id: &'static str,
    scale: f32,
    current_multiplier: f32,
    signal_type: SignalType,
    fetch_status: FetchStatus,
    confidence: f32,
    is_open: Option<bool>,
}

const STORE_SEEDS: [StoreSeed; 8] = [
    StoreSeed {
        id: "us-sea-sodo",
        name: "Costco Seattle SoDo",
        address: "4401 4th Ave S, Seattle, WA 98134",
        country: "United States",
        region: "Washington",
        city: "Seattle",
        timezone: "America/Los_Angeles",
        lat: 47.5600,
        lon: -122.3283,
        maps_url: "https://maps.google.com/?cid=seattle-sodo",
        place_id: "place_us_sea_sodo",
        scale: 1.02,
        current_multiplier: 0.58,
        signal_type: SignalType::Live,
        fetch_status: FetchStatus::Success,
        confidence: 0.92,
        is_open: Some(true),
    },
    StoreSeed {
        id: "us-bkn-sunset",
        name: "Costco Brooklyn",
        address: "976 3rd Ave, Brooklyn, NY 11232",
        country: "United States",
        region: "New York",
        city: "Brooklyn",
        timezone: "America/New_York",
        lat: 40.6545,
        lon: -74.0109,
        maps_url: "https://maps.google.com/?cid=brooklyn-sunset",
        place_id: "place_us_bkn_sunset",
        scale: 1.08,
        current_multiplier: 1.86,
        signal_type: SignalType::Live,
        fetch_status: FetchStatus::Success,
        confidence: 0.95,
        is_open: Some(true),
    },
    StoreSeed {
        id: "ca-richmond",
        name: "Costco Richmond",
        address: "9151 Bridgeport Rd, Richmond, BC V6X 3L9",
        country: "Canada",
        region: "British Columbia",
        city: "Richmond",
        timezone: "America/Vancouver",
        lat: 49.1909,
        lon: -123.0835,
        maps_url: "https://maps.google.com/?cid=richmond-bc",
        place_id: "place_ca_richmond",
        scale: 0.96,
        current_multiplier: 0.68,
        signal_type: SignalType::Live,
        fetch_status: FetchStatus::Success,
        confidence: 0.89,
        is_open: Some(true),
    },
    StoreSeed {
        id: "jp-makuhari",
        name: "Costco Makuhari",
        address: "2-6 Toyosuna, Mihama Ward, Chiba 261-0024",
        country: "Japan",
        region: "Chiba",
        city: "Mihama",
        timezone: "Asia/Tokyo",
        lat: 35.6522,
        lon: 140.0374,
        maps_url: "https://maps.google.com/?cid=makuhari",
        place_id: "place_jp_makuhari",
        scale: 1.01,
        current_multiplier: 1.28,
        signal_type: SignalType::Live,
        fetch_status: FetchStatus::Success,
        confidence: 0.88,
        is_open: Some(true),
    },
    StoreSeed {
        id: "kr-yangjae",
        name: "Costco Yangjae",
        address: "159 Yangjae-daero, Seocho District, Seoul",
        country: "South Korea",
        region: "Seoul",
        city: "Seocho-gu",
        timezone: "Asia/Seoul",
        lat: 37.4615,
        lon: 127.0364,
        maps_url: "https://maps.google.com/?cid=yangjae",
        place_id: "place_kr_yangjae",
        scale: 1.12,
        current_multiplier: 1.56,
        signal_type: SignalType::Live,
        fetch_status: FetchStatus::Success,
        confidence: 0.93,
        is_open: Some(true),
    },
    StoreSeed {
        id: "mx-polanco",
        name: "Costco Polanco",
        address: "Blvd. Miguel de Cervantes Saavedra 397, Granada, CDMX",
        country: "Mexico",
        region: "CDMX",
        city: "Mexico City",
        timezone: "America/Mexico_City",
        lat: 19.4382,
        lon: -99.2031,
        maps_url: "https://maps.google.com/?cid=polanco",
        place_id: "place_mx_polanco",
        scale: 1.04,
        current_multiplier: 1.98,
        signal_type: SignalType::Live,
        fetch_status: FetchStatus::Success,
        confidence: 0.90,
        is_open: Some(true),
    },
    StoreSeed {
        id: "uk-watford",
        name: "Costco Watford",
        address: "Hartspring Ln, Watford WD25 8JS",
        country: "United Kingdom",
        region: "England",
        city: "Watford",
        timezone: "Europe/London",
        lat: 51.6865,
        lon: -0.3970,
        maps_url: "https://maps.google.com/?cid=watford",
        place_id: "place_uk_watford",
        scale: 0.91,
        current_multiplier: 1.00,
        signal_type: SignalType::HistoricalOnly,
        fetch_status: FetchStatus::Success,
        confidence: 0.73,
        is_open: Some(false),
    },
    StoreSeed {
        id: "au-docklands",
        name: "Costco Docklands",
        address: "381 Footscray Rd, Docklands VIC 3008",
        country: "Australia",
        region: "Victoria",
        city: "Melbourne",
        timezone: "Australia/Melbourne",
        lat: -37.8169,
        lon: 144.9367,
        maps_url: "https://maps.google.com/?cid=docklands",
        place_id: "place_au_docklands",
        scale: 0.98,
        current_multiplier: 1.00,
        signal_type: SignalType::ScrapeError,
        fetch_status: FetchStatus::ScrapeError,
        confidence: 0.20,
        is_open: None,
    },
];

pub fn build_demo_dataset(observed_at_utc: DateTime<Utc>) -> MonitorDataset {
    let stores: Vec<Store> = STORE_SEEDS.iter().map(store_from_seed).collect();
    let mut dataset = MonitorDataset {
        stores: stores.clone(),
        ..MonitorDataset::default()
    };

    for seed in STORE_SEEDS {
        let store = store_from_seed(&seed);
        let baselines = generate_weekly_baselines(&store, seed.scale);
        let history = generate_history(&store, &baselines, observed_at_utc, seed);

        let payload = build_payload(&store, &baselines, observed_at_utc, seed);
        let fetch_status = seed.fetch_status;
        dataset.raw_ingestion_records.push(payload.into_raw_record(
            store.id.clone(),
            "crowdlens",
            fetch_status,
        ));
        dataset.weekly_baselines.extend(baselines);

        if let Some(current_snapshot) = history
            .iter()
            .max_by_key(|snapshot| snapshot.observed_at_utc)
            .cloned()
        {
            dataset.latest_store_state.push(build_latest_state(
                &store,
                &current_snapshot,
                seed.is_open,
            ));
        }

        dataset.popularity_snapshots.extend(history);
    }

    dataset
}

fn store_from_seed(seed: &StoreSeed) -> Store {
    Store {
        id: seed.id.to_string(),
        name: seed.name.to_string(),
        address: seed.address.to_string(),
        country: seed.country.to_string(),
        region: Some(seed.region.to_string()),
        city: Some(seed.city.to_string()),
        timezone: seed.timezone.to_string(),
        lat: seed.lat,
        lon: seed.lon,
        canonical_maps_url: Some(seed.maps_url.to_string()),
        external_place_id: Some(seed.place_id.to_string()),
        is_active: true,
        business_hours: Vec::new(),
    }
}

fn generate_weekly_baselines(store: &Store, scale: f32) -> Vec<WeeklyBaseline> {
    let mut baselines = Vec::with_capacity(7 * 24);

    for day in 0..7_u8 {
        let weekend_boost = if day >= 5 { 1.18 } else { 1.0 };
        for hour in 0..24_u8 {
            let daypart = match hour {
                0..=6 => 2.0,
                7 => 8.0,
                8 => 18.0,
                9 => 30.0,
                10 => 48.0,
                11 => 62.0,
                12 => 82.0,
                13 => 89.0,
                14 => 77.0,
                15 => 69.0,
                16 => 64.0,
                17 => 58.0,
                18 => 47.0,
                19 => 33.0,
                20 => 18.0,
                21 => 8.0,
                _ => 4.0,
            };

            let commuter_bias = if store.country == "Japan" || store.country == "South Korea" {
                if (18..=20).contains(&hour) {
                    1.08
                } else {
                    1.0
                }
            } else {
                1.0
            };

            baselines.push(WeeklyBaseline {
                store_id: store.id.clone(),
                day_of_week: day,
                hour,
                expected_value: (daypart * weekend_boost * commuter_bias * scale).clamp(0.0, 100.0),
            });
        }
    }

    baselines
}

fn generate_history(
    store: &Store,
    baselines: &[WeeklyBaseline],
    observed_at_utc: DateTime<Utc>,
    seed: StoreSeed,
) -> Vec<PopularitySnapshot> {
    let timezone = store.timezone.parse::<Tz>().unwrap_or(chrono_tz::UTC);

    (0..24_i64)
        .rev()
        .map(|hours_ago| {
            let timestamp = observed_at_utc - Duration::hours(hours_ago);
            let local = timestamp.with_timezone(&timezone);
            let day = local.weekday().num_days_from_monday() as u8;
            let hour = local.hour() as u8;
            let expected = baselines
                .iter()
                .find(|baseline| {
                    baseline.store_id == store.id
                        && baseline.day_of_week == day
                        && baseline.hour == hour
                })
                .map(|baseline| baseline.expected_value);

            let live_value = match seed.signal_type {
                SignalType::Live => expected.map(|value| {
                    let trend =
                        1.0 + (seed.current_multiplier - 1.0) * (1.0 - (hours_ago as f32 / 28.0));
                    let ambient = 1.0 + (((23 - hours_ago) as f32) * 0.17).sin() * 0.08;
                    (value * trend * ambient).clamp(0.0, 100.0)
                }),
                SignalType::HistoricalOnly | SignalType::Unavailable | SignalType::ScrapeError => {
                    None
                }
            };

            build_popularity_snapshot(
                store,
                timestamp,
                live_value,
                expected,
                seed.signal_type,
                seed.fetch_status,
                seed.confidence,
            )
        })
        .collect()
}

fn build_payload(
    store: &Store,
    baselines: &[WeeklyBaseline],
    observed_at_utc: DateTime<Utc>,
    seed: StoreSeed,
) -> CrowdLensPayload {
    let timezone = store.timezone.parse::<Tz>().unwrap_or(chrono_tz::UTC);
    let local = observed_at_utc.with_timezone(&timezone);
    let day = local.weekday().num_days_from_monday() as u8;
    let hour = local.hour() as u8;
    let expected = baselines
        .iter()
        .find(|baseline| {
            baseline.store_id == store.id && baseline.day_of_week == day && baseline.hour == hour
        })
        .map(|baseline| baseline.expected_value);

    let live_percent = match seed.signal_type {
        SignalType::Live => {
            expected.map(|value| (value * seed.current_multiplier).clamp(0.0, 100.0))
        }
        SignalType::HistoricalOnly | SignalType::Unavailable | SignalType::ScrapeError => None,
    };

    CrowdLensPayload {
        observed_at_utc,
        live_percent,
        current_usual_percent: expected,
        is_open: seed.is_open,
        confidence: Some(seed.confidence),
        signal_type: Some(payload_signal_type_for_seed(seed)),
        historical_curve: baselines
            .iter()
            .filter(|baseline| baseline.store_id == store.id)
            .map(|baseline| HourlyPopularitySample {
                day_of_week: baseline.day_of_week,
                hour: baseline.hour,
                expected_percent: baseline.expected_value,
            })
            .collect(),
        diagnostics: json!({
            "store_id": store.id,
            "region": store.region,
            "expected_percent": expected,
            "ingest_profile": {
                "fetch_status": seed.fetch_status,
                "signal_type": seed.signal_type,
                "multiplier": seed.current_multiplier,
            }
        }),
    }
}

fn payload_signal_type_for_seed(seed: StoreSeed) -> SignalType {
    let payload = CrowdLensPayload {
        observed_at_utc: Utc::now(),
        live_percent: if matches!(seed.signal_type, SignalType::Live) {
            Some(seed.current_multiplier * 40.0)
        } else {
            None
        },
        current_usual_percent: Some(40.0),
        is_open: seed.is_open,
        confidence: Some(seed.confidence),
        signal_type: Some(seed.signal_type),
        historical_curve: Vec::new(),
        diagnostics: json!({}),
    };

    payload_signal_type(&payload, seed.fetch_status)
}
