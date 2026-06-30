# Architecture

## Packages

- `crates/shared`: domain models, normalized snapshot types, dossier payloads, and API response envelopes
- `crates/pipeline`: CrowdLens adapter boundary, normalization helpers, status bucketing, demo data generation
- `crates/backend`: Axum API surface for stores, dossier history, anomalies, quiet stores, summary, and regional slices
- `apps/web`: MapLibre GL JS client with OpenFreeMap Liberty/Dark vector styles and native globe projection

## Flow

1. Canonical store records enter through the store registry shape in `costco-globe-shared`.
2. CrowdLens integration stays behind `CommandCrowdLensClient`, which can call an existing worker with the canonical Google Maps URL.
3. Raw payloads are preserved as `RawIngestionRecord`.
4. Normalization produces `PopularitySnapshot`, `WeeklyBaseline`, and `LatestStoreState`.
5. The backend serves only normalized responses.
6. The backend serves the static MapLibre client from `apps/web`.
7. The client consumes normalized responses and renders vector map labels, boundaries, anomaly layers, and the operational UI.

## Small VM Runtime Profile

Set `COSTCO_GLOBE_RESOURCE_PROFILE=vm` when running on the AMD Oracle free tier.

That profile keeps feature behavior intact while reducing resident memory:

- The Rust backend serves the static MapLibre client directly from `apps/web`; there is no Vite/Node dev server.
- The backend uses a current-thread Tokio runtime by default in VM mode, with a small blocking pool for scrape subprocess work.
- CrowdLens heavy-resource blocking remains enabled with the safe profile.
- Snapshot history is retained for 30 hours by default.
- Raw ingestion records are capped to 1 retained record per store by default.
- Large raw CrowdLens payloads are archived to `/tmp/costco-globe-raw-payloads` and replaced in memory with archive metadata.
- CrowdLens stdout is redirected through a temp JSON file instead of being buffered in backend memory.
- CrowdLens diagnostics are compacted after normalized scoring fields are extracted, and bulky page text/html fields are skipped during VM-mode parse.
- Managed Obscura is recycled after 25 scrapes or when RSS crosses 180 MB by default in the launcher.

Useful overrides:

```bash
export COSTCO_GLOBE_RESOURCE_PROFILE=vm
export COSTCO_GLOBE_STATIC_DIR=/path/to/CostGlobe/apps/web
export COSTCO_GLOBE_RUNTIME_PROFILE=vm
export COSTCO_GLOBE_TOKIO_MAX_BLOCKING_THREADS=2
export COSTCO_GLOBE_HISTORY_RETENTION_HOURS=30
export COSTCO_GLOBE_RAW_RECORDS_PER_STORE=1
export COSTCO_GLOBE_RAW_PAYLOAD_ARCHIVE_DIR=/tmp/costco-globe-raw-payloads
export COSTCO_GLOBE_INLINE_RAW_PAYLOAD_MAX_BYTES=2048
export CROWDLENS_HEAVY_RESOURCE_PROFILE=safe
export CROWDLENS_FILE_BACKED_OUTPUT=true
export CROWDLENS_COMPACT_DIAGNOSTICS=true
export CROWDLENS_POST_DETACH_RESAMPLE=true
export OBSCURA_RECYCLE_AFTER_SCRAPES=25
export OBSCURA_RECYCLE_RSS_MB=180
```

During a VM scrape run, watch `/api/summary.runtime` for memory and retained data shape:

```bash
curl -s http://127.0.0.1:8787/api/summary
```

Key fields:

- `runtime.backend_rss_mb`
- `runtime.obscura_rss_mb`
- `runtime.obscura_completed_scrapes_since_start`
- `runtime.dataset_snapshot_count`
- `runtime.dataset_raw_record_count`
- `runtime.dataset_inline_raw_payload_bytes`

## Schema

The initial SQL schema lives at `crates/backend/migrations/0001_initial.sql`. It includes:

- `stores`
- `raw_ingestion_records`
- `weekly_baselines`
- `popularity_snapshots`
- `latest_store_state`

## Frontend notes

The client uses:

- MapLibre GL JS native globe projection and camera controls
- OpenFreeMap Liberty and Dark vector styles
- GeoJSON circle layers for status, anomaly pulses, hit targets, and selection
- DOM panels for the top bar, anomaly rail, filters, and store dossier
