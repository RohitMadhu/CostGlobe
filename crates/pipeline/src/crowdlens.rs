use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use costco_globe_shared::{FetchStatus, RawIngestionRecord, SignalType, Store};

const LAST_OUTPUT_PATH: &str = "/tmp/crowdlens_last_output.json";
const LAST_ERROR_PATH: &str = "/tmp/crowdlens_last_error.json";
static NEXT_OUTPUT_FILE_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HourlyPopularitySample {
    pub day_of_week: u8,
    pub hour: u8,
    pub expected_percent: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CrowdLensPayload {
    pub observed_at_utc: DateTime<Utc>,
    pub live_percent: Option<f32>,
    pub current_usual_percent: Option<f32>,
    pub is_open: Option<bool>,
    pub confidence: Option<f32>,
    pub signal_type: Option<SignalType>,
    pub historical_curve: Vec<HourlyPopularitySample>,
    pub diagnostics: Value,
}

impl CrowdLensPayload {
    pub fn into_raw_record(
        &self,
        store_id: String,
        source: impl Into<String>,
        fetch_status: FetchStatus,
    ) -> RawIngestionRecord {
        let raw_payload_json =
            serde_json::to_string_pretty(&self).unwrap_or_else(|_| "{}".to_string());

        RawIngestionRecord {
            store_id,
            observed_at_utc: self.observed_at_utc,
            source: source.into(),
            fetch_status,
            raw_payload_json,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CrowdLensHours {
    pub status: Option<String>,
    pub detail: Option<String>,
    pub raw: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CrowdLensPopularHour {
    pub hour24: u8,
    pub label: String,
    pub percentage: f32,
    pub current_percentage: Option<f32>,
    pub is_current: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CrowdLensPopularDay {
    pub day_index: u8,
    pub day_name: String,
    #[serde(default)]
    pub hours: Vec<CrowdLensPopularHour>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct CrowdLensSnapshot {
    pub url: Option<String>,
    pub title: Option<String>,
    pub secondary_title: Option<String>,
    pub address: Option<String>,
    pub website: Option<String>,
    pub phone: Option<String>,
    #[serde(default)]
    pub hours: CrowdLensHours,
    #[serde(default)]
    pub limited_view: bool,
    #[serde(default)]
    pub busy_phrases: Vec<String>,
    #[serde(default)]
    pub busy_aria_labels: Vec<String>,
    pub current_popularity: Option<f32>,
    pub current_usual_popularity: Option<f32>,
    pub current_popularity_day: Option<String>,
    pub current_popularity_time: Option<String>,
    #[serde(default)]
    pub popular_times: Vec<CrowdLensPopularDay>,
    #[serde(default)]
    pub place_links: Vec<String>,
    pub navigation_error: Option<String>,
    pub classification: Option<String>,
    pub visible_text: Option<String>,
    #[serde(default)]
    pub aria_labels: Vec<String>,
    #[serde(default)]
    pub headings: Vec<String>,
    pub html: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
struct CrowdLensCompactSnapshot {
    pub url: Option<String>,
    pub title: Option<String>,
    pub secondary_title: Option<String>,
    pub address: Option<String>,
    pub website: Option<String>,
    pub phone: Option<String>,
    #[serde(default)]
    pub hours: CrowdLensHours,
    #[serde(default)]
    pub limited_view: bool,
    pub current_popularity: Option<f32>,
    pub current_usual_popularity: Option<f32>,
    pub current_popularity_day: Option<String>,
    pub current_popularity_time: Option<String>,
    #[serde(default)]
    pub popular_times: Vec<CrowdLensPopularDay>,
    pub navigation_error: Option<String>,
    pub classification: Option<String>,
}

impl From<CrowdLensCompactSnapshot> for CrowdLensSnapshot {
    fn from(snapshot: CrowdLensCompactSnapshot) -> Self {
        Self {
            url: snapshot.url,
            title: snapshot.title,
            secondary_title: snapshot.secondary_title,
            address: snapshot.address,
            website: snapshot.website,
            phone: snapshot.phone,
            hours: snapshot.hours,
            limited_view: snapshot.limited_view,
            current_popularity: snapshot.current_popularity,
            current_usual_popularity: snapshot.current_usual_popularity,
            current_popularity_day: snapshot.current_popularity_day,
            current_popularity_time: snapshot.current_popularity_time,
            popular_times: snapshot.popular_times,
            navigation_error: snapshot.navigation_error,
            classification: snapshot.classification,
            ..CrowdLensSnapshot::default()
        }
    }
}

impl CrowdLensSnapshot {
    pub fn into_payload(self, observed_at_utc: DateTime<Utc>) -> CrowdLensPayload {
        self.into_payload_with_diagnostics(observed_at_utc, DiagnosticsMode::Full)
    }

    fn into_payload_with_diagnostics(
        self,
        observed_at_utc: DateTime<Utc>,
        diagnostics_mode: DiagnosticsMode,
    ) -> CrowdLensPayload {
        let signal_type = if self.navigation_error.is_some()
            || matches!(self.classification.as_deref(), Some("captcha"))
        {
            SignalType::ScrapeError
        } else if self.current_popularity.is_some() {
            SignalType::Live
        } else if !self.popular_times.is_empty() {
            SignalType::HistoricalOnly
        } else {
            SignalType::Unavailable
        };

        let confidence = estimate_confidence(&self, signal_type);
        let historical_curve = self
            .popular_times
            .iter()
            .flat_map(|day| {
                day.hours.iter().map(move |hour| HourlyPopularitySample {
                    day_of_week: sunday_to_monday_index(day.day_index),
                    hour: hour.hour24,
                    expected_percent: hour.percentage.clamp(0.0, 100.0),
                })
            })
            .collect();

        CrowdLensPayload {
            observed_at_utc,
            live_percent: self.current_popularity.map(|value| value.clamp(0.0, 100.0)),
            current_usual_percent: self
                .current_usual_popularity
                .map(|value| value.clamp(0.0, 100.0)),
            is_open: parse_open_state(&self.hours),
            confidence: Some(confidence),
            signal_type: Some(signal_type),
            historical_curve,
            diagnostics: diagnostics_for_snapshot(&self, diagnostics_mode),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiagnosticsMode {
    Full,
    Compact,
}

fn diagnostics_for_snapshot(snapshot: &CrowdLensSnapshot, mode: DiagnosticsMode) -> Value {
    match mode {
        DiagnosticsMode::Full => serde_json::to_value(snapshot).unwrap_or(Value::Null),
        DiagnosticsMode::Compact => serde_json::json!({
            "url": &snapshot.url,
            "title": &snapshot.title,
            "secondaryTitle": &snapshot.secondary_title,
            "address": &snapshot.address,
            "website": &snapshot.website,
            "phone": &snapshot.phone,
            "hours": &snapshot.hours,
            "limitedView": snapshot.limited_view,
            "currentPopularity": snapshot.current_popularity,
            "currentUsualPopularity": snapshot.current_usual_popularity,
            "currentPopularityDay": &snapshot.current_popularity_day,
            "currentPopularityTime": &snapshot.current_popularity_time,
            "popularTimesDayCount": snapshot.popular_times.len(),
            "busyPhraseCount": snapshot.busy_phrases.len(),
            "busyAriaLabelCount": snapshot.busy_aria_labels.len(),
            "placeLinkCount": snapshot.place_links.len(),
            "navigationError": &snapshot.navigation_error,
            "classification": &snapshot.classification,
            "headingCount": snapshot.headings.len(),
            "ariaLabelCount": snapshot.aria_labels.len(),
        }),
    }
}

fn parse_open_state(hours: &CrowdLensHours) -> Option<bool> {
    match hours.status.as_deref().map(str::to_ascii_lowercase) {
        Some(status) if status == "open" => Some(true),
        Some(status) if status == "closed" => Some(false),
        _ => None,
    }
}

fn estimate_confidence(snapshot: &CrowdLensSnapshot, signal_type: SignalType) -> f32 {
    let mut confidence: f32 = match signal_type {
        SignalType::Live => 0.92,
        SignalType::HistoricalOnly => 0.72,
        SignalType::Unavailable => 0.32,
        SignalType::ScrapeError => 0.18,
    };

    if snapshot.current_usual_popularity.is_some() {
        confidence += 0.03;
    }
    if snapshot.title.is_none() {
        confidence -= 0.07;
    }
    if snapshot.limited_view {
        confidence -= 0.14;
    }
    if snapshot.navigation_error.is_some() {
        confidence -= 0.25;
    }
    if matches!(snapshot.classification.as_deref(), Some("captcha")) {
        confidence = confidence.min(0.15);
    }

    confidence.clamp(0.0, 1.0)
}

fn sunday_to_monday_index(day_index: u8) -> u8 {
    (day_index + 6) % 7
}

#[derive(Debug, Error)]
pub enum CrowdLensError {
    #[error("store is missing both a direct Google Maps place URL and enough address data for query lookup")]
    MissingLookupTarget,
    #[error("CrowdLens command failed: {0}")]
    CommandFailed(String),
    #[error("CrowdLens output was not valid JSON: {0}")]
    InvalidJson(String),
    #[error("CrowdLens script path does not exist: {0}")]
    MissingScript(PathBuf),
    #[error("CrowdLens process failed to start: {0}")]
    Io(#[from] std::io::Error),
}

pub trait CrowdLensClient {
    fn fetch(&self, store: &Store) -> Result<CrowdLensPayload, CrowdLensError>;
}

#[derive(Debug, Clone)]
pub struct CommandCrowdLensClient {
    node_executable: PathBuf,
    script_path: PathBuf,
    cdp_url: String,
    settle_ms: Option<u64>,
    timeout_ms: Option<u64>,
    popular_times_wait_ms: Option<u64>,
    include_dumps: bool,
    block_heavy_resources: bool,
    block_heavy_resource_profile: Option<String>,
    post_detach_resample: bool,
    file_backed_output: bool,
    compact_diagnostics: bool,
}

impl CommandCrowdLensClient {
    pub fn new(script_path: impl Into<PathBuf>, cdp_url: impl Into<String>) -> Self {
        Self {
            node_executable: PathBuf::from("node"),
            script_path: script_path.into(),
            cdp_url: cdp_url.into(),
            settle_ms: None,
            timeout_ms: None,
            popular_times_wait_ms: None,
            include_dumps: false,
            block_heavy_resources: false,
            block_heavy_resource_profile: None,
            post_detach_resample: true,
            file_backed_output: false,
            compact_diagnostics: false,
        }
    }

    pub fn with_node_executable(mut self, node_executable: impl Into<PathBuf>) -> Self {
        self.node_executable = node_executable.into();
        self
    }

    pub fn with_settle_ms(mut self, settle_ms: u64) -> Self {
        self.settle_ms = Some(settle_ms);
        self
    }

    pub fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = Some(timeout_ms);
        self
    }

    pub fn with_popular_times_wait_ms(mut self, popular_times_wait_ms: u64) -> Self {
        self.popular_times_wait_ms = Some(popular_times_wait_ms);
        self
    }

    pub fn with_include_dumps(mut self, include_dumps: bool) -> Self {
        self.include_dumps = include_dumps;
        self
    }

    pub fn with_block_heavy_resources(mut self, block_heavy_resources: bool) -> Self {
        self.block_heavy_resources = block_heavy_resources;
        self
    }

    pub fn with_block_heavy_resource_profile(mut self, profile: impl Into<String>) -> Self {
        self.block_heavy_resource_profile = Some(profile.into());
        self
    }

    pub fn with_post_detach_resample(mut self, post_detach_resample: bool) -> Self {
        self.post_detach_resample = post_detach_resample;
        self
    }

    pub fn with_file_backed_output(mut self, file_backed_output: bool) -> Self {
        self.file_backed_output = file_backed_output;
        self
    }

    pub fn with_compact_diagnostics(mut self, compact_diagnostics: bool) -> Self {
        self.compact_diagnostics = compact_diagnostics;
        self
    }
}

impl CrowdLensClient for CommandCrowdLensClient {
    fn fetch(&self, store: &Store) -> Result<CrowdLensPayload, CrowdLensError> {
        if !self.script_path.exists() {
            return Err(CrowdLensError::MissingScript(self.script_path.clone()));
        }
        let script_path =
            std::fs::canonicalize(&self.script_path).unwrap_or_else(|_| self.script_path.clone());

        let observed_at_utc = Utc::now();
        let mut command = Command::new(&self.node_executable);
        command.arg(script_path).arg("--cdp-url").arg(&self.cdp_url);
        match lookup_target_for_store(store) {
            Some(LookupTarget::Url(url)) => {
                command.arg("--url").arg(url);
            }
            None => return Err(CrowdLensError::MissingLookupTarget),
        }
        if let Some(settle_ms) = self.settle_ms {
            command.arg("--settle-ms").arg(settle_ms.to_string());
        }
        if let Some(timeout_ms) = self.timeout_ms {
            command.arg("--timeout-ms").arg(timeout_ms.to_string());
        }
        if let Some(popular_times_wait_ms) = self.popular_times_wait_ms {
            command
                .arg("--popular-times-wait-ms")
                .arg(popular_times_wait_ms.to_string());
        }
        if self.include_dumps {
            command.arg("--include-dumps");
        }
        if self.block_heavy_resources {
            command.arg("--block-heavy-resources");
            if let Some(profile) = &self.block_heavy_resource_profile {
                command.arg(profile);
            }
        }
        if !self.post_detach_resample {
            command.arg("--no-post-detach-resample");
        }

        clear_crowdlens_artifacts();
        let stdout_path = self.file_backed_output.then(temp_crowdlens_output_path);
        if let Some(path) = &stdout_path {
            command.stdout(Stdio::from(File::create(path)?));
        }

        let output = command.output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let fallback = fs::read_to_string(LAST_ERROR_PATH).unwrap_or_default();
            let error_text = if stderr.is_empty() { fallback } else { stderr };
            if let Some(path) = &stdout_path {
                let _ = fs::remove_file(path);
            }
            return Err(CrowdLensError::CommandFailed(if error_text.is_empty() {
                "CrowdLens command failed".to_string()
            } else {
                error_text
            }));
        }

        let diagnostics_mode = if self.compact_diagnostics {
            DiagnosticsMode::Compact
        } else {
            DiagnosticsMode::Full
        };
        let snapshot = if let Some(path) = &stdout_path {
            let snapshot = parse_snapshot_from_path_or_file(path, diagnostics_mode);
            let _ = fs::remove_file(path);
            snapshot?
        } else {
            parse_snapshot_from_stdout_or_file(&output.stdout, diagnostics_mode)?
        };
        Ok(snapshot.into_payload_with_diagnostics(observed_at_utc, diagnostics_mode))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LookupTarget {
    Url(String),
}

fn lookup_target_for_store(store: &Store) -> Option<LookupTarget> {
    if let Some(url) = store
        .canonical_maps_url
        .as_deref()
        .filter(|url| is_direct_maps_place_url(url))
    {
        return Some(LookupTarget::Url(preferred_maps_url(url)));
    }

    let query = build_maps_query(store)?;
    Some(LookupTarget::Url(canvas_maps_search_url(&query)))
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

fn preferred_maps_url(url: &str) -> String {
    if let Some(cid) = extract_maps_cid(url) {
        return canvas_maps_url(&format!("https://www.google.com/maps?cid={cid}"));
    }
    canvas_maps_url(url)
}

fn extract_maps_cid(url: &str) -> Option<String> {
    if let Some(cid) = query_param_value(url, "cid") {
        return Some(cid.to_string());
    }

    let (_, tail) = url.split_once(":0x")?;
    let hex: String = tail
        .chars()
        .take_while(|character| character.is_ascii_hexdigit())
        .collect();
    if hex.is_empty() {
        return None;
    }
    u64::from_str_radix(&hex, 16)
        .ok()
        .map(|value| value.to_string())
}

fn canvas_maps_url(url: &str) -> String {
    let (base, fragment) = match url.split_once('#') {
        Some((base, fragment)) => (base, Some(fragment)),
        None => (url, None),
    };
    let mut canvas_url = base.to_string();
    append_query_param_if_missing(&mut canvas_url, "hl", "en");
    append_query_param_if_missing(&mut canvas_url, "gl", "US");
    append_query_param_if_missing(&mut canvas_url, "pws", "0");
    append_query_param_if_missing(&mut canvas_url, "authuser", "0");
    append_query_param_if_missing(&mut canvas_url, "force", "canvas");
    append_query_param_if_missing(&mut canvas_url, "layer", "none");
    if let Some(fragment) = fragment {
        canvas_url.push('#');
        canvas_url.push_str(fragment);
    }
    canvas_url
}

fn canvas_maps_search_url(query: &str) -> String {
    canvas_maps_url(&format!(
        "https://www.google.com/maps/search/{}?hl=en",
        percent_encode_query(query)
    ))
}

fn append_query_param_if_missing(url: &mut String, key: &str, value: &str) {
    if url_has_query_param(url, key) {
        return;
    }
    let separator = if url.contains('?') { '&' } else { '?' };
    url.push(separator);
    url.push_str(key);
    url.push('=');
    url.push_str(value);
}

fn url_has_query_param(url: &str, key: &str) -> bool {
    query_param_value(url, key).is_some()
}

fn query_param_value<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    let Some((_, query)) = url.split_once('?') else {
        return None;
    };
    query
        .split('&')
        .filter_map(|part| part.split_once('='))
        .find_map(|(param_key, value)| (param_key == key).then_some(value))
}

fn percent_encode_query(query: &str) -> String {
    let mut encoded = String::new();
    for byte in query.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn build_maps_query(store: &Store) -> Option<String> {
    let address = store.address.trim();
    if address.is_empty() {
        return None;
    }

    let mut parts = Vec::new();

    let store_label = if store.name.to_ascii_lowercase().contains("costco") {
        store.name.trim().to_string()
    } else {
        format!("Costco {}", store.name.trim())
    };
    if !store_label.is_empty() {
        parts.push(store_label);
    }

    if let Some(city) = store
        .city
        .as_deref()
        .map(str::trim)
        .filter(|city| !city.is_empty())
    {
        if !store
            .name
            .to_ascii_lowercase()
            .contains(&city.to_ascii_lowercase())
            && !address
                .to_ascii_lowercase()
                .contains(&city.to_ascii_lowercase())
        {
            parts.push(city.to_string());
        }
    }

    parts.push(address.to_string());

    if let Some(country_label) = maps_country_label(&store.country) {
        if !address
            .to_ascii_lowercase()
            .contains(&country_label.to_ascii_lowercase())
        {
            parts.push(country_label.to_string());
        }
    }

    Some(parts.join(", "))
}

fn maps_country_label(country_code: &str) -> Option<&'static str> {
    match country_code {
        "AU" => Some("Australia"),
        "CA" => Some("Canada"),
        "CN" => Some("China"),
        "ES" => Some("Spain"),
        "FR" => Some("France"),
        "GB" => Some("United Kingdom"),
        "IS" => Some("Iceland"),
        "JP" => Some("Japan"),
        "KR" => Some("South Korea"),
        "MX" => Some("Mexico"),
        "NZ" => Some("New Zealand"),
        "SE" => Some("Sweden"),
        "TW" => Some("Taiwan"),
        "US" => Some("United States"),
        _ => None,
    }
}

fn clear_crowdlens_artifacts() {
    for path in [LAST_OUTPUT_PATH, LAST_ERROR_PATH] {
        let _ = fs::remove_file(path);
    }
}

fn temp_crowdlens_output_path() -> PathBuf {
    let sequence = NEXT_OUTPUT_FILE_ID.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "costco-globe-crowdlens-output-{}-{sequence}.json",
        std::process::id()
    ))
}

fn parse_snapshot_from_output_file(
    diagnostics_mode: DiagnosticsMode,
) -> Result<CrowdLensSnapshot, CrowdLensError> {
    let fallback_path = Path::new(LAST_OUTPUT_PATH);
    let fallback_text = fs::read_to_string(fallback_path).map_err(CrowdLensError::Io)?;
    parse_snapshot_text(&fallback_text, diagnostics_mode)
}

fn parse_snapshot_from_path_or_file(
    path: &Path,
    diagnostics_mode: DiagnosticsMode,
) -> Result<CrowdLensSnapshot, CrowdLensError> {
    match fs::read_to_string(path) {
        Ok(text) if !text.trim().is_empty() => parse_snapshot_text(&text, diagnostics_mode),
        _ => parse_snapshot_from_output_file(diagnostics_mode),
    }
}

fn parse_snapshot_from_stdout_or_file(
    stdout: &[u8],
    diagnostics_mode: DiagnosticsMode,
) -> Result<CrowdLensSnapshot, CrowdLensError> {
    let stdout_text = String::from_utf8_lossy(stdout);
    let trimmed = stdout_text.trim();
    if trimmed.is_empty() {
        return parse_snapshot_from_output_file(diagnostics_mode);
    }

    parse_snapshot_text(trimmed, diagnostics_mode)
}

fn parse_snapshot_text(
    text: &str,
    diagnostics_mode: DiagnosticsMode,
) -> Result<CrowdLensSnapshot, CrowdLensError> {
    match diagnostics_mode {
        DiagnosticsMode::Full => serde_json::from_str(text)
            .map_err(|error| CrowdLensError::InvalidJson(error.to_string())),
        DiagnosticsMode::Compact => serde_json::from_str::<CrowdLensCompactSnapshot>(text)
            .map(CrowdLensSnapshot::from)
            .map_err(|error| CrowdLensError::InvalidJson(error.to_string())),
    }
}

#[derive(Debug, Clone)]
pub struct MockCrowdLensClient {
    payload: CrowdLensPayload,
}

impl MockCrowdLensClient {
    pub fn new(payload: CrowdLensPayload) -> Self {
        Self { payload }
    }
}

impl CrowdLensClient for MockCrowdLensClient {
    fn fetch(&self, _store: &Store) -> Result<CrowdLensPayload, CrowdLensError> {
        Ok(self.payload.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        build_maps_query, canvas_maps_search_url, canvas_maps_url, extract_maps_cid,
        is_direct_maps_place_url, lookup_target_for_store, parse_snapshot_from_path_or_file,
        percent_encode_query, preferred_maps_url, temp_crowdlens_output_path, CrowdLensSnapshot,
        DiagnosticsMode, LookupTarget,
    };
    use costco_globe_shared::Store;
    use std::fs;

    fn sample_store() -> Store {
        Store {
            id: "store-1".to_string(),
            name: "Brooklyn Warehouse".to_string(),
            address: "976 3RD AVE, BROOKLYN, NY 11232-2400".to_string(),
            country: "US".to_string(),
            region: Some("NY".to_string()),
            city: Some("Brooklyn".to_string()),
            timezone: "America/New_York".to_string(),
            lat: 40.6557,
            lon: -74.0092,
            canonical_maps_url: None,
            external_place_id: Some("318".to_string()),
            is_active: true,
            business_hours: Vec::new(),
        }
    }

    #[test]
    fn accepts_direct_maps_place_urls() {
        assert!(is_direct_maps_place_url(
            "https://www.google.com/maps/place/Costco+Wholesale/@40.6557617,-74.0092635,17z/"
        ));
        assert!(is_direct_maps_place_url(
            "https://maps.google.com/?cid=123456789"
        ));
        assert!(!is_direct_maps_place_url(
            "https://www.google.com/maps/search/Costco"
        ));
        assert!(!is_direct_maps_place_url(
            "https://www.google.com/maps/dir/?api=1&destination=Costco"
        ));
    }

    #[test]
    fn falls_back_to_query_when_no_direct_place_url_exists() {
        let store = sample_store();
        assert_eq!(
            lookup_target_for_store(&store),
            Some(LookupTarget::Url(
                "https://www.google.com/maps/search/Costco%20Brooklyn%20Warehouse%2C%20976%203RD%20AVE%2C%20BROOKLYN%2C%20NY%2011232-2400%2C%20United%20States?hl=en&gl=US&pws=0&authuser=0&force=canvas&layer=none"
                    .to_string()
            ))
        );
    }

    #[test]
    fn preserves_direct_url_when_available() {
        let mut store = sample_store();
        store.canonical_maps_url = Some(
            "https://www.google.com/maps/place/Costco+Wholesale/@40.6557617,-74.0092635,17z/"
                .to_string(),
        );
        assert_eq!(
            lookup_target_for_store(&store),
            Some(LookupTarget::Url(
                "https://www.google.com/maps/place/Costco+Wholesale/@40.6557617,-74.0092635,17z/?hl=en&gl=US&pws=0&authuser=0&force=canvas&layer=none"
                    .to_string()
            ))
        );
    }

    #[test]
    fn prefers_cid_url_when_place_feature_id_exists() {
        let mut store = sample_store();
        store.canonical_maps_url = Some(
            "https://www.google.com/maps/place/Costco+Wholesale/@40.6557617,-74.0092635,17z/data=!3m1!4b1!4m6!3m5!1s0x89c25ab8b1538913:0xb2823f5dbd75f07f!8m2!3d40.6557617!4d-74.0092635!16s%2Fg%2F1th5kcmy"
                .to_string(),
        );
        assert_eq!(
            lookup_target_for_store(&store),
            Some(LookupTarget::Url(
                "https://www.google.com/maps?cid=12862913157566689407&hl=en&gl=US&pws=0&authuser=0&force=canvas&layer=none"
                    .to_string()
            ))
        );
    }

    #[test]
    fn adds_canvas_flags_to_direct_maps_url() {
        assert_eq!(
            canvas_maps_url("https://www.google.com/maps/place/Costco+Wholesale/@40.6557617,-74.0092635,17z/?hl=en#details"),
            "https://www.google.com/maps/place/Costco+Wholesale/@40.6557617,-74.0092635,17z/?hl=en&gl=US&pws=0&authuser=0&force=canvas&layer=none#details"
        );
        assert_eq!(
            canvas_maps_url("https://www.google.com/maps/place/Costco+Wholesale/?hl=en&gl=US&pws=0&authuser=0&force=canvas&layer=none"),
            "https://www.google.com/maps/place/Costco+Wholesale/?hl=en&gl=US&pws=0&authuser=0&force=canvas&layer=none"
        );
    }

    #[test]
    fn extracts_decimal_cid_from_maps_urls() {
        assert_eq!(
            extract_maps_cid("https://www.google.com/maps?cid=12862913157566689407&hl=en"),
            Some("12862913157566689407".to_string())
        );
        assert_eq!(
            extract_maps_cid("https://www.google.com/maps/place/Costco+Wholesale/data=!4m7!3m6!1s0x89c25ab8b1538913:0xb2823f5dbd75f07f!8m2"),
            Some("12862913157566689407".to_string())
        );
        assert_eq!(
            preferred_maps_url("https://www.google.com/maps/place/Costco+Wholesale/data=!4m7!3m6!1s0x89c25ab8b1538913:0xb2823f5dbd75f07f!8m2"),
            "https://www.google.com/maps?cid=12862913157566689407&hl=en&gl=US&pws=0&authuser=0&force=canvas&layer=none"
        );
    }

    #[test]
    fn builds_canvas_maps_search_url_for_query_targets() {
        assert_eq!(
            canvas_maps_search_url("Costco Kawasaki Warehouse, 神奈川県"),
            "https://www.google.com/maps/search/Costco%20Kawasaki%20Warehouse%2C%20%E7%A5%9E%E5%A5%88%E5%B7%9D%E7%9C%8C?hl=en&gl=US&pws=0&authuser=0&force=canvas&layer=none"
        );
        assert_eq!(percent_encode_query("A B,C"), "A%20B%2CC");
    }

    #[test]
    fn query_requires_address_data() {
        let mut store = sample_store();
        store.address.clear();
        assert_eq!(build_maps_query(&store), None);
    }

    #[test]
    fn parses_snapshot_from_file_backed_stdout_path() {
        let path = temp_crowdlens_output_path();
        fs::write(
            &path,
            serde_json::json!({
                "title": "Costco Wholesale",
                "currentPopularity": 47,
                "popularTimes": [],
            })
            .to_string(),
        )
        .unwrap();

        let snapshot = parse_snapshot_from_path_or_file(&path, DiagnosticsMode::Full).unwrap();

        assert_eq!(snapshot.title.as_deref(), Some("Costco Wholesale"));
        assert_eq!(snapshot.current_popularity, Some(47.0));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn compact_file_backed_parse_skips_large_page_fields() {
        let path = temp_crowdlens_output_path();
        fs::write(
            &path,
            serde_json::json!({
                "title": "Costco Wholesale",
                "currentPopularity": 47,
                "currentUsualPopularity": 40,
                "limitedView": false,
                "visibleText": "visible text ".repeat(1024),
                "html": "<html>large page</html>".repeat(1024),
                "ariaLabels": vec!["Popular times"; 64],
                "headings": vec!["Costco"; 64],
                "popularTimes": [],
            })
            .to_string(),
        )
        .unwrap();

        let snapshot = parse_snapshot_from_path_or_file(&path, DiagnosticsMode::Compact).unwrap();

        assert_eq!(snapshot.title.as_deref(), Some("Costco Wholesale"));
        assert_eq!(snapshot.current_popularity, Some(47.0));
        assert_eq!(snapshot.current_usual_popularity, Some(40.0));
        assert!(snapshot.visible_text.is_none());
        assert!(snapshot.html.is_none());
        assert!(snapshot.aria_labels.is_empty());
        assert!(snapshot.headings.is_empty());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn compact_diagnostics_keep_scoring_fields_without_large_page_text() {
        let snapshot = CrowdLensSnapshot {
            title: Some("Costco Wholesale".to_string()),
            current_popularity: Some(47.0),
            current_usual_popularity: Some(40.0),
            visible_text: Some("visible text ".repeat(1024)),
            html: Some("<html>large page</html>".repeat(1024)),
            aria_labels: vec!["Popular times".to_string(); 64],
            ..CrowdLensSnapshot::default()
        };

        let payload =
            snapshot.into_payload_with_diagnostics(chrono::Utc::now(), DiagnosticsMode::Compact);

        assert_eq!(payload.live_percent, Some(47.0));
        assert_eq!(payload.current_usual_percent, Some(40.0));
        assert_eq!(
            payload
                .diagnostics
                .get("currentUsualPopularity")
                .and_then(|value| value.as_f64()),
            Some(40.0)
        );
        assert!(payload.diagnostics.get("visibleText").is_none());
        assert!(payload.diagnostics.get("html").is_none());
        assert_eq!(
            payload
                .diagnostics
                .get("ariaLabelCount")
                .and_then(|value| value.as_u64()),
            Some(64)
        );
    }
}
