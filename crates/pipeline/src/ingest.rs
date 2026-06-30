use chrono::{Datelike, Timelike};

use costco_globe_shared::{
    FetchStatus, MonitorDataset, RawIngestionRecord, SignalType, Store, WeeklyBaseline,
};

use crate::crowdlens::{CrowdLensClient, CrowdLensPayload};
use crate::normalize::{build_latest_state, build_popularity_snapshot, lookup_expected_value};

pub fn build_dataset_with_client(
    stores: Vec<Store>,
    client: &dyn CrowdLensClient,
) -> MonitorDataset {
    let mut dataset = MonitorDataset {
        stores: stores.clone(),
        ..MonitorDataset::default()
    };

    for store in stores {
        match client.fetch(&store) {
            Ok(payload) => {
                let signal_type = payload.signal_type.unwrap_or(SignalType::Unavailable);
                let fetch_status = fetch_status_from_signal_type(signal_type);
                dataset.raw_ingestion_records.push(payload.into_raw_record(
                    store.id.clone(),
                    "crowdlens",
                    fetch_status,
                ));

                let baselines = weekly_baselines_from_payload(&store.id, &payload);
                let expected_value = current_expected_value(&store, &payload, &baselines);

                dataset.weekly_baselines.extend(baselines);

                let snapshot = build_popularity_snapshot(
                    &store,
                    payload.observed_at_utc,
                    payload.live_percent,
                    expected_value,
                    signal_type,
                    fetch_status,
                    payload.confidence.unwrap_or(0.0),
                );
                dataset.latest_store_state.push(build_latest_state(
                    &store,
                    &snapshot,
                    payload.is_open,
                ));
                dataset.popularity_snapshots.push(snapshot);
            }
            Err(error) => {
                let observed_at_utc = chrono::Utc::now();
                dataset.raw_ingestion_records.push(RawIngestionRecord {
                    store_id: store.id.clone(),
                    observed_at_utc,
                    source: "crowdlens".to_string(),
                    fetch_status: FetchStatus::ScrapeError,
                    raw_payload_json: serde_json::json!({ "error": error.to_string() }).to_string(),
                });

                let snapshot = build_popularity_snapshot(
                    &store,
                    observed_at_utc,
                    None,
                    None,
                    SignalType::ScrapeError,
                    FetchStatus::ScrapeError,
                    0.0,
                );
                dataset
                    .latest_store_state
                    .push(build_latest_state(&store, &snapshot, None));
                dataset.popularity_snapshots.push(snapshot);
            }
        }
    }

    dataset
}

pub fn weekly_baselines_from_payload(
    store_id: &str,
    payload: &CrowdLensPayload,
) -> Vec<WeeklyBaseline> {
    payload
        .historical_curve
        .iter()
        .map(|sample| WeeklyBaseline {
            store_id: store_id.to_string(),
            day_of_week: sample.day_of_week,
            hour: sample.hour,
            expected_value: sample.expected_percent,
        })
        .collect()
}

fn current_expected_value(
    store: &Store,
    payload: &CrowdLensPayload,
    baselines: &[WeeklyBaseline],
) -> Option<f32> {
    let timezone = store
        .timezone
        .parse::<chrono_tz::Tz>()
        .unwrap_or(chrono_tz::UTC);
    let local = payload.observed_at_utc.with_timezone(&timezone);
    let local_day_of_week = local.weekday().num_days_from_monday() as u8;
    let local_hour = local.hour() as u8;

    lookup_expected_value(baselines, &store.id, local_day_of_week, local_hour)
        .or(payload.current_usual_percent)
}

fn fetch_status_from_signal_type(signal_type: SignalType) -> FetchStatus {
    match signal_type {
        SignalType::Live | SignalType::HistoricalOnly => FetchStatus::Success,
        SignalType::Unavailable => FetchStatus::Unavailable,
        SignalType::ScrapeError => FetchStatus::ScrapeError,
    }
}
