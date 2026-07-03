const STYLE_URLS = {
  light: "https://tiles.openfreemap.org/styles/liberty",
  dark: "https://tiles.openfreemap.org/styles/dark",
};

const STATUS_COLORS = {
  EXTREME: "#d8ff53",
  SURGING: "#b8df45",
  ELEVATED: "#d8a84e",
  NORMAL: "#e8e4dc",
  QUIET: "#7eb1c3",
  HISTORICAL: "#8b9690",
  SCRAPE_ERROR: "#c66a5b",
  UNAVAILABLE: "#66706c",
};

const STATUS_PRIORITY = {
  EXTREME: 7,
  SURGING: 6,
  ELEVATED: 5,
  QUIET: 4,
  NORMAL: 3,
  HISTORICAL: 2,
  SCRAPE_ERROR: 1,
  UNAVAILABLE: 0,
};

const DEFAULT_VIEW = { center: [-98, 38], zoom: 1.75, pitch: 0, bearing: 0 };
const POLL_INTERVAL_MS = 60_000;

const state = {
  apiBase: apiBaseFromLocation(),
  theme: preferredTheme(),
  summary: null,
  stores: [],
  anomalies: [],
  quiet: [],
  selectedStoreId: null,
  dossier: null,
  search: "",
  statusFilter: "ALL",
  mapReady: false,
  feedOpen: !window.matchMedia("(max-width: 900px)").matches,
  dossierOpen: !window.matchMedia("(max-width: 900px)").matches,
};

const elements = {
  shell: document.querySelector(".shell"),
  fieldStatus: document.querySelector("#field-status"),
  apiStatus: document.querySelector("#api-status"),
  connectionDot: document.querySelector("#connection-dot"),
  lastSweep: document.querySelector("#last-sweep"),
  liveSignals: document.querySelector("#live-signals"),
  themeToggle: document.querySelector("#theme-toggle"),
  themeLabel: document.querySelector("#theme-label"),
  anomalyList: document.querySelector("#anomaly-list"),
  quietList: document.querySelector("#quiet-list"),
  feedCount: document.querySelector("#feed-count"),
  search: document.querySelector("#store-search"),
  statusFilter: document.querySelector("#status-filter"),
  signalHealth: document.querySelector("#signal-health-grid"),
  coverageRate: document.querySelector("#coverage-rate"),
  dossier: document.querySelector("#dossier"),
  feedToggle: document.querySelector("#feed-toggle"),
  dossierToggle: document.querySelector("#dossier-toggle"),
  resetView: document.querySelector("#reset-view"),
  mapReadout: document.querySelector("#map-readout"),
  loading: document.querySelector("#loading-screen"),
};

document.documentElement.dataset.theme = state.theme;
elements.themeLabel.textContent = state.theme === "dark" ? "LIGHT" : "DARK";
syncPanelState();

const map = new maplibregl.Map({
  container: "map",
  style: STYLE_URLS[state.theme],
  center: DEFAULT_VIEW.center,
  zoom: DEFAULT_VIEW.zoom,
  pitch: DEFAULT_VIEW.pitch,
  bearing: DEFAULT_VIEW.bearing,
  minZoom: 0.65,
  maxZoom: 15,
  maxPitch: 70,
  attributionControl: false,
  renderWorldCopies: false,
  canvasContextAttributes: { antialias: true },
});

map.addControl(new maplibregl.AttributionControl({ compact: true }), "bottom-right");
map.addControl(new maplibregl.NavigationControl({ showCompass: false }), "bottom-right");

map.on("style.load", () => {
  map.setProjection({ type: "globe" });
  configureAtmosphere();
  installStoreLayers();
  state.mapReady = true;
  elements.mapReadout.textContent = `GLOBE / ${state.theme.toUpperCase()}`;
  hideLoadingWhenReady();
});

map.on("error", (event) => {
  console.error("MapLibre error", event.error);
});

map.on("styleimagemissing", (event) => {
  if (!map.hasImage(event.id)) {
    map.addImage(event.id, {
      width: 1,
      height: 1,
      data: new Uint8Array([0, 0, 0, 0]),
    });
  }
});

map.on("click", "costco-hit-area", (event) => {
  const feature = event.features?.[0];
  if (feature?.properties?.id) selectStore(feature.properties.id, { fly: false });
});

map.on("mouseenter", "costco-hit-area", () => {
  map.getCanvas().style.cursor = "pointer";
});

map.on("mouseleave", "costco-hit-area", () => {
  map.getCanvas().style.cursor = "";
});

elements.themeToggle.addEventListener("click", () => {
  state.theme = state.theme === "dark" ? "light" : "dark";
  localStorage.setItem("costco-globe-theme", state.theme);
  document.documentElement.dataset.theme = state.theme;
  elements.themeLabel.textContent = state.theme === "dark" ? "LIGHT" : "DARK";
  map.setStyle(STYLE_URLS[state.theme]);
});

elements.resetView.addEventListener("click", () => {
  map.flyTo({ ...DEFAULT_VIEW, duration: 1300, essential: true });
});

elements.feedToggle.addEventListener("pointerup", (event) => {
  event.preventDefault();
  setPanelOpen("feed", !state.feedOpen);
});

elements.feedToggle.addEventListener("click", (event) => {
  if (event.detail !== 0) return;
  setPanelOpen("feed", !state.feedOpen);
});

elements.dossierToggle.addEventListener("pointerup", (event) => {
  event.preventDefault();
  setPanelOpen("dossier", !state.dossierOpen);
});

elements.dossierToggle.addEventListener("click", (event) => {
  if (event.detail !== 0) return;
  setPanelOpen("dossier", !state.dossierOpen);
});

elements.search.addEventListener("input", (event) => {
  state.search = event.target.value.trim().toLowerCase();
  renderFeeds();
  applyStoreFilter();
});

elements.statusFilter.addEventListener("change", (event) => {
  state.statusFilter = event.target.value;
  renderFeeds();
  applyStoreFilter();
});

document.addEventListener("click", (event) => {
  if (event.target.closest("#feed-toggle, #dossier-toggle")) return;
  const row = event.target.closest("[data-store-id]");
  if (row) selectStore(row.dataset.storeId, { fly: true });
});

window.addEventListener("resize", () => {
  if (!isMobileLayout()) {
    state.feedOpen = true;
    state.dossierOpen = true;
    syncPanelState();
  }
});

loadMonitor();
window.setInterval(loadMonitor, POLL_INTERVAL_MS);

async function loadMonitor() {
  setConnectionState("loading");
  try {
    const [summary, storesResponse, anomaliesResponse, quietResponse] = await Promise.all([
      fetchJson("/api/summary"),
      fetchJson("/api/stores"),
      fetchJson("/api/anomalies?limit=50"),
      fetchJson("/api/quiet?limit=30"),
    ]);

    state.summary = summary;
    state.stores = storesResponse.stores.filter(({ store }) => store.is_active !== false);
    state.anomalies = anomaliesResponse.items;
    state.quiet = quietResponse.items;
    setConnectionState("online");
    renderSummary();
    renderFeeds();
    renderSignalHealth();
    updateStoreSource();

    if (state.selectedStoreId) {
      await loadDossier(state.selectedStoreId, { renderLoading: false });
    }
  } catch (error) {
    console.error(error);
    setConnectionState("error", error.message);
  } finally {
    hideLoadingWhenReady();
  }
}

async function fetchJson(path) {
  const controller = new AbortController();
  const timeout = window.setTimeout(() => controller.abort(), 25_000);
  try {
    const response = await fetch(`${state.apiBase}${path}`, { signal: controller.signal });
    if (!response.ok) throw new Error(`${response.status} ${response.statusText}`);
    return await response.json();
  } catch (error) {
    if (error.name === "AbortError") throw new Error("Signal API timed out");
    throw error;
  } finally {
    window.clearTimeout(timeout);
  }
}

function configureAtmosphere() {
  if (typeof map.setSky === "function") {
    map.setSky({
      "sky-color": state.theme === "dark" ? "#080b0c" : "#b9ced2",
      "horizon-color": state.theme === "dark" ? "#202a2c" : "#dce8e8",
      "fog-color": state.theme === "dark" ? "#0b0e0f" : "#d9e5e5",
      "sky-horizon-blend": 0.35,
      "horizon-fog-blend": 0.45,
      "fog-ground-blend": 0.6,
    });
  }
}

function installStoreLayers() {
  if (map.getSource("costco-stores")) return;

  map.addSource("costco-stores", {
    type: "geojson",
    data: storeFeatureCollection(),
  });

  map.addLayer({
    id: "costco-pulse",
    type: "circle",
    source: "costco-stores",
    filter: ["match", ["get", "status"], ["ELEVATED", "SURGING", "EXTREME"], true, false],
    paint: {
      "circle-radius": ["interpolate", ["linear"], ["zoom"], 0, 7, 5, 13, 10, 22],
      "circle-color": ["get", "color"],
      "circle-opacity": ["interpolate", ["linear"], ["zoom"], 0, 0.15, 7, 0.08],
      "circle-blur": 0.65,
    },
  });

  map.addLayer({
    id: "costco-points",
    type: "circle",
    source: "costco-stores",
    paint: {
      "circle-radius": [
        "interpolate",
        ["linear"],
        ["zoom"],
        0,
        ["interpolate", ["linear"], ["get", "priority"], 0, 2.5, 7, 4.5],
        5,
        ["interpolate", ["linear"], ["get", "priority"], 0, 4, 7, 7],
        10,
        ["interpolate", ["linear"], ["get", "priority"], 0, 7, 7, 11],
      ],
      "circle-color": ["get", "color"],
      "circle-opacity": ["case", ["==", ["get", "status"], "UNAVAILABLE"], 0.62, 0.95],
      "circle-stroke-color": state.theme === "dark" ? "#111516" : "#ffffff",
      "circle-stroke-width": ["interpolate", ["linear"], ["zoom"], 0, 1.4, 9, 2.4],
      "circle-stroke-opacity": 0.98,
    },
  });

  map.addLayer({
    id: "costco-selected",
    type: "circle",
    source: "costco-stores",
    filter: ["==", ["get", "id"], state.selectedStoreId || ""],
    paint: {
      "circle-radius": ["interpolate", ["linear"], ["zoom"], 0, 9, 7, 17, 12, 25],
      "circle-color": "rgba(0,0,0,0)",
      "circle-stroke-color": state.theme === "dark" ? "#fffaf0" : "#15191a",
      "circle-stroke-width": 2.5,
      "circle-stroke-opacity": 0.95,
    },
  });

  map.addLayer({
    id: "costco-hit-area",
    type: "circle",
    source: "costco-stores",
    paint: {
      "circle-radius": ["interpolate", ["linear"], ["zoom"], 0, 10, 8, 16],
      "circle-color": "rgba(0,0,0,0)",
    },
  });

  applyStoreFilter();
}

function storeFeatureCollection() {
  return {
    type: "FeatureCollection",
    features: state.stores.map((item) => {
      const status = item.latest?.status || "UNAVAILABLE";
      return {
        type: "Feature",
        geometry: { type: "Point", coordinates: [item.store.lon, item.store.lat] },
        properties: {
          id: item.store.id,
          name: item.store.name,
          region: regionLabel(item.store),
          status,
          color: STATUS_COLORS[status] || STATUS_COLORS.UNAVAILABLE,
          priority: STATUS_PRIORITY[status] ?? 0,
          anomaly: item.latest?.anomaly_delta_pct ?? 0,
          searchable: `${item.store.name} ${item.store.city || ""} ${item.store.region || ""} ${item.store.country}`.toLowerCase(),
        },
      };
    }),
  };
}

function updateStoreSource() {
  const source = map.getSource("costco-stores");
  if (source) source.setData(storeFeatureCollection());
}

function applyStoreFilter() {
  if (!state.mapReady || !map.getLayer("costco-points")) return;
  const filters = [];
  if (state.statusFilter !== "ALL") filters.push(["==", ["get", "status"], state.statusFilter]);
  if (state.search) filters.push(["in", state.search, ["get", "searchable"]]);
  const filter = filters.length === 0 ? null : filters.length === 1 ? filters[0] : ["all", ...filters];
  for (const layer of ["costco-pulse", "costco-points", "costco-hit-area"]) {
    if (!map.getLayer(layer)) continue;
    if (layer === "costco-pulse") {
      const anomalyFilter = ["match", ["get", "status"], ["ELEVATED", "SURGING", "EXTREME"], true, false];
      map.setFilter(layer, filter ? ["all", anomalyFilter, filter] : anomalyFilter);
    } else {
      map.setFilter(layer, filter);
    }
  }
}

async function selectStore(storeId, { fly }) {
  const item = state.stores.find(({ store }) => store.id === storeId);
  if (!item) return;
  state.selectedStoreId = storeId;
  renderFeeds();
  updateSelectedLayer();
  if (fly) {
    if (isMobileLayout()) setPanelOpen("feed", false);
    map.flyTo({
      center: [item.store.lon, item.store.lat],
      zoom: Math.max(map.getZoom(), 8.6),
      pitch: 28,
      bearing: 0,
      duration: 1600,
      essential: true,
    });
  } else if (isMobileLayout()) {
    setPanelOpen("dossier", true);
  }
  await loadDossier(storeId, { renderLoading: true });
}

async function loadDossier(storeId, { renderLoading }) {
  if (renderLoading) {
    elements.dossier.innerHTML = `<div class="empty-state"><span class="eyebrow">STORE DOSSIER</span><h2>Acquiring signal</h2><p>Loading local baseline and recent observations.</p></div>`;
  }
  try {
    state.dossier = await fetchJson(`/api/stores/${encodeURIComponent(storeId)}`);
    renderDossier();
  } catch (error) {
    elements.dossier.innerHTML = `<div class="empty-state"><span class="eyebrow">STORE DOSSIER</span><h2>Signal unavailable</h2><p>${escapeHtml(error.message)}</p></div>`;
  }
}

function updateSelectedLayer() {
  if (map.getLayer("costco-selected")) {
    map.setFilter("costco-selected", ["==", ["get", "id"], state.selectedStoreId || ""]);
  }
}

function renderSummary() {
  const summary = state.summary;
  elements.lastSweep.textContent = formatUtc(summary.observed_at_utc);
  elements.liveSignals.textContent = `${summary.live_signals}/${summary.total_stores}`;
}

function renderFeeds() {
  const anomalies = filterFeed(state.anomalies);
  const quiet = filterFeed(state.quiet);
  elements.feedCount.textContent = String(anomalies.length);
  elements.anomalyList.innerHTML = feedMarkup(anomalies, false);
  elements.quietList.innerHTML = feedMarkup(quiet, true);
}

function filterFeed(items) {
  return items.filter((item) => {
    const status = item.latest?.status || "UNAVAILABLE";
    const searchable = `${item.store.name} ${item.store.city || ""} ${item.store.region || ""} ${item.store.country}`.toLowerCase();
    return (state.statusFilter === "ALL" || status === state.statusFilter) && (!state.search || searchable.includes(state.search));
  });
}

function feedMarkup(items, compact) {
  if (!items.length) return `<p class="empty-copy">No signals match this view.</p>`;
  return items
    .map((item, index) => {
      const status = item.latest?.status || "UNAVAILABLE";
      const delta = formatDelta(item.latest?.anomaly_delta_pct);
      const selected = state.selectedStoreId === item.store.id ? " is-selected" : "";
      return `
        <button class="feed-row${selected}" type="button" data-store-id="${escapeHtml(item.store.id)}">
          <span class="feed-rank">${String(index + 1).padStart(2, "0")}</span>
          <span class="feed-copy">
            <strong>${escapeHtml(item.store.name)}</strong>
            <span>${escapeHtml(regionLabel(item.store))} · ${status.replaceAll("_", " ")}</span>
          </span>
          <span class="feed-delta" style="color:${STATUS_COLORS[status]}">${delta}</span>
          ${compact ? "" : `<span class="feed-bar"><i style="width:${anomalyBar(item.latest?.anomaly_delta_pct)}%;background:${STATUS_COLORS[status]}"></i></span>`}
        </button>`;
    })
    .join("");
}

function renderSignalHealth() {
  const health = state.summary.signal_health;
  const total = Math.max(state.summary.total_stores, 1);
  const coverage = Math.round(((health.live + health.historical_only) / total) * 100);
  elements.coverageRate.textContent = `${coverage}%`;
  elements.signalHealth.innerHTML = [
    ["LIVE", health.live, "var(--live)"],
    ["HISTORICAL", health.historical_only, "var(--muted)"],
    ["ERROR", health.scrape_error, "var(--error)"],
    ["PENDING", health.unavailable, "var(--muted)"],
  ]
    .map(([label, value, color]) => `<div><span>${label}</span><strong style="color:${color}">${value}</strong></div>`)
    .join("");
}

function renderDossier() {
  const dossier = state.dossier;
  if (!dossier) return;
  const latest = dossier.latest;
  const status = latest?.status || "UNAVAILABLE";
  const liveExpected = `${formatValue(latest?.live_value)} / ${formatValue(latest?.expected_value)}`;
  const history = dossier.recent_history.map((point) => point.live_value ?? point.expected_value ?? 0);
  const rhythm = averageHourly(dossier.weekly_rhythm);
  elements.dossier.innerHTML = `
    <div class="dossier-header">
      <span class="eyebrow">STORE DOSSIER</span>
      <span class="status-pill" style="--status:${STATUS_COLORS[status]}">${status.replaceAll("_", " ")}</span>
      <h2>${escapeHtml(dossier.store.name)}</h2>
      <p class="location">${escapeHtml(regionLabel(dossier.store))} · ${escapeHtml(dossier.store.country)}</p>
      <p class="address">${escapeHtml(dossier.store.address)}</p>
    </div>
    <div class="dossier-grid">
      ${metricCard("ANOMALY", formatDelta(latest?.anomaly_delta_pct), STATUS_COLORS[status])}
      ${metricCard("CURRENT / EXPECTED", liveExpected)}
      ${metricCard("LOCAL TIME", latest?.local_time || "UNKNOWN")}
      ${metricCard("OPEN / CLOSED", latest?.is_open == null ? "UNKNOWN" : latest.is_open ? "OPEN" : "CLOSED")}
      ${metricCard("SIGNAL TYPE", latest?.signal_type?.replaceAll("_", " ") || "UNAVAILABLE")}
      ${metricCard("CONFIDENCE", `${Math.round((latest?.confidence || 0) * 100)}%`)}
    </div>
    <section class="chart-block">
      <div class="section-heading"><span>24H SIGNAL</span><span>${history.length} OBS</span></div>
      ${sparkline(history, STATUS_COLORS[status])}
    </section>
    <section class="chart-block">
      <div class="section-heading"><span>WEEKLY RHYTHM</span><span>LOCAL BASELINE</span></div>
      ${sparkline(rhythm, "var(--text-secondary)")}
    </section>
    <button class="locate-button" type="button" data-store-id="${escapeHtml(dossier.store.id)}">CENTER ON WAREHOUSE</button>
  `;
}

function metricCard(label, value, color = "var(--text-primary)") {
  return `<div class="dossier-metric"><span>${label}</span><strong style="color:${color}">${escapeHtml(value)}</strong></div>`;
}

function sparkline(values, color) {
  if (values.length < 2) return `<div class="chart-empty">No recent signal.</div>`;
  const width = 320;
  const height = 84;
  const min = Math.min(...values);
  const max = Math.max(...values);
  const span = Math.max(max - min, 1);
  const points = values.map((value, index) => {
    const x = (index / (values.length - 1)) * width;
    const y = height - ((value - min) / span) * (height - 10) - 5;
    return `${x.toFixed(1)},${y.toFixed(1)}`;
  }).join(" ");
  return `<svg class="sparkline" viewBox="0 0 ${width} ${height}" preserveAspectRatio="none" aria-hidden="true"><line x1="0" y1="${height - 1}" x2="${width}" y2="${height - 1}" /><polyline points="${points}" style="stroke:${color}" /></svg>`;
}

function averageHourly(points) {
  const buckets = Array.from({ length: 24 }, () => []);
  for (const point of points) buckets[point.hour]?.push(point.expected_value);
  return buckets.map((values) => values.length ? values.reduce((sum, value) => sum + value, 0) / values.length : 0);
}

function setConnectionState(mode, detail = "") {
  elements.connectionDot.dataset.state = mode;
  if (mode === "online") {
    elements.fieldStatus.textContent = "LIVE SIGNALS ONLINE";
    elements.apiStatus.textContent = `${state.apiBase} · vector field connected`;
  } else if (mode === "error") {
    elements.fieldStatus.textContent = "DEGRADED";
    elements.apiStatus.textContent = detail || "Signal API unavailable";
  } else {
    elements.fieldStatus.textContent = "LINKING LIVE SIGNALS";
    elements.apiStatus.textContent = state.apiBase;
  }
}

function hideLoadingWhenReady() {
  if (state.mapReady && state.summary) elements.loading.classList.add("is-hidden");
}

function setPanelOpen(panel, open) {
  if (panel === "feed") state.feedOpen = open;
  if (panel === "dossier") state.dossierOpen = open;
  syncPanelState();
  window.setTimeout(() => map.resize(), 180);
}

function syncPanelState() {
  elements.shell.classList.toggle("feed-open", state.feedOpen);
  elements.shell.classList.toggle("dossier-open", state.dossierOpen);
  elements.feedToggle.setAttribute("aria-expanded", String(state.feedOpen));
  elements.dossierToggle.setAttribute("aria-expanded", String(state.dossierOpen));
  elements.feedToggle.textContent = state.feedOpen ? "HIDE FEED" : "FEED";
  elements.dossierToggle.textContent = state.dossierOpen ? "HIDE DOSSIER" : "DOSSIER";
}

function isMobileLayout() {
  return window.matchMedia("(max-width: 900px)").matches;
}

function apiBaseFromLocation() {
  const url = new URL(window.location.href);
  const explicitApi = url.searchParams.get("api");
  if (explicitApi) return explicitApi.replace(/\/$/, "");
  return url.origin.replace(/\/$/, "");
}

function preferredTheme() {
  const stored = localStorage.getItem("costco-globe-theme");
  if (stored === "light" || stored === "dark") return stored;
  return window.matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
}

function regionLabel(store) {
  return [store.city, store.region].filter(Boolean).join(", ") || store.country;
}

function formatUtc(value) {
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? "--:-- UTC" : `${date.toISOString().slice(11, 16)} UTC`;
}

function formatDelta(value) {
  return value == null ? "N/A" : `${value >= 0 ? "+" : ""}${Math.round(value)}%`;
}

function formatValue(value) {
  return value == null ? "N/A" : Math.round(value).toString();
}

function anomalyBar(value) {
  return Math.max(8, Math.min(Math.abs(value || 0) / 2, 100));
}

function escapeHtml(value) {
  return String(value)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}
