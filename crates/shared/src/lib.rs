use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BusinessHoursPeriod {
    pub day_of_week: u8,
    pub open_minutes: u16,
    pub close_minutes: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Store {
    pub id: String,
    pub name: String,
    pub address: String,
    pub country: String,
    pub region: Option<String>,
    pub city: Option<String>,
    pub timezone: String,
    pub lat: f64,
    pub lon: f64,
    pub canonical_maps_url: Option<String>,
    pub external_place_id: Option<String>,
    pub is_active: bool,
    #[serde(default)]
    pub business_hours: Vec<BusinessHoursPeriod>,
}

impl Store {
    pub fn region_label(&self) -> String {
        match (&self.region, &self.city) {
            (Some(region), Some(city)) => format!("{city}, {region}"),
            (Some(region), None) => region.clone(),
            (None, Some(city)) => city.clone(),
            (None, None) => self.country.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FetchStatus {
    Success,
    Unavailable,
    ScrapeError,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SignalType {
    Live,
    HistoricalOnly,
    Unavailable,
    ScrapeError,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StoreStatus {
    Unavailable,
    ScrapeError,
    Historical,
    Quiet,
    Normal,
    Elevated,
    Surging,
    Extreme,
}

impl StoreStatus {
    pub fn sort_rank(self) -> u8 {
        match self {
            StoreStatus::Extreme => 7,
            StoreStatus::Surging => 6,
            StoreStatus::Elevated => 5,
            StoreStatus::Quiet => 4,
            StoreStatus::Normal => 3,
            StoreStatus::Historical => 2,
            StoreStatus::ScrapeError => 1,
            StoreStatus::Unavailable => 0,
        }
    }

    pub fn is_alertable(self) -> bool {
        matches!(
            self,
            StoreStatus::Quiet
                | StoreStatus::Elevated
                | StoreStatus::Surging
                | StoreStatus::Extreme
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RawIngestionRecord {
    pub store_id: String,
    pub observed_at_utc: DateTime<Utc>,
    pub source: String,
    pub fetch_status: FetchStatus,
    pub raw_payload_json: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PopularitySnapshot {
    pub store_id: String,
    pub observed_at_utc: DateTime<Utc>,
    pub local_day_of_week: u8,
    pub local_hour: u8,
    pub live_value: Option<f32>,
    pub expected_value: Option<f32>,
    pub anomaly_ratio: Option<f32>,
    pub anomaly_delta_pct: Option<f32>,
    pub status: StoreStatus,
    pub signal_type: SignalType,
    pub confidence: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WeeklyBaseline {
    pub store_id: String,
    pub day_of_week: u8,
    pub hour: u8,
    pub expected_value: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LatestStoreState {
    pub store_id: String,
    pub observed_at_utc: DateTime<Utc>,
    pub status: StoreStatus,
    pub anomaly_ratio: Option<f32>,
    pub anomaly_delta_pct: Option<f32>,
    pub live_value: Option<f32>,
    pub expected_value: Option<f32>,
    pub signal_type: SignalType,
    pub confidence: f32,
    pub local_time: String,
    pub is_open: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StoreListItem {
    pub store: Store,
    pub latest: Option<LatestStoreState>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StoreDossier {
    pub store: Store,
    pub latest: Option<LatestStoreState>,
    pub recent_history: Vec<PopularitySnapshot>,
    pub weekly_rhythm: Vec<WeeklyBaseline>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SignalHealth {
    pub live: usize,
    pub historical_only: usize,
    pub unavailable: usize,
    pub scrape_error: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusCount {
    pub status: StoreStatus,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct RuntimeMemory {
    pub backend_rss_mb: Option<u64>,
    pub obscura_pid: Option<u32>,
    pub obscura_rss_mb: Option<u64>,
    pub obscura_completed_scrapes_since_start: usize,
    pub dataset_snapshot_count: usize,
    pub dataset_raw_record_count: usize,
    pub dataset_inline_raw_payload_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SummaryResponse {
    pub observed_at_utc: DateTime<Utc>,
    pub total_stores: usize,
    pub live_signals: usize,
    pub signal_health: SignalHealth,
    pub status_breakdown: Vec<StatusCount>,
    pub top_anomalies: Vec<StoreListItem>,
    pub top_quiet: Vec<StoreListItem>,
    pub runtime: RuntimeMemory,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RegionSummary {
    pub region_key: String,
    pub label: String,
    pub total_stores: usize,
    pub elevated_count: usize,
    pub quiet_count: usize,
    pub top_store: Option<StoreListItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StoresResponse {
    pub stores: Vec<StoreListItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RankedStoresResponse {
    pub items: Vec<StoreListItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HistoryResponse {
    pub store_id: String,
    pub range: String,
    pub points: Vec<PopularitySnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RegionsResponse {
    pub regions: Vec<RegionSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MonitorDataset {
    pub stores: Vec<Store>,
    pub raw_ingestion_records: Vec<RawIngestionRecord>,
    pub weekly_baselines: Vec<WeeklyBaseline>,
    pub popularity_snapshots: Vec<PopularitySnapshot>,
    pub latest_store_state: Vec<LatestStoreState>,
}
