# Costco Globe

Costco Globe is a global Costco anomaly monitor with a Rust data backend and a MapLibre web client:

- `crates/shared`: shared domain models and API response types
- `crates/pipeline`: CrowdLens ingestion adapter, normalization, anomaly scoring, demo data
- `crates/backend`: Axum API surface for normalized store, anomaly, summary, and regional views
- `apps/web`: MapLibre GL JS client using OpenFreeMap vector styles and native globe projection

The repo keeps raw CrowdLens payloads distinct from normalized store state. The Rust backend serves normalized API data and the static JavaScript client. The browser app consumes those responses and renders an interactive vector globe with native labels, boundaries, anomaly layers, and store dossiers.

See `docs/architecture.md` for the initial package layout and data flow.

## Run

### Backend API

```bash
cargo run -p costco-globe-backend
```

The API will bind to `http://127.0.0.1:8787`.

Useful endpoints:

- `http://127.0.0.1:8787/healthz`
- `http://127.0.0.1:8787/api/summary`
- `http://127.0.0.1:8787/api/anomalies?limit=10`
- `http://127.0.0.1:8787/api/quiet?limit=10`
- `http://127.0.0.1:8787/api/stores`

To serve the map client from the same backend process:

```bash
COSTCO_GLOBE_STATIC_DIR="$PWD/apps/web" \
cargo run -p costco-globe-backend
```

Then open `http://127.0.0.1:8787/`.

### Backend API With Real CrowdLens

If you want the backend to scrape against the real CrowdLens runtime instead of the built-in demo dataset, set:

```bash
export COSTCO_GLOBE_STORE_REGISTRY="/absolute/path/to/costco_stores.json"
export CROWDLENS_SCRIPT="/absolute/path/to/crowdlens.mjs"
export CROWDLENS_CDP_URL="http://127.0.0.1:9222"
export CROWDLENS_NODE_BIN="node"
export COSTCO_GLOBE_STORE_LIMIT="10"
export COSTCO_GLOBE_REFRESH_MINUTES="10"
```

Then start the backend:

```bash
cargo run -p costco-globe-backend
```

Notes:

- `COSTCO_GLOBE_STORE_REGISTRY` should be a JSON array matching the shared `Store` type.
- `COSTCO_GLOBE_STORE_LIMIT` is optional and useful for smoke tests.
- `COSTCO_GLOBE_REFRESH_MINUTES` defaults to `10`.
- The backend falls back to the demo dataset when `COSTCO_GLOBE_STORE_REGISTRY` is not set.
- You still need a live Obscura CDP session for CrowdLens itself.
- Live sweeps now run continuously in the background instead of only once at startup.
- The live scheduler now uses per-store `business_hours` from the registry when they are present.
- If a store does not have parsed business hours yet, the scheduler falls back to a simple Costco-like local-time window:
  - Monday-Friday: 09:00-21:00 local
  - Saturday: 09:00-19:00 local
  - Sunday: 10:00-19:00 local
- Stores outside that local-time window are marked closed in `latest_store_state` and are not treated as live anomaly candidates until they rotate back into the scrape window.

Example CrowdLens Obscura session:

```bash
/absolute/path/to/obscura \
  serve \
  --port 9222 \
  --stealth \
  --workers 1
```

For the complete local stack, run `./scripts/start_live.sh`. It starts the
global scrape backend, serves the static MapLibre client from the Rust backend,
and lets the backend manage Obscura. Obscura is the only supported scrape
browser for this project. Everything shuts down together when you press `Ctrl-C`.

The launcher defaults to one Obscura worker and one CrowdLens scrape at a time,
with a randomized 15-30 second gap between store launches. Override
the worker count, concurrency, or pacing when tuning a different machine:

```bash
OBSCURA_WORKERS=1 \
COSTCO_GLOBE_MAX_CONCURRENCY=1 \
COSTCO_GLOBE_DISPATCH_DELAY_MIN_SECONDS=15 \
COSTCO_GLOBE_DISPATCH_DELAY_MAX_SECONDS=30 \
./scripts/start_live.sh
```

For a very small VM, use the VM scrape profile:

```bash
COSTCO_GLOBE_RESOURCE_PROFILE=vm \
./scripts/start_live.sh
```

The VM profile keeps one browser worker and one scrape in flight, lowers the
CrowdLens page settle and command timeout defaults, caps each scheduler pass to
12 stores before re-checking local business hours, and backs off failed
query-only stores for longer. It lets the backend manage Obscura so it can
recycle the browser after RSS growth. In VM mode, query-only Maps search targets
are skipped by default so scrapes use direct place/CID URLs only, and CrowdLens
only waits up to 4 seconds for delayed popular-times content after the first
settled snapshot. It does not bypass Google challenges; it just spends less CPU
and time on low-yield scrape attempts.

Useful VM overrides:

```bash
COSTCO_GLOBE_RESOURCE_PROFILE=vm \
OBSCURA_RECYCLE_RSS_MB=180 \
OBSCURA_RECYCLE_AFTER_SCRAPES=25 \
CROWDLENS_POPULAR_TIMES_WAIT_MS=4000 \
COSTCO_GLOBE_SKIP_QUERY_ONLY_STORES=true \
./scripts/start_live.sh
```

Open `http://127.0.0.1:8787/`. There is no separate Vite or npm dev server.

### Generate A Costco U.S. Store Registry

The repo now includes a registry builder that uses Costco's official warehouse sitemap as the source of truth for U.S. warehouse pages, then resolves each warehouse into a Google Maps place URL and coordinates through CrowdLens.

Smoke-test a small New York slice:

```bash
python3 scripts/generate_data.py costco-us-registry \
  --output assets/us/costco_ny_smoke.json \
  --state NY \
  --limit 2 \
  --crowdlens-script /absolute/path/to/crowdlens.mjs \
  --crowdlens-cdp-url http://127.0.0.1:9222
```

Then point the backend at that generated registry:

```bash
export COSTCO_GLOBE_STORE_REGISTRY="$PWD/assets/us/costco_ny_smoke.json"
cargo run -p costco-globe-backend
```

Notes:

- The registry builder depends on a live Obscura CDP session and a working CrowdLens checkout.
- The generated JSON matches the shared `Store` type, including per-store `business_hours`, so it can be used directly by the backend.
- A one-store example sourced from the same Costco sitemap flow lives at `assets/us/costco_brooklyn_one_store.json`.

### MapLibre client

The frontend uses MapLibre GL JS with OpenFreeMap's Liberty and Dark vector styles. MapLibre handles the native globe projection, vector labels, state/province boundaries, camera controls, and store interaction.

The client is plain browser JavaScript in `apps/web`. It loads a pinned MapLibre browser build from CDN and is served directly by the Rust backend. No npm install, bundle step, or Vite process is required.

The client fetches live `/api/summary`, `/api/stores`, `/api/anomalies`, `/api/quiet`, and `/api/stores/:id` responses from the backend.

- By default the browser client targets `http://127.0.0.1:8787`.
- You can override the backend origin with `?api=http://host:port`, for example `http://127.0.0.1:8787/?api=http://127.0.0.1:8787`.
