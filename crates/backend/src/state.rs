use std::cmp::Ordering;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::hash::{Hash, Hasher};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

use chrono::{DateTime, Datelike, Timelike, Utc, Weekday};
use chrono_tz::Tz;
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinSet;
use tokio::time::{sleep, sleep_until, Duration, Instant};
use tracing::{info, warn};

use costco_globe_pipeline::{
    build_dataset_with_client, build_demo_dataset, build_latest_state, build_popularity_snapshot,
    lookup_expected_value, CommandCrowdLensClient,
};
use costco_globe_shared::{
    FetchStatus, HistoryResponse, LatestStoreState, MonitorDataset, RankedStoresResponse,
    RegionSummary, RegionsResponse, RuntimeMemory, SignalHealth, SignalType, StatusCount, Store,
    StoreDossier, StoreListItem, StoreStatus, StoresResponse, SummaryResponse,
};

#[derive(Debug, Clone)]
pub struct AppState {
    pub dataset: Arc<RwLock<MonitorDataset>>,
    pub runtime: Arc<RwLock<RuntimeMemory>>,
}

impl AppState {
    pub fn bootstrap() -> anyhow::Result<Self> {
        if let Some(config) = LiveBootstrapConfig::from_env()? {
            build_live_state(config)
        } else {
            Ok(Self {
                dataset: Arc::new(RwLock::new(build_demo_dataset(Utc::now()))),
                runtime: Arc::new(RwLock::new(RuntimeMemory::default())),
            })
        }
    }
}

pub fn stores_response(dataset: &MonitorDataset) -> StoresResponse {
    let latest = latest_by_store_id(dataset);
    let mut stores = dataset
        .stores
        .iter()
        .cloned()
        .map(|store| StoreListItem {
            latest: latest.get(&store.id).cloned(),
            store,
        })
        .collect::<Vec<_>>();

    stores.sort_by(|left, right| left.store.name.cmp(&right.store.name));
    StoresResponse { stores }
}

pub fn store_dossier(dataset: &MonitorDataset, store_id: &str) -> Option<StoreDossier> {
    let latest = latest_by_store_id(dataset);
    let store = dataset
        .stores
        .iter()
        .find(|store| store.id == store_id)?
        .clone();

    let mut history = dataset
        .popularity_snapshots
        .iter()
        .filter(|snapshot| snapshot.store_id == store_id)
        .cloned()
        .collect::<Vec<_>>();
    history.sort_by_key(|snapshot| snapshot.observed_at_utc);

    let mut weekly_rhythm = dataset
        .weekly_baselines
        .iter()
        .filter(|baseline| baseline.store_id == store_id)
        .cloned()
        .collect::<Vec<_>>();
    weekly_rhythm.sort_by_key(|baseline| (baseline.day_of_week, baseline.hour));

    Some(StoreDossier {
        store,
        latest: latest.get(store_id).cloned(),
        recent_history: history,
        weekly_rhythm,
    })
}

pub fn history_response(
    dataset: &MonitorDataset,
    store_id: &str,
    range: &str,
) -> Option<HistoryResponse> {
    let range_hours = parse_range_hours(range);
    let cutoff = Utc::now() - chrono::Duration::hours(range_hours as i64);
    let mut points = dataset
        .popularity_snapshots
        .iter()
        .filter(|snapshot| snapshot.store_id == store_id && snapshot.observed_at_utc >= cutoff)
        .cloned()
        .collect::<Vec<_>>();
    if points.is_empty() {
        return None;
    }

    points.sort_by_key(|snapshot| snapshot.observed_at_utc);

    Some(HistoryResponse {
        store_id: store_id.to_string(),
        range: range.to_string(),
        points,
    })
}

pub fn anomalies_response(dataset: &MonitorDataset, limit: usize) -> RankedStoresResponse {
    RankedStoresResponse {
        items: ranked_items(dataset, limit, RankingMode::Busy),
    }
}

pub fn quiet_response(dataset: &MonitorDataset, limit: usize) -> RankedStoresResponse {
    RankedStoresResponse {
        items: ranked_items(dataset, limit, RankingMode::Quiet),
    }
}

pub fn summary_response(dataset: &MonitorDataset, runtime: RuntimeMemory) -> SummaryResponse {
    let latest = latest_by_store_id(dataset);
    let states = latest.values().cloned().collect::<Vec<_>>();

    let signal_health = SignalHealth {
        live: states
            .iter()
            .filter(|state| matches!(state.signal_type, costco_globe_shared::SignalType::Live))
            .count(),
        historical_only: states
            .iter()
            .filter(|state| {
                matches!(
                    state.signal_type,
                    costco_globe_shared::SignalType::HistoricalOnly
                )
            })
            .count(),
        unavailable: states
            .iter()
            .filter(|state| {
                matches!(
                    state.signal_type,
                    costco_globe_shared::SignalType::Unavailable
                )
            })
            .count(),
        scrape_error: states
            .iter()
            .filter(|state| {
                matches!(
                    state.signal_type,
                    costco_globe_shared::SignalType::ScrapeError
                )
            })
            .count(),
    };

    let status_breakdown = [
        StoreStatus::Extreme,
        StoreStatus::Surging,
        StoreStatus::Elevated,
        StoreStatus::Quiet,
        StoreStatus::Normal,
        StoreStatus::Historical,
        StoreStatus::ScrapeError,
        StoreStatus::Unavailable,
    ]
    .into_iter()
    .map(|status| StatusCount {
        status,
        count: states.iter().filter(|state| state.status == status).count(),
    })
    .collect::<Vec<_>>();

    SummaryResponse {
        observed_at_utc: states
            .iter()
            .map(|state| state.observed_at_utc)
            .max()
            .unwrap_or_else(Utc::now),
        total_stores: dataset.stores.len(),
        live_signals: signal_health.live,
        signal_health,
        status_breakdown,
        top_anomalies: ranked_items(dataset, 5, RankingMode::Busy),
        top_quiet: ranked_items(dataset, 5, RankingMode::Quiet),
        runtime,
    }
}

pub fn runtime_memory_response(dataset: &MonitorDataset, runtime: &RuntimeMemory) -> RuntimeMemory {
    let mut runtime = runtime.clone();
    runtime.backend_rss_mb = current_process_rss_mb();
    runtime.dataset_snapshot_count = dataset.popularity_snapshots.len();
    runtime.dataset_raw_record_count = dataset.raw_ingestion_records.len();
    runtime.dataset_inline_raw_payload_bytes = dataset
        .raw_ingestion_records
        .iter()
        .map(|record| record.raw_payload_json.len())
        .sum();
    runtime
}

pub fn regions_response(dataset: &MonitorDataset) -> RegionsResponse {
    let latest = latest_by_store_id(dataset);
    let mut grouped: HashMap<String, Vec<StoreListItem>> = HashMap::new();

    for store in &dataset.stores {
        let key = format!(
            "{}::{}",
            store.country,
            store
                .region
                .clone()
                .unwrap_or_else(|| "Unknown".to_string())
        );
        grouped.entry(key).or_default().push(StoreListItem {
            store: store.clone(),
            latest: latest.get(&store.id).cloned(),
        });
    }

    let mut regions = grouped
        .into_iter()
        .map(|(region_key, items)| {
            let label = items
                .first()
                .map(|item| format!("{}, {}", item.store.region_label(), item.store.country))
                .unwrap_or_else(|| "Unknown".to_string());
            let elevated_count = items
                .iter()
                .filter(|item| {
                    item.latest
                        .as_ref()
                        .map(|state| {
                            matches!(
                                state.status,
                                StoreStatus::Elevated | StoreStatus::Surging | StoreStatus::Extreme
                            )
                        })
                        .unwrap_or(false)
                })
                .count();
            let quiet_count = items
                .iter()
                .filter(|item| {
                    item.latest
                        .as_ref()
                        .map(|state| state.status == StoreStatus::Quiet)
                        .unwrap_or(false)
                })
                .count();
            let top_store = items
                .iter()
                .max_by(|left, right| compare_magnitude(&left.latest, &right.latest))
                .cloned();

            RegionSummary {
                region_key,
                label,
                total_stores: items.len(),
                elevated_count,
                quiet_count,
                top_store,
            }
        })
        .collect::<Vec<_>>();

    regions.sort_by(|left, right| left.label.cmp(&right.label));
    RegionsResponse { regions }
}

#[derive(Clone, Copy)]
enum RankingMode {
    Busy,
    Quiet,
}

fn ranked_items(dataset: &MonitorDataset, limit: usize, mode: RankingMode) -> Vec<StoreListItem> {
    let latest = latest_by_store_id(dataset);
    let mut items = dataset
        .stores
        .iter()
        .cloned()
        .map(|store| StoreListItem {
            latest: latest.get(&store.id).cloned(),
            store,
        })
        .filter(|item| match mode {
            RankingMode::Busy => item
                .latest
                .as_ref()
                .and_then(|state| state.anomaly_delta_pct)
                .map(|delta| delta > 0.0)
                .unwrap_or(false),
            RankingMode::Quiet => item
                .latest
                .as_ref()
                .and_then(|state| state.anomaly_delta_pct)
                .map(|delta| delta < 0.0)
                .unwrap_or(false),
        })
        .collect::<Vec<_>>();

    items.sort_by(|left, right| match mode {
        RankingMode::Busy => compare_desc(left.latest.as_ref(), right.latest.as_ref()),
        RankingMode::Quiet => compare_asc(left.latest.as_ref(), right.latest.as_ref()),
    });
    items.truncate(limit);
    items
}

fn latest_by_store_id(dataset: &MonitorDataset) -> HashMap<String, LatestStoreState> {
    dataset
        .latest_store_state
        .iter()
        .cloned()
        .map(|state| (state.store_id.clone(), state))
        .collect()
}

fn compare_desc(left: Option<&LatestStoreState>, right: Option<&LatestStoreState>) -> Ordering {
    let left_delta = left
        .and_then(|state| state.anomaly_delta_pct)
        .unwrap_or(f32::MIN);
    let right_delta = right
        .and_then(|state| state.anomaly_delta_pct)
        .unwrap_or(f32::MIN);
    right_delta
        .partial_cmp(&left_delta)
        .unwrap_or(Ordering::Equal)
}

fn compare_asc(left: Option<&LatestStoreState>, right: Option<&LatestStoreState>) -> Ordering {
    let left_delta = left
        .and_then(|state| state.anomaly_delta_pct)
        .unwrap_or(0.0);
    let right_delta = right
        .and_then(|state| state.anomaly_delta_pct)
        .unwrap_or(0.0);
    left_delta
        .partial_cmp(&right_delta)
        .unwrap_or(Ordering::Equal)
}

fn compare_magnitude(
    left: &Option<LatestStoreState>,
    right: &Option<LatestStoreState>,
) -> Ordering {
    let left_mag = left
        .as_ref()
        .and_then(|state| state.anomaly_delta_pct)
        .map(f32::abs)
        .unwrap_or(0.0);
    let right_mag = right
        .as_ref()
        .and_then(|state| state.anomaly_delta_pct)
        .map(f32::abs)
        .unwrap_or(0.0);

    left_mag.partial_cmp(&right_mag).unwrap_or(Ordering::Equal)
}

fn parse_range_hours(range: &str) -> usize {
    range
        .trim_end_matches('h')
        .parse::<usize>()
        .ok()
        .filter(|hours| *hours > 0)
        .unwrap_or(24)
}

#[derive(Debug, Clone)]
struct LiveBootstrapConfig {
    store_registry_path: String,
    crowdlens_script: String,
    crowdlens_cdp_url: String,
    crowdlens_node_bin: String,
    crowdlens_settle_ms: Option<u64>,
    crowdlens_timeout_ms: Option<u64>,
    crowdlens_popular_times_wait_ms: Option<u64>,
    crowdlens_block_heavy_resources: bool,
    crowdlens_heavy_resource_profile: String,
    crowdlens_post_detach_resample: bool,
    crowdlens_file_backed_output: bool,
    crowdlens_compact_diagnostics: bool,
    obscura: Option<ObscuraProcessConfig>,
    store_limit: Option<usize>,
    refresh_minutes: u64,
    max_concurrency: usize,
    max_stores_per_cycle: Option<usize>,
    scheduler_tick_seconds: u64,
    dispatch_delay_min_seconds: u64,
    dispatch_delay_max_seconds: u64,
    max_scrape_delay_minutes: u64,
    query_only_error_cooldown_minutes: u64,
    history_retention_hours: u64,
    raw_records_per_store: usize,
    raw_payload_archive_dir: Option<String>,
    inline_raw_payload_max_bytes: usize,
    skip_query_only_stores: bool,
}

#[derive(Debug, Clone)]
struct StoreScheduleState {
    next_scrape_at: DateTime<Utc>,
    last_scraped_at: Option<DateTime<Utc>>,
    last_success_at: Option<DateTime<Utc>>,
    consecutive_failures: u32,
    last_signal_type: SignalType,
    last_status: StoreStatus,
    last_open_state: Option<bool>,
}

#[derive(Debug)]
struct ScheduledFetchResult {
    store: Store,
    dataset: Option<MonitorDataset>,
}

#[derive(Debug, Clone)]
struct ObscuraProcessConfig {
    bin: String,
    port: u16,
    storage_dir: String,
    workers: usize,
    stealth: bool,
    extra_args: Vec<String>,
    recycle_after_scrapes: Option<usize>,
    recycle_rss_mb: Option<u64>,
}

#[derive(Debug)]
struct ObscuraSupervisor {
    config: ObscuraProcessConfig,
    child: Option<Child>,
    completed_scrapes_since_start: usize,
}

impl LiveBootstrapConfig {
    fn from_env() -> anyhow::Result<Option<Self>> {
        let store_registry_path = match env::var("COSTCO_GLOBE_STORE_REGISTRY") {
            Ok(value) => value,
            Err(_) => return Ok(None),
        };

        let dispatch_delay_min_seconds = env::var("COSTCO_GLOBE_DISPATCH_DELAY_MIN_SECONDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        let dispatch_delay_max_seconds = env::var("COSTCO_GLOBE_DISPATCH_DELAY_MAX_SECONDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(dispatch_delay_min_seconds)
            .max(dispatch_delay_min_seconds);
        let resource_profile = env::var("COSTCO_GLOBE_RESOURCE_PROFILE")
            .unwrap_or_else(|_| "local".to_string())
            .to_ascii_lowercase();
        let vm_profile = matches!(resource_profile.as_str(), "vm" | "tiny" | "tiny-vm");

        Ok(Some(Self {
            store_registry_path,
            crowdlens_script: env::var("CROWDLENS_SCRIPT")
                .unwrap_or_else(|_| "/tmp/crowdlens/crowdlens.mjs".to_string()),
            crowdlens_cdp_url: env::var("CROWDLENS_CDP_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:9222".to_string()),
            crowdlens_node_bin: env::var("CROWDLENS_NODE_BIN")
                .unwrap_or_else(|_| "node".to_string()),
            crowdlens_settle_ms: env::var("CROWDLENS_SETTLE_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .or(vm_profile.then_some(750)),
            crowdlens_timeout_ms: env::var("CROWDLENS_TIMEOUT_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .or(vm_profile.then_some(30_000)),
            crowdlens_popular_times_wait_ms: env::var("CROWDLENS_POPULAR_TIMES_WAIT_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .or(vm_profile.then_some(4_000)),
            crowdlens_block_heavy_resources: env_flag_default(
                "CROWDLENS_BLOCK_HEAVY_RESOURCES",
                true,
            ),
            crowdlens_heavy_resource_profile: env::var("CROWDLENS_HEAVY_RESOURCE_PROFILE")
                .unwrap_or_else(|_| "safe".to_string()),
            crowdlens_post_detach_resample: env_flag_default(
                "CROWDLENS_POST_DETACH_RESAMPLE",
                true,
            ),
            crowdlens_file_backed_output: env_flag_default(
                "CROWDLENS_FILE_BACKED_OUTPUT",
                vm_profile,
            ),
            crowdlens_compact_diagnostics: env_flag_default(
                "CROWDLENS_COMPACT_DIAGNOSTICS",
                vm_profile,
            ),
            obscura: build_obscura_process_config(vm_profile),
            store_limit: env::var("COSTCO_GLOBE_STORE_LIMIT")
                .ok()
                .and_then(|value| value.parse::<usize>().ok()),
            refresh_minutes: env::var("COSTCO_GLOBE_REFRESH_MINUTES")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(10),
            max_concurrency: env::var("COSTCO_GLOBE_MAX_CONCURRENCY")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(1),
            max_stores_per_cycle: env::var("COSTCO_GLOBE_MAX_STORES_PER_CYCLE")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .filter(|value| *value > 0)
                .or(vm_profile.then_some(12)),
            scheduler_tick_seconds: env::var("COSTCO_GLOBE_SCHEDULER_TICK_SECONDS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(30),
            dispatch_delay_min_seconds,
            dispatch_delay_max_seconds,
            max_scrape_delay_minutes: env::var("COSTCO_GLOBE_MAX_SCRAPE_DELAY_MINUTES")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(if vm_profile { 12 * 60 } else { 2 * 60 }),
            query_only_error_cooldown_minutes: env::var(
                "COSTCO_GLOBE_QUERY_ONLY_ERROR_COOLDOWN_MINUTES",
            )
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(if vm_profile { 6 * 60 } else { 2 * 60 }),
            history_retention_hours: env::var("COSTCO_GLOBE_HISTORY_RETENTION_HOURS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|value| *value >= 24)
                .unwrap_or(if vm_profile { 30 } else { 48 }),
            raw_records_per_store: env::var("COSTCO_GLOBE_RAW_RECORDS_PER_STORE")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(if vm_profile { 1 } else { 2 }),
            raw_payload_archive_dir: env::var("COSTCO_GLOBE_RAW_PAYLOAD_ARCHIVE_DIR")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .or_else(|| vm_profile.then(|| "/tmp/costco-globe-raw-payloads".to_string())),
            inline_raw_payload_max_bytes: env::var("COSTCO_GLOBE_INLINE_RAW_PAYLOAD_MAX_BYTES")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(if vm_profile { 2 * 1024 } else { usize::MAX }),
            skip_query_only_stores: env_flag_default(
                "COSTCO_GLOBE_SKIP_QUERY_ONLY_STORES",
                vm_profile,
            ),
        }))
    }
}

fn env_flag_default(name: &str, default: bool) -> bool {
    env::var(name)
        .map(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(default)
}

fn build_obscura_process_config(vm_profile: bool) -> Option<ObscuraProcessConfig> {
    let bin = env::var("OBSCURA_BIN")
        .ok()
        .filter(|value| !value.trim().is_empty())?;
    let port = env::var("OBSCURA_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(9222);
    let storage_dir =
        env::var("OBSCURA_STORAGE_DIR").unwrap_or_else(|_| "/tmp/costco-globe-obscura".to_string());
    let workers = env::var("OBSCURA_WORKERS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(1);
    let recycle_after_scrapes = env::var("OBSCURA_RECYCLE_AFTER_SCRAPES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .or(vm_profile.then_some(50));
    let recycle_rss_mb = env::var("OBSCURA_RECYCLE_RSS_MB")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .or(vm_profile.then_some(220));
    let extra_args = env::var("OBSCURA_EXTRA_ARGS")
        .ok()
        .map(|value| value.split_whitespace().map(ToString::to_string).collect())
        .unwrap_or_default();

    Some(ObscuraProcessConfig {
        bin,
        port,
        storage_dir,
        workers,
        stealth: env_flag_default("OBSCURA_STEALTH", true),
        extra_args,
        recycle_after_scrapes,
        recycle_rss_mb,
    })
}

impl ObscuraSupervisor {
    fn new(config: ObscuraProcessConfig) -> Self {
        Self {
            config,
            child: None,
            completed_scrapes_since_start: 0,
        }
    }

    fn ensure_running(&mut self) {
        let needs_start = match self.child.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(Some(status)) => {
                    warn!(?status, "managed Obscura process exited; restarting");
                    true
                }
                Ok(None) => false,
                Err(error) => {
                    warn!(?error, "failed to poll managed Obscura process; restarting");
                    true
                }
            },
            None => true,
        };

        if needs_start {
            self.stop_child();
            self.start_child();
        }
    }

    fn record_completed_scrape(&mut self) {
        self.completed_scrapes_since_start = self.completed_scrapes_since_start.saturating_add(1);
    }

    fn recycle_if_needed(&mut self) {
        self.ensure_running();

        let scrape_limit_hit = self
            .config
            .recycle_after_scrapes
            .map(|limit| self.completed_scrapes_since_start >= limit)
            .unwrap_or(false);
        let rss_limit_hit = match (self.config.recycle_rss_mb, self.child.as_ref()) {
            (Some(limit_mb), Some(child)) => process_rss_kb(child.id())
                .map(|rss_kb| rss_kb > limit_mb.saturating_mul(1024))
                .unwrap_or(false),
            _ => false,
        };

        if scrape_limit_hit || rss_limit_hit {
            info!(
                completed_scrapes_since_start = self.completed_scrapes_since_start,
                recycle_after_scrapes = self.config.recycle_after_scrapes.unwrap_or(0),
                recycle_rss_mb = self.config.recycle_rss_mb.unwrap_or(0),
                "recycling managed Obscura process"
            );
            self.stop_child();
            self.start_child();
        }
    }

    fn start_child(&mut self) {
        let mut command = Command::new(&self.config.bin);
        command
            .arg("serve")
            .arg("--port")
            .arg(self.config.port.to_string())
            .arg("--workers")
            .arg(self.config.workers.to_string())
            .arg("--storage-dir")
            .arg(&self.config.storage_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        if self.config.stealth {
            command.arg("--stealth");
        }
        command.args(&self.config.extra_args);

        match command.spawn() {
            Ok(child) => {
                info!(
                    pid = child.id(),
                    port = self.config.port,
                    workers = self.config.workers,
                    "started managed Obscura process"
                );
                self.child = Some(child);
                self.completed_scrapes_since_start = 0;
            }
            Err(error) => {
                warn!(
                    ?error,
                    obscura_bin = %self.config.bin,
                    "failed to start managed Obscura process"
                );
                self.child = None;
            }
        }
    }

    fn stop_child(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };

        let pid = child.id();
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }

        if let Err(error) = child.kill() {
            warn!(?error, pid, "failed to kill managed Obscura process");
            return;
        }
        let _ = child.wait();
        info!(pid, "stopped managed Obscura process");
    }

    fn runtime_memory(&self) -> RuntimeMemory {
        let obscura_pid = self.child.as_ref().map(|child| child.id());
        RuntimeMemory {
            obscura_pid,
            obscura_rss_mb: obscura_pid.and_then(process_rss_mb),
            obscura_completed_scrapes_since_start: self.completed_scrapes_since_start,
            ..RuntimeMemory::default()
        }
    }
}

impl Drop for ObscuraSupervisor {
    fn drop(&mut self) {
        self.stop_child();
    }
}

fn process_rss_kb(pid: u32) -> Option<u64> {
    let output = Command::new("ps")
        .arg("-o")
        .arg("rss=")
        .arg("-p")
        .arg(pid.to_string())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<u64>()
        .ok()
}

fn process_rss_mb(pid: u32) -> Option<u64> {
    process_rss_kb(pid).map(|rss_kb| rss_kb.div_ceil(1024))
}

fn current_process_rss_mb() -> Option<u64> {
    process_rss_mb(std::process::id())
}

async fn update_obscura_runtime_metrics(
    runtime: &Arc<RwLock<RuntimeMemory>>,
    obscura: &Arc<Mutex<ObscuraSupervisor>>,
) {
    let obscura_runtime = obscura.lock().await.runtime_memory();
    let mut runtime = runtime.write().await;
    runtime.obscura_pid = obscura_runtime.obscura_pid;
    runtime.obscura_rss_mb = obscura_runtime.obscura_rss_mb;
    runtime.obscura_completed_scrapes_since_start =
        obscura_runtime.obscura_completed_scrapes_since_start;
}

fn build_live_state(config: LiveBootstrapConfig) -> anyhow::Result<AppState> {
    let registry_json = fs::read_to_string(&config.store_registry_path)?;
    let mut stores: Vec<Store> = serde_json::from_str(&registry_json)?;
    stores.retain(|store| store.is_active);
    if let Some(limit) = config.store_limit {
        stores.truncate(limit);
    }

    let dataset = Arc::new(RwLock::new(seed_live_dataset(stores.clone())));
    let runtime = Arc::new(RwLock::new(RuntimeMemory::default()));
    spawn_background_live_refresh(dataset.clone(), runtime.clone(), stores, config);

    Ok(AppState { dataset, runtime })
}

fn seed_live_dataset(stores: Vec<Store>) -> MonitorDataset {
    let observed_at_utc = Utc::now();
    let latest_store_state = stores
        .iter()
        .map(|store| {
            let is_likely_open = likely_open_for_scrape(store, observed_at_utc);
            let snapshot = build_popularity_snapshot(
                store,
                observed_at_utc,
                None,
                None,
                SignalType::Unavailable,
                FetchStatus::Unavailable,
                0.0,
            );
            build_latest_state(store, &snapshot, (!is_likely_open).then_some(false))
        })
        .collect();

    MonitorDataset {
        stores,
        latest_store_state,
        ..MonitorDataset::default()
    }
}

fn build_live_client(config: &LiveBootstrapConfig) -> CommandCrowdLensClient {
    let mut client =
        CommandCrowdLensClient::new(&config.crowdlens_script, &config.crowdlens_cdp_url)
            .with_node_executable(&config.crowdlens_node_bin)
            .with_block_heavy_resources(config.crowdlens_block_heavy_resources)
            .with_block_heavy_resource_profile(&config.crowdlens_heavy_resource_profile)
            .with_post_detach_resample(config.crowdlens_post_detach_resample)
            .with_file_backed_output(config.crowdlens_file_backed_output)
            .with_compact_diagnostics(config.crowdlens_compact_diagnostics);
    if let Some(settle_ms) = config.crowdlens_settle_ms {
        client = client.with_settle_ms(settle_ms);
    }
    if let Some(timeout_ms) = config.crowdlens_timeout_ms {
        client = client.with_timeout_ms(timeout_ms);
    }
    if let Some(popular_times_wait_ms) = config.crowdlens_popular_times_wait_ms {
        client = client.with_popular_times_wait_ms(popular_times_wait_ms);
    }
    client
}

fn spawn_background_live_refresh(
    dataset: Arc<RwLock<MonitorDataset>>,
    runtime: Arc<RwLock<RuntimeMemory>>,
    stores: Vec<Store>,
    config: LiveBootstrapConfig,
) {
    tokio::spawn(async move {
        let total_stores = stores.len();
        let mut schedule_states = build_initial_schedule_states(&stores, &config);
        let obscura = config
            .obscura
            .clone()
            .map(|obscura_config| Arc::new(Mutex::new(ObscuraSupervisor::new(obscura_config))));
        if let Some(obscura) = &obscura {
            obscura.lock().await.ensure_running();
            update_obscura_runtime_metrics(&runtime, obscura).await;
            sleep(Duration::from_millis(750)).await;
        }
        info!(
            store_count = total_stores,
            refresh_minutes = config.refresh_minutes,
            max_concurrency = config.max_concurrency,
            scheduler_tick_seconds = config.scheduler_tick_seconds,
            "starting background live scrape scheduler"
        );

        loop {
            run_live_refresh_cycle(
                &dataset,
                &runtime,
                &stores,
                &config,
                &mut schedule_states,
                &obscura,
            )
            .await;
            sleep(next_scheduler_sleep(
                &stores,
                &schedule_states,
                &config,
                Utc::now(),
            ))
            .await;
        }
    });
}

async fn run_live_refresh_cycle(
    dataset: &Arc<RwLock<MonitorDataset>>,
    runtime: &Arc<RwLock<RuntimeMemory>>,
    stores: &[Store],
    config: &LiveBootstrapConfig,
    schedule_states: &mut HashMap<String, StoreScheduleState>,
    obscura: &Option<Arc<Mutex<ObscuraSupervisor>>>,
) {
    let observed_at_utc = Utc::now();
    let (mut eligible_stores, closed_stores): (Vec<_>, Vec<_>) = stores
        .iter()
        .cloned()
        .partition(|store| likely_open_for_scrape(store, observed_at_utc));
    if config.skip_query_only_stores {
        eligible_stores.retain(store_has_direct_maps_place_target);
    }

    sync_open_state_flags(
        schedule_states,
        &eligible_stores,
        &closed_stores,
        observed_at_utc,
        config,
    );
    update_closed_store_states(dataset, &closed_stores, observed_at_utc).await;

    let mut due_stores = eligible_stores
        .into_iter()
        .filter(|store| {
            schedule_states
                .get(&store.id)
                .map(|state| state.next_scrape_at <= observed_at_utc)
                .unwrap_or(true)
        })
        .collect::<Vec<_>>();

    if due_stores.is_empty() {
        return;
    }

    if let Some(obscura) = obscura {
        obscura.lock().await.ensure_running();
        update_obscura_runtime_metrics(runtime, obscura).await;
    }

    due_stores
        .sort_by(|left, right| compare_due_stores(left, right, schedule_states, observed_at_utc));

    let total_due_before_cap = due_stores.len();
    if let Some(max_stores_per_cycle) = config.max_stores_per_cycle {
        due_stores.truncate(max_stores_per_cycle);
    }

    info!(
        due_store_count = due_stores.len(),
        total_due_store_count = total_due_before_cap,
        closed_store_count = closed_stores.len(),
        max_concurrency = config.max_concurrency,
        max_stores_per_cycle = config.max_stores_per_cycle.unwrap_or(0),
        dispatch_delay_min_seconds = config.dispatch_delay_min_seconds,
        dispatch_delay_max_seconds = config.dispatch_delay_max_seconds,
        "dispatching scheduled live scrape batch"
    );

    let total_due = due_stores.len();
    let mut pending = due_stores.into_iter();
    let mut workers = JoinSet::new();
    let max_concurrency = config.max_concurrency.max(1).min(total_due);
    let mut next_dispatch_at = Instant::now();
    let mut completed = 0usize;
    while pending.len() > 0 || !workers.is_empty() {
        tokio::select! {
            biased;

            result = workers.join_next(), if !workers.is_empty() => {
                match result {
                    Some(Ok(ScheduledFetchResult {
                        store,
                        dataset: store_dataset,
                    })) => {
                        let latest_state = store_dataset
                            .as_ref()
                            .and_then(|dataset| dataset.latest_store_state.first().cloned());
                        update_schedule_after_fetch(
                            schedule_states,
                            &store,
                            latest_state.as_ref(),
                            config,
                        );
                        if let Some(store_dataset) = store_dataset {
                            merge_store_dataset(dataset, store_dataset, config).await;
                        }
                        if let Some(obscura) = obscura {
                            obscura.lock().await.record_completed_scrape();
                            update_obscura_runtime_metrics(runtime, obscura).await;
                        }
                        completed += 1;
                        info!(
                            store_id = %store.id,
                            store_name = %store.name,
                            progress = format!("{}/{}", completed, total_due),
                            "updated scheduled live store state"
                        );
                    }
                    Some(Err(error)) => {
                        warn!(?error, "scheduled live scrape worker join failed");
                    }
                    None => {}
                }
            }

            _ = sleep_until(next_dispatch_at), if pending.len() > 0 && workers.len() < max_concurrency => {
                if let Some(store) = pending.next() {
                    let dispatch_delay = next_dispatch_delay(&store, config, Utc::now());
                    spawn_scheduled_fetch(&mut workers, store, config.clone());
                    next_dispatch_at = Instant::now() + dispatch_delay;
                }
            }
        }
    }

    info!(
        due_store_count = total_due,
        closed_store_count = closed_stores.len(),
        "scheduled live scrape batch complete"
    );

    if let Some(obscura) = obscura {
        obscura.lock().await.recycle_if_needed();
        update_obscura_runtime_metrics(runtime, obscura).await;
    }
}

fn next_dispatch_delay(
    store: &Store,
    config: &LiveBootstrapConfig,
    observed_at_utc: DateTime<Utc>,
) -> Duration {
    let minimum = config.dispatch_delay_min_seconds;
    let maximum = config.dispatch_delay_max_seconds.max(minimum);
    if maximum == minimum {
        return Duration::from_secs(minimum);
    }

    let spread = maximum - minimum + 1;
    let bucket = observed_at_utc.timestamp_millis();
    let offset = deterministic_hash(&(store.id.as_str(), bucket)) % spread;
    Duration::from_secs(minimum + offset)
}

fn build_initial_schedule_states(
    stores: &[Store],
    config: &LiveBootstrapConfig,
) -> HashMap<String, StoreScheduleState> {
    let observed_at_utc = Utc::now();
    stores
        .iter()
        .cloned()
        .map(|store| {
            let is_open = likely_open_for_scrape(&store, observed_at_utc);
            (
                store.id,
                StoreScheduleState {
                    next_scrape_at: if is_open {
                        observed_at_utc
                    } else {
                        observed_at_utc
                            + chrono::Duration::seconds(config.scheduler_tick_seconds as i64)
                    },
                    last_scraped_at: None,
                    last_success_at: None,
                    consecutive_failures: 0,
                    last_signal_type: SignalType::Unavailable,
                    last_status: StoreStatus::Unavailable,
                    last_open_state: Some(is_open),
                },
            )
        })
        .collect()
}

fn sync_open_state_flags(
    schedule_states: &mut HashMap<String, StoreScheduleState>,
    eligible_stores: &[Store],
    closed_stores: &[Store],
    observed_at_utc: DateTime<Utc>,
    config: &LiveBootstrapConfig,
) {
    for store in eligible_stores {
        let state = schedule_states
            .entry(store.id.clone())
            .or_insert_with(|| StoreScheduleState {
                next_scrape_at: observed_at_utc,
                last_scraped_at: None,
                last_success_at: None,
                consecutive_failures: 0,
                last_signal_type: SignalType::Unavailable,
                last_status: StoreStatus::Unavailable,
                last_open_state: Some(true),
            });
        if state.last_open_state == Some(false) {
            state.next_scrape_at = observed_at_utc
                + chrono::Duration::seconds(deterministic_spread_seconds(
                    &store.id,
                    config.scheduler_tick_seconds.max(5),
                    "reopen",
                ) as i64);
        }
        state.last_open_state = Some(true);
    }

    for store in closed_stores {
        let state = schedule_states
            .entry(store.id.clone())
            .or_insert_with(|| StoreScheduleState {
                next_scrape_at: observed_at_utc,
                last_scraped_at: None,
                last_success_at: None,
                consecutive_failures: 0,
                last_signal_type: SignalType::Unavailable,
                last_status: StoreStatus::Unavailable,
                last_open_state: Some(false),
            });
        state.last_open_state = Some(false);
    }
}

fn compare_due_stores(
    left: &Store,
    right: &Store,
    schedule_states: &HashMap<String, StoreScheduleState>,
    observed_at_utc: DateTime<Utc>,
) -> Ordering {
    let left_state = schedule_states.get(&left.id);
    let right_state = schedule_states.get(&right.id);

    let due_cmp = left_state
        .map(|state| state.next_scrape_at)
        .cmp(&right_state.map(|state| state.next_scrape_at));
    if due_cmp != Ordering::Equal {
        return due_cmp;
    }

    let priority_cmp = schedule_priority(right_state).cmp(&schedule_priority(left_state));
    if priority_cmp != Ordering::Equal {
        return priority_cmp;
    }

    let bucket = observed_at_utc.timestamp().div_euclid(300);
    deterministic_hash(&(left.id.as_str(), bucket))
        .cmp(&deterministic_hash(&(right.id.as_str(), bucket)))
}

fn schedule_priority(state: Option<&StoreScheduleState>) -> u8 {
    match state {
        Some(state)
            if matches!(
                state.last_status,
                StoreStatus::Extreme | StoreStatus::Surging
            ) && state.last_signal_type == SignalType::Live =>
        {
            5
        }
        Some(state)
            if matches!(
                state.last_status,
                StoreStatus::Elevated | StoreStatus::Quiet
            ) && state.last_signal_type == SignalType::Live =>
        {
            4
        }
        Some(state) if state.last_signal_type == SignalType::Live => 3,
        Some(state) if state.last_signal_type == SignalType::HistoricalOnly => 2,
        Some(state) if state.last_signal_type == SignalType::Unavailable => 1,
        Some(_) => 0,
        None => 1,
    }
}

fn spawn_scheduled_fetch(
    workers: &mut JoinSet<ScheduledFetchResult>,
    store: Store,
    config: LiveBootstrapConfig,
) {
    workers.spawn(async move {
        let store_for_fetch = store.clone();
        let blocking_config = config.clone();
        let dataset = tokio::task::spawn_blocking(move || {
            let client = build_live_client(&blocking_config);
            build_dataset_with_client(vec![store_for_fetch], &client)
        })
        .await;

        match dataset {
            Ok(dataset) => ScheduledFetchResult {
                store,
                dataset: Some(dataset),
            },
            Err(error) => {
                warn!(
                    store_id = %store.id,
                    store_name = %store.name,
                    ?error,
                    "scheduled scrape worker panicked"
                );
                ScheduledFetchResult {
                    store,
                    dataset: None,
                }
            }
        }
    });
}

fn update_schedule_after_fetch(
    schedule_states: &mut HashMap<String, StoreScheduleState>,
    store: &Store,
    latest_state: Option<&LatestStoreState>,
    config: &LiveBootstrapConfig,
) {
    let state = schedule_states
        .entry(store.id.clone())
        .or_insert_with(|| StoreScheduleState {
            next_scrape_at: Utc::now(),
            last_scraped_at: None,
            last_success_at: None,
            consecutive_failures: 0,
            last_signal_type: SignalType::Unavailable,
            last_status: StoreStatus::Unavailable,
            last_open_state: None,
        });

    let observed_at_utc = latest_state
        .map(|latest| latest.observed_at_utc)
        .unwrap_or_else(Utc::now);
    state.last_scraped_at = Some(observed_at_utc);

    if let Some(latest) = latest_state {
        state.last_signal_type = latest.signal_type;
        state.last_status = latest.status;
        if latest.signal_type == SignalType::ScrapeError {
            state.consecutive_failures = state.consecutive_failures.saturating_add(1);
        } else {
            state.consecutive_failures = 0;
            state.last_success_at = Some(observed_at_utc);
        }
        state.next_scrape_at = observed_at_utc
            + chrono::Duration::from_std(next_scrape_delay(
                store,
                config,
                latest.signal_type,
                latest.status,
                state.consecutive_failures,
                observed_at_utc,
            ))
            .unwrap_or_else(|_| chrono::Duration::seconds(config.refresh_minutes as i64 * 60));
    } else {
        state.consecutive_failures = state.consecutive_failures.saturating_add(1);
        state.last_signal_type = SignalType::ScrapeError;
        state.last_status = StoreStatus::ScrapeError;
        state.next_scrape_at = observed_at_utc
            + chrono::Duration::from_std(next_scrape_delay(
                store,
                config,
                SignalType::ScrapeError,
                StoreStatus::ScrapeError,
                state.consecutive_failures,
                observed_at_utc,
            ))
            .unwrap_or_else(|_| chrono::Duration::minutes(15));
    }
}

fn next_scrape_delay(
    store: &Store,
    config: &LiveBootstrapConfig,
    signal_type: SignalType,
    status: StoreStatus,
    consecutive_failures: u32,
    observed_at_utc: DateTime<Utc>,
) -> Duration {
    let base_seconds =
        base_scrape_delay_seconds(store, config, signal_type, status, consecutive_failures);
    jittered_delay(&store.id, base_seconds, observed_at_utc)
}

fn base_scrape_delay_seconds(
    store: &Store,
    config: &LiveBootstrapConfig,
    signal_type: SignalType,
    status: StoreStatus,
    consecutive_failures: u32,
) -> u64 {
    let base_seconds = (config.refresh_minutes * 60).max(5 * 60);
    let mut delay_seconds = match signal_type {
        SignalType::Live => match status {
            StoreStatus::Extreme | StoreStatus::Surging => (base_seconds / 2).max(5 * 60),
            StoreStatus::Elevated | StoreStatus::Quiet => (base_seconds * 3 / 4).max(8 * 60),
            _ => base_seconds,
        },
        SignalType::HistoricalOnly => (base_seconds * 2).max(20 * 60),
        SignalType::Unavailable => (base_seconds * 3).max(30 * 60),
        SignalType::ScrapeError => {
            let backoff_multiplier = 1u64 << consecutive_failures.saturating_sub(1).min(3);
            (base_seconds * backoff_multiplier).max(15 * 60)
        }
    };

    if !store_has_direct_maps_place_target(store) {
        delay_seconds = delay_seconds + (delay_seconds / 2).max(90);
        if signal_type == SignalType::ScrapeError && consecutive_failures >= 2 {
            delay_seconds =
                delay_seconds.max(config.query_only_error_cooldown_minutes.saturating_mul(60));
        }
    }

    delay_seconds.min(config.max_scrape_delay_minutes.saturating_mul(60))
}

fn store_has_direct_maps_place_target(store: &Store) -> bool {
    store
        .canonical_maps_url
        .as_deref()
        .is_some_and(is_direct_maps_place_url)
}

fn is_direct_maps_place_url(url: &str) -> bool {
    let normalized = url.to_ascii_lowercase();
    (normalized.contains("google.com/maps/place")
        || normalized.contains("google.com/maps/preview/place")
        || normalized.contains("maps.google.com/maps/place")
        || normalized.contains("maps.google.com/maps/preview/place")
        || normalized.contains("google.com/maps?cid=")
        || normalized.contains("maps.google.com/?cid="))
        && !normalized.contains("/maps/search/")
        && !normalized.contains("/maps/dir/")
}

fn jittered_delay(store_id: &str, base_seconds: u64, observed_at_utc: DateTime<Utc>) -> Duration {
    let jitter_window = (base_seconds / 5).clamp(30, 10 * 60);
    let spread = jitter_window.saturating_mul(2).saturating_add(1);
    let bucket = observed_at_utc.timestamp().div_euclid(60);
    let jitter = deterministic_hash(&(store_id, bucket, base_seconds)) % spread;
    let final_seconds = base_seconds
        .saturating_sub(jitter_window)
        .saturating_add(jitter)
        .max(5);
    Duration::from_secs(final_seconds)
}

fn deterministic_spread_seconds(store_id: &str, window_seconds: u64, salt: &str) -> u64 {
    if window_seconds <= 1 {
        return 0;
    }
    deterministic_hash(&(store_id, salt)) % window_seconds
}

fn deterministic_hash<T: Hash>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn next_scheduler_sleep(
    stores: &[Store],
    schedule_states: &HashMap<String, StoreScheduleState>,
    config: &LiveBootstrapConfig,
    observed_at_utc: DateTime<Utc>,
) -> Duration {
    let heartbeat = Duration::from_secs(config.scheduler_tick_seconds.max(1));
    let earliest_due = stores
        .iter()
        .filter(|store| likely_open_for_scrape(store, observed_at_utc))
        .filter_map(|store| schedule_states.get(&store.id))
        .map(|state| state.next_scrape_at)
        .min();

    match earliest_due {
        Some(next_due) if next_due <= observed_at_utc => Duration::from_secs(1),
        Some(next_due) => {
            let until_due = (next_due - observed_at_utc)
                .to_std()
                .unwrap_or_else(|_| Duration::from_secs(1));
            until_due.min(heartbeat).max(Duration::from_secs(1))
        }
        None => heartbeat,
    }
}

fn likely_open_for_scrape(store: &Store, observed_at_utc: DateTime<Utc>) -> bool {
    if let Some(is_open) = business_hours_open_for_scrape(store, observed_at_utc) {
        return is_open;
    }

    let timezone = parse_store_timezone(store);
    let local = observed_at_utc.with_timezone(&timezone);
    let minutes_since_midnight = local.hour() * 60 + local.minute();
    let (open_minutes, close_minutes) = likely_business_window(local.weekday());
    minutes_since_midnight >= open_minutes && minutes_since_midnight < close_minutes
}

fn business_hours_open_for_scrape(store: &Store, observed_at_utc: DateTime<Utc>) -> Option<bool> {
    if store.business_hours.is_empty() {
        return None;
    }

    let timezone = parse_store_timezone(store);
    let local = observed_at_utc.with_timezone(&timezone);
    let local_day = local.weekday().num_days_from_monday() as u8;
    let minutes_since_midnight = (local.hour() * 60 + local.minute()) as u16;

    Some(
        store
            .business_hours
            .iter()
            .filter(|period| period.day_of_week == local_day)
            .any(|period| {
                if period.close_minutes >= period.open_minutes {
                    minutes_since_midnight >= period.open_minutes
                        && minutes_since_midnight < period.close_minutes
                } else {
                    minutes_since_midnight >= period.open_minutes
                        || minutes_since_midnight < period.close_minutes
                }
            }),
    )
}

fn parse_store_timezone(store: &Store) -> Tz {
    store.timezone.parse::<Tz>().unwrap_or(chrono_tz::UTC)
}

fn likely_business_window(weekday: Weekday) -> (u32, u32) {
    match weekday {
        Weekday::Sat => (9 * 60, 19 * 60),
        Weekday::Sun => (10 * 60, 19 * 60),
        _ => (9 * 60, 21 * 60),
    }
}

async fn update_closed_store_states(
    dataset: &Arc<RwLock<MonitorDataset>>,
    stores: &[Store],
    observed_at_utc: DateTime<Utc>,
) {
    if stores.is_empty() {
        return;
    }

    let mut dataset = dataset.write().await;
    for store in stores {
        let expected_value = expected_value_for_store_at(&dataset, store, observed_at_utc);
        let (signal_type, fetch_status, confidence) = if expected_value.is_some() {
            (SignalType::HistoricalOnly, FetchStatus::Success, 0.46)
        } else {
            (SignalType::Unavailable, FetchStatus::Unavailable, 0.12)
        };
        let snapshot = build_popularity_snapshot(
            store,
            observed_at_utc,
            None,
            expected_value,
            signal_type,
            fetch_status,
            confidence,
        );
        let latest_state = build_latest_state(store, &snapshot, Some(false));
        dataset
            .latest_store_state
            .retain(|state| state.store_id != store.id);
        dataset.latest_store_state.push(latest_state);
    }
}

fn expected_value_for_store_at(
    dataset: &MonitorDataset,
    store: &Store,
    observed_at_utc: DateTime<Utc>,
) -> Option<f32> {
    let timezone = parse_store_timezone(store);
    let local = observed_at_utc.with_timezone(&timezone);
    let local_day_of_week = local.weekday().num_days_from_monday() as u8;
    let local_hour = local.hour() as u8;

    lookup_expected_value(
        &dataset.weekly_baselines,
        &store.id,
        local_day_of_week,
        local_hour,
    )
}

async fn merge_store_dataset(
    dataset: &Arc<RwLock<MonitorDataset>>,
    mut store_dataset: MonitorDataset,
    config: &LiveBootstrapConfig,
) {
    let Some(store_id) = store_dataset.stores.first().map(|store| store.id.clone()) else {
        return;
    };

    archive_raw_records_if_configured(&mut store_dataset.raw_ingestion_records, config);

    let mut dataset = dataset.write().await;
    dataset
        .weekly_baselines
        .retain(|baseline| baseline.store_id != store_id);
    dataset
        .latest_store_state
        .retain(|state| state.store_id != store_id);

    dataset
        .raw_ingestion_records
        .extend(store_dataset.raw_ingestion_records);
    dataset
        .weekly_baselines
        .extend(store_dataset.weekly_baselines);
    dataset
        .popularity_snapshots
        .extend(store_dataset.popularity_snapshots);
    dataset
        .latest_store_state
        .extend(store_dataset.latest_store_state);

    prune_live_dataset_retention(&mut dataset, config, Utc::now());
}

fn archive_raw_records_if_configured(
    records: &mut [costco_globe_shared::RawIngestionRecord],
    config: &LiveBootstrapConfig,
) {
    let Some(archive_dir) = config.raw_payload_archive_dir.as_deref() else {
        return;
    };

    for record in records {
        if record.raw_payload_json.len() <= config.inline_raw_payload_max_bytes {
            continue;
        }

        let store_id = safe_path_component(&record.store_id);
        let observed_at = record.observed_at_utc.format("%Y%m%dT%H%M%S%.3fZ");
        let file_name = format!("{store_id}-{observed_at}.json");
        let path = std::path::Path::new(archive_dir).join(file_name);
        if let Err(error) = fs::create_dir_all(archive_dir) {
            warn!(
                ?error,
                archive_dir, "failed to create raw payload archive directory"
            );
            continue;
        }
        let original_bytes = record.raw_payload_json.len();
        if let Err(error) = fs::write(&path, record.raw_payload_json.as_bytes()) {
            warn!(
                ?error,
                path = %path.display(),
                "failed to archive raw CrowdLens payload"
            );
            continue;
        }

        record.raw_payload_json = serde_json::json!({
            "archived_raw_payload_path": path.display().to_string(),
            "archived_raw_payload_bytes": original_bytes,
            "inline_payload": false,
        })
        .to_string();
    }
}

fn safe_path_component(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect()
}

fn prune_live_dataset_retention(
    dataset: &mut MonitorDataset,
    config: &LiveBootstrapConfig,
    observed_at_utc: DateTime<Utc>,
) {
    let retention_cutoff =
        observed_at_utc - chrono::Duration::hours(config.history_retention_hours as i64);
    dataset
        .popularity_snapshots
        .retain(|snapshot| snapshot.observed_at_utc >= retention_cutoff);

    if config.raw_records_per_store == 0 {
        dataset.raw_ingestion_records.clear();
        return;
    }

    dataset
        .raw_ingestion_records
        .sort_by(|left, right| right.observed_at_utc.cmp(&left.observed_at_utc));
    let mut records_by_store: HashMap<String, usize> = HashMap::new();
    dataset.raw_ingestion_records.retain(|record| {
        let count = records_by_store.entry(record.store_id.clone()).or_default();
        if *count < config.raw_records_per_store {
            *count += 1;
            true
        } else {
            false
        }
    });
    dataset
        .raw_ingestion_records
        .sort_by_key(|record| record.observed_at_utc);
}

#[cfg(test)]
mod tests {
    use super::{
        archive_raw_records_if_configured, base_scrape_delay_seconds, history_response,
        likely_open_for_scrape, prune_live_dataset_retention, runtime_memory_response,
        LiveBootstrapConfig,
    };
    use chrono::{TimeZone, Utc};
    use costco_globe_shared::RuntimeMemory;
    use costco_globe_shared::{
        BusinessHoursPeriod, FetchStatus, MonitorDataset, PopularitySnapshot, RawIngestionRecord,
        SignalType, Store, StoreStatus,
    };
    use std::fs;

    fn sample_store() -> Store {
        Store {
            id: "costco-us-318".to_string(),
            name: "Brooklyn Warehouse".to_string(),
            address: "976 3RD AVE, BROOKLYN, NY 11232-2400".to_string(),
            country: "US".to_string(),
            region: Some("NY".to_string()),
            city: Some("Brooklyn".to_string()),
            timezone: "America/New_York".to_string(),
            lat: 40.6557,
            lon: -74.0092,
            canonical_maps_url: Some(
                "https://www.google.com/maps/place/Costco+Wholesale/@40.6557,-74.0092,17z"
                    .to_string(),
            ),
            external_place_id: Some("318".to_string()),
            is_active: true,
            business_hours: vec![
                BusinessHoursPeriod {
                    day_of_week: 0,
                    open_minutes: 600,
                    close_minutes: 1230,
                },
                BusinessHoursPeriod {
                    day_of_week: 1,
                    open_minutes: 600,
                    close_minutes: 1230,
                },
                BusinessHoursPeriod {
                    day_of_week: 2,
                    open_minutes: 600,
                    close_minutes: 1230,
                },
                BusinessHoursPeriod {
                    day_of_week: 3,
                    open_minutes: 600,
                    close_minutes: 1230,
                },
                BusinessHoursPeriod {
                    day_of_week: 4,
                    open_minutes: 600,
                    close_minutes: 1230,
                },
                BusinessHoursPeriod {
                    day_of_week: 5,
                    open_minutes: 570,
                    close_minutes: 1140,
                },
                BusinessHoursPeriod {
                    day_of_week: 6,
                    open_minutes: 600,
                    close_minutes: 1080,
                },
            ],
        }
    }

    fn sample_config() -> LiveBootstrapConfig {
        LiveBootstrapConfig {
            store_registry_path: "unused".to_string(),
            crowdlens_script: "unused".to_string(),
            crowdlens_cdp_url: "http://127.0.0.1:9222".to_string(),
            crowdlens_node_bin: "node".to_string(),
            crowdlens_settle_ms: None,
            crowdlens_timeout_ms: None,
            crowdlens_popular_times_wait_ms: None,
            crowdlens_block_heavy_resources: true,
            crowdlens_heavy_resource_profile: "safe".to_string(),
            crowdlens_post_detach_resample: true,
            crowdlens_file_backed_output: false,
            crowdlens_compact_diagnostics: false,
            obscura: None,
            store_limit: None,
            refresh_minutes: 20,
            max_concurrency: 3,
            max_stores_per_cycle: None,
            scheduler_tick_seconds: 30,
            dispatch_delay_min_seconds: 0,
            dispatch_delay_max_seconds: 0,
            max_scrape_delay_minutes: 120,
            query_only_error_cooldown_minutes: 120,
            history_retention_hours: 48,
            raw_records_per_store: 2,
            raw_payload_archive_dir: None,
            inline_raw_payload_max_bytes: usize::MAX,
            skip_query_only_stores: false,
        }
    }

    fn snapshot(store_id: &str, observed_at_utc: chrono::DateTime<Utc>) -> PopularitySnapshot {
        PopularitySnapshot {
            store_id: store_id.to_string(),
            observed_at_utc,
            local_day_of_week: 0,
            local_hour: 12,
            live_value: Some(42.0),
            expected_value: Some(40.0),
            anomaly_ratio: Some(1.05),
            anomaly_delta_pct: Some(5.0),
            status: StoreStatus::Normal,
            signal_type: SignalType::Live,
            confidence: 0.9,
        }
    }

    fn raw_record(store_id: &str, observed_at_utc: chrono::DateTime<Utc>) -> RawIngestionRecord {
        RawIngestionRecord {
            store_id: store_id.to_string(),
            observed_at_utc,
            source: "crowdlens".to_string(),
            fetch_status: FetchStatus::Success,
            raw_payload_json: "{}".to_string(),
        }
    }

    #[test]
    fn honors_per_store_business_hours_before_fallback_window() {
        let store = sample_store();
        let open_at = chrono_tz::America::New_York
            .with_ymd_and_hms(2026, 4, 6, 10, 30, 0)
            .single()
            .unwrap()
            .with_timezone(&Utc);
        let closed_at = chrono_tz::America::New_York
            .with_ymd_and_hms(2026, 4, 6, 9, 30, 0)
            .single()
            .unwrap()
            .with_timezone(&Utc);

        assert!(likely_open_for_scrape(&store, open_at));
        assert!(!likely_open_for_scrape(&store, closed_at));
    }

    #[test]
    fn anomaly_states_get_shorter_revisit_windows_than_normal_live_stores() {
        let store = sample_store();
        let config = sample_config();

        let normal_delay =
            base_scrape_delay_seconds(&store, &config, SignalType::Live, StoreStatus::Normal, 0);
        let surging_delay =
            base_scrape_delay_seconds(&store, &config, SignalType::Live, StoreStatus::Surging, 0);

        assert!(surging_delay < normal_delay);
    }

    #[test]
    fn scrape_errors_back_off_between_attempts() {
        let store = sample_store();
        let config = sample_config();

        let first_retry = base_scrape_delay_seconds(
            &store,
            &config,
            SignalType::ScrapeError,
            StoreStatus::ScrapeError,
            1,
        );
        let second_retry = base_scrape_delay_seconds(
            &store,
            &config,
            SignalType::ScrapeError,
            StoreStatus::ScrapeError,
            2,
        );

        assert!(second_retry > first_retry);
    }

    #[test]
    fn query_only_stores_are_scheduled_less_aggressively_than_direct_url_stores() {
        let config = sample_config();
        let direct_store = sample_store();
        let mut query_store = direct_store.clone();
        query_store.canonical_maps_url = None;

        let direct_delay = base_scrape_delay_seconds(
            &direct_store,
            &config,
            SignalType::Live,
            StoreStatus::Normal,
            0,
        );
        let query_delay = base_scrape_delay_seconds(
            &query_store,
            &config,
            SignalType::Live,
            StoreStatus::Normal,
            0,
        );

        assert!(query_delay > direct_delay);
    }

    #[test]
    fn history_response_filters_points_by_requested_time_range() {
        let store = sample_store();
        let now = Utc::now();
        let dataset = MonitorDataset {
            stores: vec![store.clone()],
            popularity_snapshots: vec![
                snapshot(&store.id, now - chrono::Duration::hours(25)),
                snapshot(&store.id, now - chrono::Duration::hours(2)),
                snapshot(&store.id, now - chrono::Duration::minutes(30)),
            ],
            ..MonitorDataset::default()
        };

        let response = history_response(&dataset, &store.id, "24h").unwrap();

        assert_eq!(response.points.len(), 2);
        assert!(response
            .points
            .iter()
            .all(|point| point.observed_at_utc >= now - chrono::Duration::hours(24)));
    }

    #[test]
    fn prunes_live_dataset_retention_by_age_and_raw_record_count() {
        let mut config = sample_config();
        config.history_retention_hours = 24;
        config.raw_records_per_store = 1;
        let now = Utc::now();
        let mut dataset = MonitorDataset {
            popularity_snapshots: vec![
                snapshot("store-a", now - chrono::Duration::hours(25)),
                snapshot("store-a", now - chrono::Duration::hours(1)),
                snapshot("store-b", now - chrono::Duration::hours(2)),
            ],
            raw_ingestion_records: vec![
                raw_record("store-a", now - chrono::Duration::hours(4)),
                raw_record("store-a", now - chrono::Duration::minutes(10)),
                raw_record("store-b", now - chrono::Duration::hours(3)),
                raw_record("store-b", now - chrono::Duration::minutes(5)),
            ],
            ..MonitorDataset::default()
        };

        prune_live_dataset_retention(&mut dataset, &config, now);

        assert_eq!(dataset.popularity_snapshots.len(), 2);
        assert!(dataset
            .popularity_snapshots
            .iter()
            .all(|point| point.observed_at_utc >= now - chrono::Duration::hours(24)));
        assert_eq!(dataset.raw_ingestion_records.len(), 2);
        assert_eq!(
            dataset
                .raw_ingestion_records
                .iter()
                .filter(|record| record.store_id == "store-a")
                .count(),
            1
        );
        assert_eq!(
            dataset
                .raw_ingestion_records
                .iter()
                .filter(|record| record.store_id == "store-b")
                .count(),
            1
        );
        assert!(dataset
            .raw_ingestion_records
            .iter()
            .any(|record| record.store_id == "store-a"
                && record.observed_at_utc == now - chrono::Duration::minutes(10)));
        assert!(dataset
            .raw_ingestion_records
            .iter()
            .any(|record| record.store_id == "store-b"
                && record.observed_at_utc == now - chrono::Duration::minutes(5)));
    }

    #[test]
    fn archives_large_raw_payloads_before_retaining_records_in_memory() {
        let mut config = sample_config();
        let archive_dir = std::env::temp_dir().join(format!(
            "costco-globe-raw-payload-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&archive_dir);
        config.raw_payload_archive_dir = Some(archive_dir.display().to_string());
        config.inline_raw_payload_max_bytes = 16;

        let raw_payload_json = serde_json::json!({
            "large": "payload that should move to disk ".repeat(256),
        })
        .to_string();
        let original_payload_json = raw_payload_json.clone();
        let mut records = vec![RawIngestionRecord {
            store_id: "store/a".to_string(),
            observed_at_utc: Utc.with_ymd_and_hms(2026, 4, 7, 12, 0, 0).single().unwrap(),
            source: "crowdlens".to_string(),
            fetch_status: FetchStatus::Success,
            raw_payload_json,
        }];

        archive_raw_records_if_configured(&mut records, &config);

        let retained = serde_json::from_str::<serde_json::Value>(&records[0].raw_payload_json)
            .expect("retained raw payload metadata should be valid JSON");
        let archive_path = retained
            .get("archived_raw_payload_path")
            .and_then(|value| value.as_str())
            .expect("archive metadata should include payload path");
        assert!(records[0].raw_payload_json.len() < original_payload_json.len());
        assert_eq!(
            fs::read_to_string(archive_path).unwrap(),
            original_payload_json
        );

        let _ = fs::remove_dir_all(&archive_dir);
    }

    #[test]
    fn runtime_memory_response_reports_dataset_footprint() {
        let now = Utc::now();
        let dataset = MonitorDataset {
            popularity_snapshots: vec![snapshot("store-a", now), snapshot("store-b", now)],
            raw_ingestion_records: vec![
                raw_record("store-a", now),
                RawIngestionRecord {
                    store_id: "store-b".to_string(),
                    observed_at_utc: now,
                    source: "crowdlens".to_string(),
                    fetch_status: FetchStatus::Success,
                    raw_payload_json: "abcdef".to_string(),
                },
            ],
            ..MonitorDataset::default()
        };
        let runtime = RuntimeMemory {
            obscura_pid: Some(123),
            obscura_rss_mb: Some(88),
            obscura_completed_scrapes_since_start: 7,
            ..RuntimeMemory::default()
        };

        let response = runtime_memory_response(&dataset, &runtime);

        assert_eq!(response.obscura_pid, Some(123));
        assert_eq!(response.obscura_rss_mb, Some(88));
        assert_eq!(response.obscura_completed_scrapes_since_start, 7);
        assert_eq!(response.dataset_snapshot_count, 2);
        assert_eq!(response.dataset_raw_record_count, 2);
        assert_eq!(
            response.dataset_inline_raw_payload_bytes,
            "{}".len() + "abcdef".len()
        );
    }
}
