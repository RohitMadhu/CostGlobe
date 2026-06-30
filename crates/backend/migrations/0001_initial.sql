CREATE TABLE IF NOT EXISTS stores (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    address TEXT NOT NULL,
    country TEXT NOT NULL,
    region TEXT,
    city TEXT,
    timezone TEXT NOT NULL,
    lat REAL NOT NULL,
    lon REAL NOT NULL,
    canonical_maps_url TEXT,
    external_place_id TEXT,
    is_active INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS raw_ingestion_records (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    store_id TEXT NOT NULL,
    observed_at_utc TEXT NOT NULL,
    source TEXT NOT NULL,
    fetch_status TEXT NOT NULL,
    raw_payload_json TEXT NOT NULL,
    FOREIGN KEY (store_id) REFERENCES stores (id)
);

CREATE TABLE IF NOT EXISTS weekly_baselines (
    store_id TEXT NOT NULL,
    day_of_week INTEGER NOT NULL,
    hour INTEGER NOT NULL,
    expected_value REAL NOT NULL,
    PRIMARY KEY (store_id, day_of_week, hour),
    FOREIGN KEY (store_id) REFERENCES stores (id)
);

CREATE TABLE IF NOT EXISTS popularity_snapshots (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    store_id TEXT NOT NULL,
    observed_at_utc TEXT NOT NULL,
    local_day_of_week INTEGER NOT NULL,
    local_hour INTEGER NOT NULL,
    live_value REAL,
    expected_value REAL,
    anomaly_ratio REAL,
    anomaly_delta_pct REAL,
    status TEXT NOT NULL,
    signal_type TEXT NOT NULL,
    confidence REAL NOT NULL,
    FOREIGN KEY (store_id) REFERENCES stores (id)
);

CREATE TABLE IF NOT EXISTS latest_store_state (
    store_id TEXT PRIMARY KEY,
    observed_at_utc TEXT NOT NULL,
    status TEXT NOT NULL,
    anomaly_ratio REAL,
    anomaly_delta_pct REAL,
    live_value REAL,
    expected_value REAL,
    signal_type TEXT NOT NULL,
    confidence REAL NOT NULL,
    local_time TEXT NOT NULL,
    is_open INTEGER,
    FOREIGN KEY (store_id) REFERENCES stores (id)
);

CREATE INDEX IF NOT EXISTS idx_raw_ingestion_store_time
    ON raw_ingestion_records (store_id, observed_at_utc DESC);

CREATE INDEX IF NOT EXISTS idx_snapshots_store_time
    ON popularity_snapshots (store_id, observed_at_utc DESC);

CREATE INDEX IF NOT EXISTS idx_latest_state_status
    ON latest_store_state (status, anomaly_delta_pct DESC);
