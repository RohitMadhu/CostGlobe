use chrono::{DateTime, Datelike, Timelike, Utc};
use chrono_tz::Tz;

use costco_globe_shared::{
    FetchStatus, LatestStoreState, PopularitySnapshot, SignalType, Store, StoreStatus,
    WeeklyBaseline,
};

use crate::crowdlens::CrowdLensPayload;

pub fn format_local_time(store: &Store, observed_at_utc: DateTime<Utc>) -> String {
    let timezone = store.timezone.parse::<Tz>().unwrap_or(chrono_tz::UTC);
    let local = observed_at_utc.with_timezone(&timezone);
    local.format("%Y-%m-%d %H:%M %Z").to_string()
}

pub fn lookup_expected_value(
    baselines: &[WeeklyBaseline],
    store_id: &str,
    day_of_week: u8,
    hour: u8,
) -> Option<f32> {
    baselines
        .iter()
        .find(|baseline| {
            baseline.store_id == store_id
                && baseline.day_of_week == day_of_week
                && baseline.hour == hour
        })
        .map(|baseline| baseline.expected_value)
}

pub fn classify_status(
    live_value: Option<f32>,
    expected_value: Option<f32>,
    signal_type: SignalType,
    fetch_status: FetchStatus,
) -> StoreStatus {
    match fetch_status {
        FetchStatus::ScrapeError => return StoreStatus::ScrapeError,
        FetchStatus::Unavailable => return StoreStatus::Unavailable,
        FetchStatus::Success => {}
    }

    match signal_type {
        SignalType::ScrapeError => return StoreStatus::ScrapeError,
        SignalType::Unavailable => return StoreStatus::Unavailable,
        SignalType::HistoricalOnly => return StoreStatus::Historical,
        SignalType::Live => {}
    }

    let live = match live_value {
        Some(value) => value,
        None => return StoreStatus::Unavailable,
    };

    let expected = match expected_value {
        Some(value) if value > 0.0 => value,
        _ => return StoreStatus::Unavailable,
    };

    let ratio = live / expected;
    if ratio < 0.70 {
        StoreStatus::Quiet
    } else if ratio < 1.20 {
        StoreStatus::Normal
    } else if ratio < 1.50 {
        StoreStatus::Elevated
    } else if ratio < 1.90 {
        StoreStatus::Surging
    } else {
        StoreStatus::Extreme
    }
}

pub fn build_popularity_snapshot(
    store: &Store,
    observed_at_utc: DateTime<Utc>,
    live_value: Option<f32>,
    expected_value: Option<f32>,
    signal_type: SignalType,
    fetch_status: FetchStatus,
    confidence: f32,
) -> PopularitySnapshot {
    let timezone = store.timezone.parse::<Tz>().unwrap_or(chrono_tz::UTC);
    let local = observed_at_utc.with_timezone(&timezone);
    let local_day_of_week = local.weekday().num_days_from_monday() as u8;
    let local_hour = local.hour() as u8;

    let anomaly_ratio = match (live_value, expected_value) {
        (Some(live), Some(expected)) if expected > 0.0 => Some(live / expected),
        _ => None,
    };
    let anomaly_delta_pct = anomaly_ratio.map(|ratio| (ratio - 1.0) * 100.0);
    let status = classify_status(live_value, expected_value, signal_type, fetch_status);

    PopularitySnapshot {
        store_id: store.id.clone(),
        observed_at_utc,
        local_day_of_week,
        local_hour,
        live_value,
        expected_value,
        anomaly_ratio,
        anomaly_delta_pct,
        status,
        signal_type,
        confidence,
    }
}

pub fn build_latest_state(
    store: &Store,
    snapshot: &PopularitySnapshot,
    is_open: Option<bool>,
) -> LatestStoreState {
    LatestStoreState {
        store_id: snapshot.store_id.clone(),
        observed_at_utc: snapshot.observed_at_utc,
        status: snapshot.status,
        anomaly_ratio: snapshot.anomaly_ratio,
        anomaly_delta_pct: snapshot.anomaly_delta_pct,
        live_value: snapshot.live_value,
        expected_value: snapshot.expected_value,
        signal_type: snapshot.signal_type,
        confidence: snapshot.confidence,
        local_time: format_local_time(store, snapshot.observed_at_utc),
        is_open,
    }
}

pub fn payload_signal_type(payload: &CrowdLensPayload, fetch_status: FetchStatus) -> SignalType {
    match fetch_status {
        FetchStatus::ScrapeError => SignalType::ScrapeError,
        FetchStatus::Unavailable => SignalType::Unavailable,
        FetchStatus::Success => payload.signal_type.unwrap_or_else(|| {
            if payload.live_percent.is_some() {
                SignalType::Live
            } else {
                SignalType::HistoricalOnly
            }
        }),
    }
}
