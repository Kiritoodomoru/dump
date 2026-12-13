import maplibregl from "maplibre-gl";
import "maplibre-gl/dist/maplibre-gl.css";
import workerUrl from "maplibre-gl/dist/maplibre-gl-csp-worker.js?url";
import { EdgeZoomController } from "./edgeZoom";
import {
  avatarInitials,
  clusterPeople,
  contrastInkForHex,
  type MarkerCluster,
} from "./cluster";

// Use a static same-origin worker asset instead of a blob: worker (required for Tauri WKWebView).
maplibregl.setWorkerUrl(workerUrl);

export interface MapPersonDevice {
  label: string;
  platform: string;
  online: boolean;
  lastSeenMs: number;
}

export interface MapPerson {
  key: string;
  userId: string;
  label: string;
  callsign: string;
  deviceLabel: string;
  title: string;
  detail: string;
  lat: number;
  lon: number;
  color: string;
  ts: number;
  isMe: boolean;
  isOwnAccount?: boolean;
  simulated: boolean;
  home?: { lat: number; lon: number; detectedAtMs: number } | null;
  avatarUrl?: string | null;
  online?: boolean;
  accuracyM?: number | null;
  speedKmh?: number | null;
  distanceLabel?: string | null;
  cardinal?: string | null;
  arrow?: string | null;
  precision?: string;
  devices?: MapPersonDevice[];
  shareModeFromMe?: string | null;
  linkedAtMs?: number | null;
  joinedAtMs?: number | null;
  invitedByCallsign?: string | null;
  invitedCount?: number | null;
}

export interface MapPingInput {
  lat: number;
  lon: number;
  color: string;
  label: string;
  userId?: string;
  isMe?: boolean;
  simulated?: boolean;
  active: boolean;
}

// ---------- colour helpers ----------

const HEX6_RE = /^#?[0-9a-fA-F]{6}$/;
const HEX3_RE = /^#?[0-9a-fA-F]{3}$/;

/** Normalizes `#rrggbb`, `rrggbb`, `#rgb`, or `rgb` to lowercase `#rrggbb`. */
export function validHex(c?: string | null): string | null {
  if (!c) return null;
  const trimmed = c.trim();
  if (HEX6_RE.test(trimmed)) {
    const body = trimmed.startsWith("#") ? trimmed.slice(1) : trimmed;
    return `#${body.toLowerCase()}`;
  }
  if (HEX3_RE.test(trimmed)) {
    const body = (trimmed.startsWith("#") ? trimmed.slice(1) : trimmed).toLowerCase();
    return `#${body[0]}${body[0]}${body[1]}${body[1]}${body[2]}${body[2]}`;
  }
  return null;
}

function hslToHex(h: number, s: number, l: number): string {
  const a = s * Math.min(l, 1 - l);
  const f = (n: number) => {
    const k = (n + h / 30) % 12;
    const c = l - a * Math.max(Math.min(k - 3, 9 - k, 1), -1);
    return Math.round(255 * c)
      .toString(16)
      .padStart(2, "0");
  };
  return `#${f(0)}${f(8)}${f(4)}`;
}

/** Stable, vivid per-person colour used until someone picks their own hex. */
export function defaultColorFor(id: string): string {
  let h = 2166136261;
  for (let i = 0; i < id.length; i++) {
    h ^= id.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return hslToHex(Math.abs(h) % 360, 0.85, 0.6);
}

function hexToHue(hex: string): number {
  const [r, g, b] = hexToRgb(hex).map((v) => v / 255);
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const d = max - min;
  if (d === 0) return 0;
  let h = 0;
  if (max === r) h = ((g - b) / d) % 6;
  else if (max === g) h = (b - r) / d + 2;
  else h = (r - g) / d + 4;
  return (Math.round(h * 60) + 360) % 360;
}

/**
 * Picks a vivid default colour for `id` that stays visually distinct from all `takenHexes`
 * (maximising angular separation on the 360° hue wheel when the base hue is too close).
 */
export function distinctDefaultColorFor(id: string, takenHexes: string[]): string {
  let h = 2166136261;
  for (let i = 0; i < id.length; i++) {
    h ^= id.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  const baseHue = Math.abs(h) % 360;
  const takenHues = takenHexes
    .map((c) => validHex(c))
    .filter((c): c is string => c !== null)
    .map((c) => hexToHue(c))
    .sort((a, b) => a - b);

  if (takenHues.length === 0) {
    return hslToHex(baseHue, 0.85, 0.6);
  }

  const minDist = (hue: number) =>
    takenHues.reduce((best, th) => {
      const diff = Math.abs(hue - th);
      return Math.min(best, Math.min(diff, 360 - diff));
    }, 360);

  if (minDist(baseHue) >= 45) {
    return hslToHex(baseHue, 0.85, 0.6);
  }

  // Pick the midpoint of the largest gap on the hue circle
  let bestHue = baseHue;
  let bestGap = -1;
  for (let i = 0; i < takenHues.length; i++) {
    const a = takenHues[i];
    const b = i + 1 < takenHues.length ? takenHues[i + 1] : takenHues[0] + 360;
    const gap = b - a;
    if (gap > bestGap) {
      bestGap = gap;
      bestHue = Math.round(a + gap / 2) % 360;
    }
  }
  return hslToHex(bestHue, 0.85, 0.6);
}

function hexToRgb(hex: string): [number, number, number] {
  let h = hex.trim().replace("#", "");
  if (h.length === 3) h = h.split("").map((c) => c + c).join("");
  const n = parseInt(h.slice(0, 6), 16);
  if (Number.isNaN(n)) return [128, 128, 128];
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

function mix(a: string, b: string, t: number): string {
  const ra = hexToRgb(a);
  const rb = hexToRgb(b);
  const out = ra.map((v, i) => Math.round(v + (rb[i] - v) * t));
  return `#${out.map((v) => v.toString(16).padStart(2, "0")).join("")}`;
}

// ---------- theme-matched vector style ----------

interface Theme {
  bg: string;
  land: string;
  water: string;
  coast: string;
  green: string;
  ice: string;
  building: string;
  roadMinor: string;
  roadTertiary: string;
  roadSecondary: string;
  roadPrimary: string;
  roadHighway: string;
  boundary: string;
  label: string;
  labelDim: string;
}

function readTheme(): Theme {
  const cs = getComputedStyle(document.documentElement);
  const v = (name: string, fallback: string) => cs.getPropertyValue(name).trim() || fallback;
  const bg = v("--bg", "#050806");
  const elev = v("--bg-elev", "#0d1711");
  const fg = v("--fg", "#d7f5e1");
  const dim = v("--fg-dim", "#6e997e");
  const accent = v("--accent", "#39ff88");
  const accentDim = v("--accent-dim", "#1b5e37");

  const land = mix(elev, accentDim, 0.25);
  const boundary = mix(accentDim, accent, 0.55);
  return {
    bg,
    land,
    water: bg,
    coast: mix(land, boundary, 0.35),
    green: mix(land, accent, 0.1),
    ice: mix(land, fg, 0.16),
    building: mix(land, dim, 0.22),
    roadMinor: mix(land, dim, 0.48),
    roadTertiary: mix(land, dim, 0.78),
    roadSecondary: mix(dim, accent, 0.38),
    roadPrimary: mix(dim, accent, 0.72),
    roadHighway: accent,
    boundary,
    label: mix(dim, fg, 0.5),
    labelDim: dim,
  };
}

type Stop = [number, number];
const zoomExpr = (...stops: Stop[]): any => [
  "interpolate",
  ["exponential", 1.4],
  ["zoom"],
  ...stops.flat(),
];

const linearZoomExpr = (...stops: Stop[]): any => [
  "interpolate",
  ["linear"],
  ["zoom"],
  ...stops.flat(),
];

function buildStyle(t: Theme): any {
  const road = (
    id: string,
    classes: string[],
    minzoom: number,
    color: string,
    stops: Stop[],
    extraPaint: Record<string, any> = {}
  ): any => ({
    id,
    type: "line",
    source: "omt",
    "source-layer": "transportation",
    minzoom,
    filter: ["in", ["get", "class"], ["literal", classes]],
    layout: { "line-cap": "round", "line-join": "round" },
    paint: {
      "line-color": color,
      "line-width": zoomExpr(...stops),
      ...extraPaint,
    },
  });

  const casing = (id: string, classes: string[], minzoom: number, stops: Stop[]): any => ({
    ...road(id, classes, minzoom, t.bg, stops),
  });

  const place = (
    id: string,
    classes: string[],
    minzoom: number,
    maxzoom: number,
    color: string,
    stops: Stop[],
    upper = false
  ): any => ({
    id,
    type: "symbol",
    source: "omt",
    "source-layer": "place",
    minzoom,
    maxzoom,
    filter: ["in", ["get", "class"], ["literal", classes]],
    layout: {
      "text-field": ["coalesce", ["get", "name:latin"], ["get", "name"]],
      "text-font": ["Noto Sans Regular"],
      "text-size": zoomExpr(...stops),
      "text-max-width": 8,
      "text-transform": upper ? "uppercase" : "none",
      "text-letter-spacing": upper ? 0.1 : 0,
      "symbol-sort-key": ["coalesce", ["get", "rank"], 99],
    },
    paint: {
      "text-color": color,
      "text-halo-color": t.bg,
      "text-halo-width": 1.5,
    },
  });

  const roadLabel = (
    id: string,
    classes: string[],
    minzoom: number,
    color: string,
    stops: Stop[]
  ): any => ({
    id,
    type: "symbol",
    source: "omt",
    "source-layer": "transportation_name",
    minzoom,
    filter: ["in", ["get", "class"], ["literal", classes]],
    layout: {
      "symbol-placement": "line",
      "text-field": ["coalesce", ["get", "name:latin"], ["get", "name"]],
      "text-font": ["Noto Sans Regular"],
      "text-size": linearZoomExpr(...stops),
      "text-max-angle": 30,
      "symbol-spacing": 320,
    },
    paint: {
      "text-color": color,
      "text-halo-color": t.bg,
      "text-halo-width": 1.4,
    },
  });

  const layers: any[] = [
    { id: "bg", type: "background", paint: { "background-color": t.land } },
    {
      id: "landcover-ice",
      type: "fill",
      source: "omt",
      "source-layer": "landcover",
      filter: ["==", ["get", "class"], "ice"],
      paint: { "fill-color": t.ice, "fill-opacity": 0.9 },
    },
    {
      id: "landcover-green",
      type: "fill",
      source: "omt",
      "source-layer": "landcover",
      filter: ["in", ["get", "class"], ["literal", ["grass", "wood", "wetland", "farmland"]]],
      paint: { "fill-color": t.green, "fill-opacity": 0.55 },
    },
    {
      id: "park",
      type: "fill",
      source: "omt",
      "source-layer": "park",
      minzoom: 5,
      paint: { "fill-color": t.green, "fill-opacity": 0.7 },
    },
    {
      id: "landuse-urban",
      type: "fill",
      source: "omt",
      "source-layer": "landuse",
      minzoom: 8,
      filter: ["in", ["get", "class"], ["literal", ["residential", "suburb", "neighbourhood"]]],
      paint: { "fill-color": mix(t.land, t.labelDim, 0.1), "fill-opacity": 0.55 },
    },
    {
      id: "water",
      type: "fill",
      source: "omt",
      "source-layer": "water",
      paint: {
        "fill-color": t.water,
        "fill-outline-color": t.coast,
      },
    },
    {
      id: "waterway",
      type: "line",
      source: "omt",
      "source-layer": "waterway",
      minzoom: 9,
      paint: { "line-color": t.water, "line-width": zoomExpr([9, 0.5], [14, 2], [18, 6]) },
    },
    {
      id: "building",
      type: "fill",
      source: "omt",
      "source-layer": "building",
      minzoom: 15,
      paint: { "fill-color": t.building, "fill-opacity": 0.72 },
    },

    // --- SMALL ROADS: only visible when zoomed in; disappear when zoomed out ---
    road(
      "road-path",
      ["path", "track", "pedestrian"],
      15.2,
      t.roadMinor,
      [
        [15.2, 0.5],
        [18, 1.8],
      ],
      {
        "line-dasharray": [2, 2],
        "line-opacity": linearZoomExpr([15.2, 0], [16, 0.75]),
      }
    ),
    road(
      "road-service",
      ["service"],
      14.5,
      t.roadMinor,
      [
        [14.5, 0.5],
        [18, 3.2],
      ],
      {
        "line-opacity": linearZoomExpr([14.5, 0], [15.2, 0.85]),
      }
    ),
    road(
      "road-minor",
      ["minor"],
      13,
      t.roadMinor,
      [
        [13, 0.5],
        [15, 1.6],
        [18, 7.5],
      ],
      {
        "line-opacity": linearZoomExpr([13, 0], [13.7, 0.9]),
      }
    ),
    road(
      "road-tertiary",
      ["tertiary"],
      11.2,
      t.roadTertiary,
      [
        [11.2, 0.6],
        [14, 2.2],
        [18, 11],
      ],
      {
        "line-opacity": linearZoomExpr([11.2, 0], [12, 0.95]),
      }
    ),

    // --- BIG ROADS: stay visible much further out, clearly thicker & brighter with casing ---
    casing("road-secondary-casing", ["secondary"], 8, [
      [8, 1.4],
      [14, 5],
      [18, 18],
    ]),
    road("road-secondary", ["secondary"], 8, t.roadSecondary, [
      [8, 0.7],
      [14, 3.3],
      [18, 15.5],
    ]),
    casing("road-primary-casing", ["primary"], 6, [
      [6, 1.7],
      [14, 6.8],
      [18, 22],
    ]),
    road("road-primary", ["primary"], 6, t.roadPrimary, [
      [6, 0.9],
      [14, 4.6],
      [18, 19.5],
    ]),
    casing("road-highway-casing", ["motorway", "trunk"], 4, [
      [4, 1.9],
      [14, 8],
      [18, 26],
    ]),
    road("road-highway", ["motorway", "trunk"], 4, t.roadHighway, [
      [4, 1.0],
      [14, 5.6],
      [18, 23.5],
    ]),

    {
      id: "boundary-state",
      type: "line",
      source: "omt",
      "source-layer": "boundary",
      minzoom: 4,
      filter: ["==", ["get", "admin_level"], 4],
      paint: {
        "line-color": mix(t.boundary, t.land, 0.5),
        "line-width": 0.7,
        "line-dasharray": [1, 2],
      },
    },
    {
      id: "boundary-country",
      type: "line",
      source: "omt",
      "source-layer": "boundary",
      filter: [
        "all",
        ["==", ["get", "admin_level"], 2],
        ["!=", ["get", "maritime"], 1],
      ],
      paint: {
        "line-color": t.boundary,
        "line-width": zoomExpr([0, 0.65], [6, 1.4], [12, 2]),
        "line-dasharray": [3, 2],
      },
    },

    // Road name labels
    roadLabel("road-label-big", ["motorway", "trunk", "primary", "secondary"], 11, t.label, [
      [11, 9.5],
      [16, 12],
    ]),
    roadLabel("road-label-small", ["tertiary", "minor"], 14.5, t.labelDim, [
      [14.5, 9],
      [17, 11],
    ]),

    // Place labels
    place("place-country", ["country"], 0, 7, t.label, [[1, 10], [6, 16]], true),
    place("place-state", ["state"], 4, 8, t.labelDim, [[4, 9], [8, 12]], true),
    place("place-city", ["city"], 3.5, 15, t.label, [[3, 10], [10, 16]]),
    place("place-town", ["town"], 8, 15, t.label, [[8, 10], [14, 14]]),
    place("place-village", ["village"], 11, 16, t.labelDim, [[11, 10], [15, 13]]),
    place(
      "place-suburb",
      ["suburb", "neighbourhood", "quarter"],
      12.5,
      17,
      t.labelDim,
      [[12, 9], [16, 12]]
    ),
  ];

  return {
    version: 8,
    glyphs: "https://tiles.openfreemap.org/fonts/{fontstack}/{range}.pbf",
    sources: {
      omt: { type: "vector", url: "https://tiles.openfreemap.org/planet" },
    },
    layers,
  };
}

// ---------- map view ----------

interface Pin {
  marker: maplibregl.Marker;
  el: HTMLElement;
  label: HTMLElement;
}

interface ClusterMarkerEntry {
  marker: maplibregl.Marker;
  el: HTMLElement;
  cluster: MarkerCluster;
  sig: string;
}

const WORLD_CENTER: [number, number] = [12, 20];
const DEFAULT_WORLD_ZOOM = 1.2;
const PIN_LABEL_MIN_ZOOM = 11;
const CLUSTER_RADIUS_PX = 56;
const MAP_MAX_ZOOM = 19;

export class MapView {
  readonly el: HTMLDivElement;
  onPing: (() => void) | null = null;
  onColor: ((hex: string) => void) | null = null;
  onOpenChat: ((userId: string) => void) | null = null;
  onStartCall: ((userId: string, kind: "audio" | "video") => void) | null = null;
  onPickSim: ((lat: number, lon: number) => void) | null = null;

  private canvasEl: HTMLDivElement;
  private statusEl: HTMLDivElement;
  private pinCardEl: HTMLDivElement;
  private clusterSheetEl: HTMLDivElement;
  private pingToastEl: HTMLDivElement;
  private pickBannerEl: HTMLDivElement;
  private picker: HTMLInputElement;
  private hexInput: HTMLInputElement;
  private pingBtn: HTMLButtonElement;
  private pickSimBtn: HTMLButtonElement;

  private map: maplibregl.Map | null = null;
  private edgeZoom: EdgeZoomController | null = null;
  private edgeZoomEnabled = false;
  private resizeObs: ResizeObserver | null = null;
  private markers = new Map<string, Pin>();
  private clusterMarkers = new Map<string, ClusterMarkerEntry>();
  private homeMarkers = new Map<string, Pin>();
  private activePings = new Map<
    string,
    { marker: maplibregl.Marker; el: HTMLElement; isMe: boolean; label: string }
  >();
  private people: MapPerson[] = [];
  private focusedKey: string | null = null;
  private focusedHomeUserId: string | null = null;
  private openClusterKeys: string[] | null = null;
  private clusterRafId: number | null = null;
  private lockedZoom: number | null = null;
  private lastFollowedPos: { key: string; lat: number; lon: number } | null = null;
  private programmaticMove = false;
  private lastZoom = 0;
  private fitted = false;
  private fittedWithPeers = false;
  private userMovedMap = false;
  private simAllowed = false;
  private pickingSim = false;
  private lastW = 0;
  private lastH = 0;
  private colorTimer: number | null = null;
  private statusTimer: number | null = null;
  private pingToastTimer: number | null = null;
  private staleTickTimer: number | null = null;
  private pingToastKey: string | null = null;
  private lastErrorAt = 0;
  private lastPingTarget: { lat: number; lon: number } | null = null;

  constructor() {
    this.el = document.createElement("div");
    this.el.className = "map-view";
    this.el.innerHTML = `
      <div class="map-canvas"></div>
      <div class="map-toolbar">
        <button type="button" class="map-btn primary" data-act="ping" title="Flash your position on every friend's map">◉ PING</button>
        <button type="button" class="map-btn" data-act="fit" title="Zoom to show everyone">FIT ALL</button>
        <button type="button" class="map-btn" data-act="me" title="Centre on me">ME</button>
        <button type="button" class="map-btn" data-act="world" title="Zoom out to flat Earth map">EARTH</button>
        <button type="button" class="map-btn hidden" data-act="pick-sim" title="Click anywhere on the map to set your simulated location (macOS/Windows only)">◎ PICK SIM</button>
        <span class="map-color">
          <input type="color" class="map-color-picker" value="#39ff88" title="Pick your map colour" />
          <input type="text" class="map-color-hex" maxlength="7" spellcheck="false" value="#39ff88" placeholder="#39ff88" title="Set your map colour via hexcode" />
        </span>
      </div>
      <div class="map-pick-banner hidden">◎ SIM PICK MODE — CLICK ANYWHERE ON THE MAP TO SET YOUR SIMULATED POSITION (ESC TO CANCEL)</div>
      <div class="map-pin-card hidden"></div>
      <div class="map-cluster-sheet hidden"></div>
      <div class="map-ping-toast hidden"></div>
      <div class="map-status hidden"></div>
    `;

    this.canvasEl = this.el.querySelector(".map-canvas") as HTMLDivElement;
    this.statusEl = this.el.querySelector(".map-status") as HTMLDivElement;
    this.pinCardEl = this.el.querySelector(".map-pin-card") as HTMLDivElement;
    this.clusterSheetEl = this.el.querySelector(".map-cluster-sheet") as HTMLDivElement;
    this.pingToastEl = this.el.querySelector(".map-ping-toast") as HTMLDivElement;
    this.pickBannerEl = this.el.querySelector(".map-pick-banner") as HTMLDivElement;
    this.picker = this.el.querySelector(".map-color-picker") as HTMLInputElement;
    this.hexInput = this.el.querySelector(".map-color-hex") as HTMLInputElement;
    this.pingBtn = this.el.querySelector('[data-act="ping"]') as HTMLButtonElement;
    this.pickSimBtn = this.el.querySelector('[data-act="pick-sim"]') as HTMLButtonElement;

    window.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape") {
        if (this.pickingSim) this.setPickSimMode(false);
        if (this.openClusterKeys) this.closeClusterSheet();
      }
    });

    this.el.querySelector(".map-toolbar")!.addEventListener("click", (ev) => {
      const btn = (ev.target as HTMLElement).closest("[data-act]") as HTMLElement | null;
      if (!btn) return;
      switch (btn.dataset.act) {
        case "ping":
          this.triggerPing();
          break;
        case "fit":
          this.fitAll(true);
          break;
        case "me": {
          const me = this.people.find((p) => p.isMe);
          if (me) {
            this.unlockFocus();
            this.flyToKey(me.key);
          } else {
            this.showStatus(
              this.simAllowed
                ? "NO OWN FIX YET — CLICK GPS, SIM, OR PICK SIM"
                : "NO OWN FIX YET — CLICK GPS IN TOP BAR"
            );
          }
          break;
        }
        case "world":
          this.fitWorld(true);
          break;
        case "pick-sim":
          if (this.simAllowed) {
            this.setPickSimMode(!this.pickingSim);
          }
          break;
      }
    });

    this.pingToastEl.addEventListener("click", () => {
      if (!this.lastPingTarget || !this.map) return;
      if (this.pingToastKey && this.flyToUser(this.pingToastKey)) {
        return;
      }
      this.unlockFocus();
      this.programmaticMove = true;
      this.map.flyTo({
        center: [this.lastPingTarget.lon, this.lastPingTarget.lat],
        zoom: Math.max(this.map.getZoom(), 14.5),
        speed: 1.5,
      });
    });

    this.pinCardEl.addEventListener("click", (ev) => {
      const closeBtn = (ev.target as HTMLElement).closest("[data-card-close]");
      if (closeBtn) {
        this.unlockFocus();
        return;
      }
      const chatBtn = (ev.target as HTMLElement).closest("[data-card-chat]") as HTMLElement | null;
      if (chatBtn?.dataset.cardChat) {
        this.onOpenChat?.(chatBtn.dataset.cardChat);
        return;
      }
      const callBtn = (ev.target as HTMLElement).closest("[data-card-call]") as HTMLElement | null;
      if (callBtn?.dataset.cardCall) {
        this.onStartCall?.(callBtn.dataset.cardCall, "audio");
        return;
      }
      const videoBtn = (ev.target as HTMLElement).closest("[data-card-video]") as HTMLElement | null;
      if (videoBtn?.dataset.cardVideo) {
        this.onStartCall?.(videoBtn.dataset.cardVideo, "video");
      }
    });

    this.clusterSheetEl.addEventListener("click", (ev) => {
      ev.stopPropagation();
      const target = ev.target as HTMLElement;
      if (target.closest("[data-cluster-close]")) {
        this.closeClusterSheet();
        return;
      }
      const chatBtn = target.closest("[data-cluster-chat]") as HTMLElement | null;
      if (chatBtn?.dataset.clusterChat) {
        this.closeClusterSheet();
        this.onOpenChat?.(chatBtn.dataset.clusterChat);
        return;
      }
      const row = target.closest("[data-cluster-person]") as HTMLElement | null;
      if (row?.dataset.clusterPerson) {
        const key = row.dataset.clusterPerson;
        this.closeClusterSheet();
        this.focusPerson(key);
      }
    });

    this.picker.addEventListener("input", () => {
      const hex = this.picker.value;
      this.hexInput.value = hex;
      // Update own pin and active ping wave colour immediately with zero lag
      this.applyLiveColor("me", hex);
      if (this.colorTimer !== null) window.clearTimeout(this.colorTimer);
      this.colorTimer = window.setTimeout(() => {
        this.colorTimer = null;
        this.onColor?.(hex);
      }, 220);
    });

    const commitHex = () => {
      const hex = validHex(this.hexInput.value);
      if (hex) {
        this.picker.value = hex;
        this.hexInput.value = hex;
        this.applyLiveColor("me", hex);
        this.onColor?.(hex);
      } else {
        this.showStatus("INVALID HEXCODE — USE FORMAT LIKE #39FF88");
        this.hexInput.value = this.picker.value;
      }
    };
    this.hexInput.addEventListener("change", commitHex);
    this.hexInput.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter") {
        ev.preventDefault();
        commitHex();
        this.hexInput.blur();
      }
    });
  }

  /** Mounts the (persistent) map into the freshly rendered slot. */
  attach(container: HTMLElement) {
    if (this.el.parentElement !== container) {
      container.appendChild(this.el);
    }
    if (!this.map) this.initMap();
    requestAnimationFrame(() => {
      if (!this.map) return;
      const w = this.canvasEl.clientWidth;
      const h = this.canvasEl.clientHeight;
      if (w !== this.lastW || h !== this.lastH) {
        this.lastW = w;
        this.lastH = h;
        this.map.resize();
      }
      this.map.triggerRepaint();
    });
  }

  private initMap() {
    const map = new maplibregl.Map({
      container: this.canvasEl,
      style: buildStyle(readTheme()),
      center: WORLD_CENTER,
      zoom: this.computeWorldZoom(),
      minZoom: 0,
      maxZoom: 19,
      maxPitch: 0,
      renderWorldCopies: true,
      dragRotate: false,
      pitchWithRotate: false,
      attributionControl: false,
      fadeDuration: 150,
    });
    map.touchZoomRotate.disableRotation();
    map.addControl(new maplibregl.ScaleControl({ unit: "metric" }), "bottom-left");
    this.lastZoom = map.getZoom();
    this.syncLabelVisibility();
    map.on("dragstart", (ev) => {
      if (ev.originalEvent) {
        this.userMovedMap = true;
        this.programmaticMove = false;
        if (this.focusedKey || this.focusedHomeUserId) this.unlockFocus();
        if (this.openClusterKeys) this.closeClusterSheet();
      }
    });
    map.on("zoom", (ev) => {
      const z = map.getZoom();
      const zoomedOut = z < this.lastZoom - 0.001;
      this.lastZoom = z;
      this.syncLabelVisibility();
      this.scheduleClusterSync();
      if (ev.originalEvent && this.programmaticMove) {
        this.programmaticMove = false;
      }
      if (!this.focusedKey || this.programmaticMove) return;
      if (this.lockedZoom === null) {
        this.lockedZoom = z;
      } else if (z > this.lockedZoom) {
        // Zooming closer keeps the lock active and raises the baseline zoom
        this.lockedZoom = z;
      } else if (zoomedOut && z < this.lockedZoom - 0.15) {
        // Zooming out unlocks so the user moves freely and hides the locked card
        this.unlockFocus();
      }
    });
    map.on("move", () => {
      this.scheduleClusterSync();
    });
    map.on("moveend", () => {
      this.syncLabelVisibility();
      this.syncMarkers();
      if (this.programmaticMove) {
        this.programmaticMove = false;
        if (this.focusedKey) {
          this.lockedZoom = map.getZoom();
          this.followFocusedPerson();
        }
      }
    });
    map.on("click", (ev) => {
      if (this.pickingSim && this.simAllowed) {
        this.setPickSimMode(false);
        this.onPickSim?.(ev.lngLat.lat, ev.lngLat.lng);
        return;
      }
      this.closeClusterSheet();
      this.unlockFocus();
    });
    map.on("error", (ev) => {
      const msg = (ev as { error?: { message?: string } })?.error?.message ?? "";
      console.error("[DumpMap] MapLibre error:", ev);
      const now = Date.now();
      if (now - this.lastErrorAt < 15000) return;
      this.lastErrorAt = now;
      this.showStatus(
        msg ? `MAP ERROR: ${msg.slice(0, 72)}` : "MAP TILES UNREACHABLE — CHECK YOUR CONNECTION"
      );
    });
    this.map = map;
    this.edgeZoom = new EdgeZoomController(this.el, map);
    this.edgeZoom.setEnabled(this.edgeZoomEnabled);
    if (typeof ResizeObserver !== "undefined" && !this.resizeObs) {
      this.resizeObs = new ResizeObserver(() => {
        if (!this.map) return;
        const w = this.canvasEl.clientWidth;
        const h = this.canvasEl.clientHeight;
        if (w > 0 && h > 0 && (w !== this.lastW || h !== this.lastH)) {
          this.lastW = w;
          this.lastH = h;
          this.map.resize();
        }
      });
      this.resizeObs.observe(this.canvasEl);
    }
    if (this.staleTickTimer === null) {
      this.staleTickTimer = window.setInterval(() => {
        if (!this.map) return;
        this.syncMarkers();
        this.refreshPinCard();
        this.refreshClusterSheet();
      }, 10_000);
    }
    this.syncHomes();
    this.syncMarkers();
    this.maybeFit();
  }

  private computeWorldZoom(): number {
    const w = this.canvasEl.clientWidth || window.innerWidth - 230;
    if (w <= 0) return DEFAULT_WORLD_ZOOM;
    // Frame one complete flat Earth horizontally across the canvas
    return Math.max(0.15, Math.min(2.0, Math.log2(w / 512)));
  }

  private showStatus(text: string) {
    this.statusEl.textContent = text;
    this.statusEl.classList.remove("hidden");
    if (this.statusTimer !== null) window.clearTimeout(this.statusTimer);
    this.statusTimer = window.setTimeout(() => {
      this.statusEl.classList.add("hidden");
      this.statusTimer = null;
    }, 4500);
  }

  /** Shows a short message over the map (used for errors like "no GPS fix"). */
  notify(text: string) {
    this.showStatus(text);
  }

  setSimAllowed(allowed: boolean) {
    this.simAllowed = allowed;
    this.pickSimBtn.classList.toggle("hidden", !allowed);
    if (!allowed && this.pickingSim) {
      this.setPickSimMode(false);
    }
  }

  /** Enables or disables Android-only one-handed Edge Zoom interaction. */
  setEdgeZoomEnabled(enabled: boolean) {
    this.edgeZoomEnabled = enabled;
    this.edgeZoom?.setEnabled(enabled);
  }

  setPickSimMode(active: boolean) {
    this.pickingSim = active && this.simAllowed;
    this.el.classList.toggle("picking-sim", this.pickingSim);
    this.pickSimBtn.classList.toggle("active", this.pickingSim);
    this.pickBannerEl.classList.toggle("hidden", !this.pickingSim);
  }

  /** Re-skins the map after the terminal theme changes. */
  applyTheme() {
    this.map?.setStyle(buildStyle(readTheme()));
  }

  setMyColor(hex: string, _custom: boolean) {
    this.picker.value = hex;
    if (document.activeElement !== this.hexInput) this.hexInput.value = hex;
    this.applyLiveColor("me", hex);
  }

  private applyLiveColor(key: string, hex: string) {
    const ink = contrastInkForHex(hex);
    const pin = this.markers.get(key);
    if (pin) {
      pin.el.style.setProperty("--c", hex);
      pin.el.style.setProperty("--ink", ink);
    }
    for (const entry of this.clusterMarkers.values()) {
      const av = entry.el.querySelector(`[data-avatar-key="${CSS.escape(key)}"]`) as HTMLElement | null;
      if (av) {
        av.style.setProperty("--c", hex);
        av.style.setProperty("--ink", ink);
      }
    }
    const ping = this.activePings.get(key);
    if (ping) ping.el.style.setProperty("--c", hex);
    if (key === "me") {
      const me = this.people.find((p) => p.isMe);
      if (me) {
        const homePin = this.homeMarkers.get(me.userId);
        if (homePin) homePin.el.style.setProperty("--c", hex);
      }
    }
  }

  setPingButtonActive(active: boolean) {
    this.pingBtn.classList.toggle("active", active);
    this.pingBtn.textContent = active ? "◉ PING ON" : "◉ PING";
    this.pingBtn.title = active
      ? "Click to turn OFF your map ping"
      : "Flash your position on every friend's map";
  }

  update(people: MapPerson[], myColor: string, customColor: boolean, myPingActive: boolean) {
    this.people = people;
    this.setMyColor(myColor, customColor);
    this.setPingButtonActive(myPingActive);
    this.syncHomes();
    this.syncMarkers();
    this.syncActivePings(myPingActive);
    this.followFocusedPerson();
    this.refreshPinCard();
    this.refreshClusterSheet();
    this.maybeFit();
  }

  private syncActivePings(myPingActive: boolean) {
    const me = this.people.find((p) => p.isMe);
    if (myPingActive && me) {
      this.setPingState({
        lat: me.lat,
        lon: me.lon,
        color: me.color,
        label: me.label,
        userId: me.userId,
        isMe: true,
        simulated: me.simulated,
        active: true,
      });
    } else if (!myPingActive && this.activePings.has("me")) {
      this.removePingByKey("me");
    }

    // Keep every active friend ping synced with their latest colour & coordinates immediately
    for (const p of this.people) {
      if (p.isMe) continue;
      const existing = this.activePings.get(p.userId);
      if (existing) {
        existing.marker.setLngLat([p.lon, p.lat]);
        existing.el.style.setProperty("--c", p.color);
        if (this.pingToastKey === p.userId) {
          this.pingToastEl.style.setProperty("--c", p.color);
          this.lastPingTarget = { lat: p.lat, lon: p.lon };
        }
      }
    }
  }

  private syncHomes() {
    const map = this.map;
    if (!map) return;

    // One house icon per user (pick the most recently detected home if a user has multiple devices)
    const homesByUser = new Map<
      string,
      { userId: string; callsign: string; isMe: boolean; color: string; lat: number; lon: number; detectedAtMs: number }
    >();
    for (const p of this.people) {
      if (!p.home || !Number.isFinite(p.home.lat) || !Number.isFinite(p.home.lon)) continue;
      const existing = homesByUser.get(p.userId);
      if (!existing || p.home.detectedAtMs >= existing.detectedAtMs) {
        homesByUser.set(p.userId, {
          userId: p.userId,
          callsign: p.callsign,
          isMe: p.isMe,
          color: p.color,
          lat: p.home.lat,
          lon: p.home.lon,
          detectedAtMs: p.home.detectedAtMs,
        });
      }
    }

    const seen = new Set<string>();
    for (const [uid, h] of homesByUser) {
      seen.add(uid);
      let hp = this.homeMarkers.get(uid);
      if (!hp) {
        const el = document.createElement("div");
        el.className = "map-home";
        el.innerHTML =
          '<div class="map-home-icon"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="square" stroke-linejoin="miter"><path d="M3 10.5L12 3l9 7.5"/><path d="M5.5 9.5V20h13V9.5"/><path d="M9.5 20v-6h5v6"/></svg></div><div class="map-home-label"></div>';
        const label = el.querySelector(".map-home-label") as HTMLElement;
        const marker = new maplibregl.Marker({ element: el, anchor: "center" })
          .setLngLat([h.lon, h.lat])
          .addTo(map);
        el.addEventListener("click", (ev) => {
          ev.stopPropagation();
          const cur = homesByUser.get(uid) ?? h;
          this.unlockFocus();
          this.focusedHomeUserId = uid;
          this.syncFocusedClasses();
          this.programmaticMove = true;
          map.flyTo({
            center: [cur.lon, cur.lat],
            zoom: Math.max(map.getZoom(), 15),
            speed: 1.4,
            curve: 1.42,
            essential: true,
          });
        });
        hp = { marker, el, label };
        this.homeMarkers.set(uid, hp);
      }
      hp.marker.setLngLat([h.lon, h.lat]);
      hp.el.style.setProperty("--c", h.color);
      hp.el.classList.toggle("focused", this.focusedHomeUserId === uid);
      hp.label.textContent = h.isMe ? "MY HOME" : `@${h.callsign}'s HOME`;
      hp.el.title = h.isMe
        ? `Your detected home (8h+/day)`
        : `@${h.callsign}'s detected home (8h+/day)`;
    }

    for (const [uid, hp] of this.homeMarkers) {
      if (!seen.has(uid)) {
        hp.marker.remove();
        this.homeMarkers.delete(uid);
      }
    }
  }

  private scheduleClusterSync() {
    if (this.clusterRafId !== null) return;
    this.clusterRafId = requestAnimationFrame(() => {
      this.clusterRafId = null;
      this.syncMarkers();
    });
  }

  private syncMarkers() {
    const map = this.map;
    if (!map) return;
    const now = Date.now();
    const zoom = map.getZoom();
    const clusters = clusterPeople(this.people, zoom, CLUSTER_RADIUS_PX);

    const seenPins = new Set<string>();
    const seenClusters = new Set<string>();

    for (const c of clusters) {
      if (c.members.length === 1) {
        const p = c.members[0];
        seenPins.add(p.key);
        let pin = this.markers.get(p.key);
        if (!pin) {
          const el = document.createElement("div");
          el.className = "map-pin";
          el.innerHTML = '<div class="map-pin-dot"><span class="map-pin-initials"></span></div><div class="map-pin-label"></div>';
          const label = el.querySelector(".map-pin-label") as HTMLElement;
          const marker = new maplibregl.Marker({ element: el, anchor: "center" })
            .setLngLat([p.lon, p.lat])
            .addTo(map);
          const key = p.key;
          el.addEventListener("click", (ev) => {
            ev.stopPropagation();
            this.closeClusterSheet();
            this.focusPerson(key);
          });
          pin = { marker, el, label };
          this.markers.set(p.key, pin);
        }
        const ageSec = Math.max(0, Math.floor((now - p.ts) / 1000));
        const isStale = !p.isMe && ageSec >= 60;
        const atHome = Boolean(p.home && approxDistanceM(p.lat, p.lon, p.home.lat, p.home.lon) <= 120);
        const baseLabel = `${p.simulated ? `${p.label} [SIM]` : p.label}${atHome ? " ⌂" : ""}`;
        const dotEl = pin.el.querySelector(".map-pin-dot") as HTMLElement | null;
        if (dotEl) {
          const safePhoto = isSafeAvatarUrl(p.avatarUrl) ? p.avatarUrl! : "";
          const prevPhoto = dotEl.dataset.avatar ?? "";
          if (safePhoto) {
            if (prevPhoto !== safePhoto) {
              dotEl.dataset.avatar = safePhoto;
              dotEl.innerHTML = `<img class="map-avatar-img" src="${safePhoto}" alt="" />`;
            }
          } else {
            if (prevPhoto !== "" || !dotEl.querySelector(".map-pin-initials")) {
              dotEl.dataset.avatar = "";
              dotEl.innerHTML = `<span class="map-pin-initials">${escapeMapHtml(avatarInitials(p.callsign))}</span>`;
            } else {
              const initialsEl = dotEl.querySelector(".map-pin-initials") as HTMLElement | null;
              if (initialsEl) initialsEl.textContent = avatarInitials(p.callsign);
            }
          }
        }
        pin.marker.setLngLat([p.lon, p.lat]);
        pin.el.style.setProperty("--c", p.color);
        pin.el.style.setProperty("--ink", contrastInkForHex(p.color));
        pin.label.textContent = isStale ? `${baseLabel} · ${formatStaleDuration(ageSec)}` : baseLabel;
        pin.el.title = isStale
          ? `${p.title} · Last position (not updated for ${formatStaleDuration(ageSec)})`
          : atHome
          ? `${p.title} · At Home`
          : p.title;
        pin.el.classList.toggle("me", p.isMe);
        pin.el.classList.toggle("sim", p.simulated);
        pin.el.classList.toggle("stale", isStale);
        pin.el.classList.toggle("focused", this.focusedKey === p.key);
      } else {
        seenClusters.add(c.id);
        const preview = c.members.slice(0, 3);
        const sig = `${c.members.length}|${preview
          .map((m) => `${m.userId}:${m.color}:${m.callsign}:${m.avatarUrl ? m.avatarUrl.length : 0}`)
          .join(",")}`;
        let entry = this.clusterMarkers.get(c.id);
        if (!entry) {
          const el = document.createElement("div");
          el.className = "map-cluster";
          const marker = new maplibregl.Marker({ element: el, anchor: "center" })
            .setLngLat([c.lon, c.lat])
            .addTo(map);
          const clusterId = c.id;
          el.addEventListener("click", (ev) => {
            ev.stopPropagation();
            const current = this.clusterMarkers.get(clusterId)?.cluster;
            if (current) this.handleClusterClick(current);
          });
          entry = { marker, el, cluster: c, sig: "" };
          this.clusterMarkers.set(c.id, entry);
        }
        entry.cluster = c;
        entry.marker.setLngLat([c.lon, c.lat]);
        if (entry.sig !== sig) {
          entry.sig = sig;
          const avatarsHtml = preview
            .map((m, idx) => {
              const ink = contrastInkForHex(m.color);
              const inner = isSafeAvatarUrl(m.avatarUrl)
                ? `<img class="map-avatar-img" src="${m.avatarUrl}" alt="" />`
                : escapeMapHtml(avatarInitials(m.callsign));
              return `<span class="map-cluster-avatar" data-avatar-key="${escapeMapHtml(m.key)}" style="--c:${m.color};--ink:${ink};z-index:${3 - idx}">${inner}</span>`;
            })
            .join("");
          entry.el.innerHTML = `
            <div class="map-cluster-pill">
              <div class="map-cluster-avatars">${avatarsHtml}</div>
              <span class="map-cluster-badge">${c.members.length}</span>
            </div>
          `;
        }
        const names = c.members.map((m) => m.label).join(", ");
        entry.el.title = `${c.members.length} users here: ${names}`;
        entry.el.classList.toggle("has-me", c.members.some((m) => m.isMe));
      }
    }

    for (const [key, pin] of this.markers) {
      if (!seenPins.has(key)) {
        pin.marker.remove();
        this.markers.delete(key);
      }
    }

    for (const [id, entry] of this.clusterMarkers) {
      if (!seenClusters.has(id)) {
        entry.marker.remove();
        this.clusterMarkers.delete(id);
      }
    }
  }

  private handleClusterClick(cluster: MarkerCluster) {
    const map = this.map;
    if (!map) return;

    this.unlockFocus();
    const [minLon, minLat, maxLon, maxLat] = cluster.bounds;
    const maxSpanM = approxDistanceM(minLat, minLon, maxLat, maxLon);
    const curZoom = map.getZoom();

    // Already at max zoom OR co-located inside the same building while zoomed in close:
    // open the cluster list sheet instead of trying to zoom further.
    if (curZoom >= MAP_MAX_ZOOM - 0.5 || (maxSpanM <= 15 && curZoom >= 17.5)) {
      this.openClusterSheet(cluster.members);
      return;
    }

    this.closeClusterSheet();
    this.programmaticMove = true;

    if (maxSpanM <= 15) {
      map.flyTo({
        center: [cluster.lon, cluster.lat],
        zoom: Math.min(MAP_MAX_ZOOM, Math.max(curZoom + 3, 18.5)),
        speed: 1.5,
        curve: 1.4,
        essential: true,
      });
      return;
    }

    const b = new maplibregl.LngLatBounds([minLon, minLat], [maxLon, maxLat]);
    map.fitBounds(b, {
      padding: 96,
      maxZoom: MAP_MAX_ZOOM,
      duration: 700,
    });
  }

  private openClusterSheet(members: MapPerson[]) {
    this.openClusterKeys = members.map((m) => m.key);
    this.refreshClusterSheet();
  }

  private closeClusterSheet() {
    this.openClusterKeys = null;
    this.clusterSheetEl.classList.add("hidden");
  }

  private refreshClusterSheet() {
    if (!this.openClusterKeys || this.openClusterKeys.length === 0) {
      this.clusterSheetEl.classList.add("hidden");
      return;
    }
    const members = this.openClusterKeys
      .map((k) => this.people.find((p) => p.key === k))
      .filter((p): p is MapPerson => Boolean(p));
    if (members.length === 0) {
      this.closeClusterSheet();
      return;
    }
    const now = Date.now();
    const rowsHtml = members
      .map((p) => {
        const ink = contrastInkForHex(p.color);
        const rowAvatarInner = isSafeAvatarUrl(p.avatarUrl)
          ? `<img class="map-avatar-img" src="${p.avatarUrl}" alt="" />`
          : escapeMapHtml(avatarInitials(p.callsign));
        const ageSec = Math.max(0, Math.floor((now - p.ts) / 1000));
        const ageTxt = ageSec < 60 ? `${ageSec}s ago` : `${formatStaleDuration(ageSec)} ago`;
        const isStale = !p.isMe && ageSec >= 60;
        const atHome = Boolean(p.home && approxDistanceM(p.lat, p.lon, p.home.lat, p.home.lon) <= 120);
        const tags = [
          p.simulated ? "SIM" : "REAL GPS",
          atHome ? "⌂ AT HOME" : null,
          isStale ? `LAST SEEN ${ageTxt.toUpperCase()}` : ageTxt,
        ]
          .filter(Boolean)
          .join(" · ");
        return `
          <div class="map-cluster-row" data-cluster-person="${escapeMapHtml(p.key)}">
            <span class="map-cluster-row-avatar" style="--c:${p.color};--ink:${ink}">${rowAvatarInner}</span>
            <div class="map-cluster-row-info">
              <div class="map-cluster-row-name">
                <strong style="color:${p.color}">@${escapeMapHtml(p.callsign)}</strong>
                <span class="map-cluster-row-dev">(${escapeMapHtml(p.deviceLabel)})${p.isMe ? " · YOU" : ""}</span>
              </div>
              <div class="map-cluster-row-meta">${escapeMapHtml(tags)}</div>
            </div>
            ${
              !p.isMe
                ? `<button type="button" class="map-btn primary map-cluster-row-chat" data-cluster-chat="${escapeMapHtml(p.userId)}">CHAT</button>`
                : ""
            }
          </div>
        `;
      })
      .join("");

    this.clusterSheetEl.innerHTML = `
      <div class="map-cluster-sheet-head">
        <span><strong>${members.length} USERS HERE</strong></span>
        <button type="button" data-cluster-close="1" class="map-card-x">×</button>
      </div>
      <div class="map-cluster-sheet-list">${rowsHtml}</div>
    `;
    this.clusterSheetEl.classList.remove("hidden");
  }

  private syncLabelVisibility() {
    if (!this.map) return;
    this.el.classList.toggle("labels-hidden", this.map.getZoom() < PIN_LABEL_MIN_ZOOM);
  }

  private syncFocusedClasses() {
    for (const [key, pin] of this.markers) {
      pin.el.classList.toggle("focused", this.focusedKey === key);
    }
    for (const [uid, hp] of this.homeMarkers) {
      hp.el.classList.toggle("focused", this.focusedHomeUserId === uid);
    }
  }

  private unlockFocus() {
    this.focusedKey = null;
    this.focusedHomeUserId = null;
    this.lockedZoom = null;
    this.lastFollowedPos = null;
    this.pinCardEl.classList.add("hidden");
    this.syncFocusedClasses();
  }

  private followFocusedPerson(force = false) {
    if (!this.focusedKey || !this.map || this.programmaticMove) return;
    const p = this.people.find((x) => x.key === this.focusedKey);
    if (!p) {
      this.unlockFocus();
      return;
    }
    const prev = this.lastFollowedPos;
    const moved =
      force ||
      !prev ||
      prev.key !== p.key ||
      Math.abs(prev.lat - p.lat) > 1e-6 ||
      Math.abs(prev.lon - p.lon) > 1e-6;
    if (!moved) return;
    this.lastFollowedPos = { key: p.key, lat: p.lat, lon: p.lon };
    this.programmaticMove = true;
    this.map.easeTo({
      center: [p.lon, p.lat],
      duration: 600,
      essential: true,
    });
  }

  private focusPerson(key: string) {
    const p = this.people.find((x) => x.key === key);
    if (!p) return;
    this.focusedKey = key;
    this.focusedHomeUserId = null;
    this.lastFollowedPos = { key: p.key, lat: p.lat, lon: p.lon };
    this.syncFocusedClasses();
    this.flyToKey(key, 15);
    this.refreshPinCard();
  }

  private refreshPinCard() {
    if (!this.focusedKey) {
      this.pinCardEl.classList.add("hidden");
      return;
    }
    const p = this.people.find((x) => x.key === this.focusedKey);
    if (!p) {
      this.focusedKey = null;
      this.pinCardEl.classList.add("hidden");
      return;
    }
    const ageSec = Math.max(0, Math.floor((Date.now() - p.ts) / 1000));
    const ageTxt = ageSec < 60 ? `${ageSec}s ago` : `${formatStaleDuration(ageSec)} ago`;
    const isStale = !p.isMe && ageSec >= 60;
    const atHome = Boolean(p.home && approxDistanceM(p.lat, p.lon, p.home.lat, p.home.lon) <= 120);
    const ink = contrastInkForHex(p.color);
    const hasAvatar = Boolean(p.avatarUrl && p.avatarUrl.startsWith("data:image/"));
    const avatarInner = hasAvatar
      ? `<img class="map-pin-card-avatar-img" src="${p.avatarUrl}" alt="@${escapeMapHtml(p.callsign)}" />`
      : `<span class="map-pin-card-avatar-initials">${escapeMapHtml(avatarInitials(p.callsign))}</span>`;

    const fmtDate = (ms?: number | null): string | null => {
      if (!ms || ms <= 0) return null;
      try {
        return new Date(ms).toLocaleDateString(undefined, {
          year: "numeric",
          month: "short",
          day: "numeric",
        });
      } catch {
        return null;
      }
    };

    const statusBadge =
      typeof p.online === "boolean"
        ? p.online
          ? `<span class="map-pin-status online">● ONLINE</span>`
          : `<span class="map-pin-status offline">○ OFFLINE</span>`
        : "";

    this.pinCardEl.style.setProperty("--c", p.color);
    this.pinCardEl.style.setProperty("--ink", ink);
    const srcHtml = p.simulated
      ? `<span class="src-badge sim">SOURCE: SIMULATED LOCATION</span>`
      : `<span class="src-badge real">SOURCE: REAL GPS</span>`;
    const homeHtml = atHome
      ? `<span class="src-badge home-badge">⌂ AT HOME</span>`
      : p.home
      ? `<span class="src-badge home-badge">⌂ HOME KNOWN (8H+/DAY)</span>`
      : "";
    const staleHtml = isStale
      ? `<span class="src-badge stale-warn">⏱ LAST POSITION · GPS NOT UPDATED FOR ${escapeMapHtml(
          formatStaleDuration(ageSec).toUpperCase()
        )}</span>`
      : "";

    const infoRows: string[] = [];
    if (p.distanceLabel) {
      const distVal = [p.distanceLabel, p.cardinal ?? "", p.arrow ?? ""].filter(Boolean).join(" ");
      infoRows.push(
        `<div class="map-pin-info-row"><span class="map-pin-info-k">DISTANCE</span><span class="map-pin-info-v">${escapeMapHtml(distVal)}</span></div>`
      );
    }
    const accTxt = typeof p.accuracyM === "number" && p.accuracyM > 0 ? ` (±${Math.round(p.accuracyM)}m)` : "";
    infoRows.push(
      `<div class="map-pin-info-row"><span class="map-pin-info-k">POSITION</span><span class="map-pin-info-v">${p.lat.toFixed(5)}, ${p.lon.toFixed(5)}${accTxt}</span></div>`
    );
    if (typeof p.speedKmh === "number" && p.speedKmh > 0.5) {
      infoRows.push(
        `<div class="map-pin-info-row"><span class="map-pin-info-k">SPEED</span><span class="map-pin-info-v">${p.speedKmh.toFixed(1)} km/h</span></div>`
      );
    }
    const updatedVal = [ageTxt, p.precision ? p.precision.toUpperCase() : ""].filter(Boolean).join(" · ");
    infoRows.push(
      `<div class="map-pin-info-row"><span class="map-pin-info-k">UPDATED</span><span class="map-pin-info-v">${escapeMapHtml(updatedVal)}</span></div>`
    );
    if (!p.isMe && !p.isOwnAccount && p.shareModeFromMe) {
      infoRows.push(
        `<div class="map-pin-info-row"><span class="map-pin-info-k">SHARING</span><span class="map-pin-info-v">${escapeMapHtml(p.shareModeFromMe.toUpperCase())}</span></div>`
      );
    }
    const joinedStr = fmtDate(p.joinedAtMs);
    if (joinedStr) {
      infoRows.push(
        `<div class="map-pin-info-row"><span class="map-pin-info-k">JOINED</span><span class="map-pin-info-v">${escapeMapHtml(joinedStr)}</span></div>`
      );
    }
    const linkedStr = !p.isMe && !p.isOwnAccount ? fmtDate(p.linkedAtMs) : null;
    if (linkedStr) {
      infoRows.push(
        `<div class="map-pin-info-row"><span class="map-pin-info-k">PAIRED</span><span class="map-pin-info-v">${escapeMapHtml(linkedStr)}</span></div>`
      );
    }
    if (p.invitedByCallsign) {
      infoRows.push(
        `<div class="map-pin-info-row"><span class="map-pin-info-k">INVITED BY</span><span class="map-pin-info-v">@${escapeMapHtml(p.invitedByCallsign)}</span></div>`
      );
    }
    if (typeof p.invitedCount === "number" && p.invitedCount > 0) {
      infoRows.push(
        `<div class="map-pin-info-row"><span class="map-pin-info-k">INVITES</span><span class="map-pin-info-v">${p.invitedCount}</span></div>`
      );
    }
    infoRows.push(
      `<div class="map-pin-info-row"><span class="map-pin-info-k">COLOR</span><span class="map-pin-info-v"><span class="peer-swatch" style="--c:${p.color}"></span> ${p.color.toUpperCase()}</span></div>`
    );

    const devicesHtml =
      p.devices && p.devices.length > 0
        ? `<div class="map-pin-devices">
            <div class="map-pin-devices-head">DEVICES (${p.devices.length})</div>
            ${p.devices
              .map(
                (d) =>
                  `<div class="map-pin-device-row">
                    <span class="map-pin-device-dot ${d.online ? "online" : "offline"}">${d.online ? "●" : "○"}</span>
                    <span class="map-pin-device-name">${escapeMapHtml(d.label)}</span>
                    <span class="map-pin-device-plat">${escapeMapHtml(d.platform)}</span>
                  </div>`
              )
              .join("")}
          </div>`
        : "";

    this.pinCardEl.innerHTML = `
      <button type="button" data-card-close="1" class="map-card-x map-pin-card-close-abs">×</button>
      <div class="map-pin-card-hero">
        <div class="map-pin-card-avatar" style="--c:${p.color};--ink:${ink}">${avatarInner}</div>
        <div class="map-pin-card-identity">
          <strong class="map-pin-card-callsign">@${escapeMapHtml(p.callsign)}</strong>
          <div class="map-pin-card-sub">
            <span class="map-pin-card-dev">${escapeMapHtml(p.deviceLabel)}</span>
            ${statusBadge}
          </div>
        </div>
      </div>
      <div class="map-pin-card-body">
        <div class="map-pin-card-badges">
          ${srcHtml}
          ${homeHtml}
          ${staleHtml}
        </div>
        <div class="map-pin-info-grid">
          ${infoRows.join("")}
        </div>
        ${devicesHtml}
      </div>
      ${
        !p.isMe && !p.isOwnAccount
          ? `<div class="map-pin-card-actions">
              <button type="button" class="map-btn primary" data-card-chat="${escapeMapHtml(p.userId)}">CHAT</button>
              <button type="button" class="map-btn" data-card-call="${escapeMapHtml(p.userId)}" title="Start E2EE voice call">CALL</button>
              <button type="button" class="map-btn" data-card-video="${escapeMapHtml(p.userId)}" title="Start E2EE video call">VIDEO</button>
            </div>`
          : ""
      }
    `;
    this.pinCardEl.classList.remove("hidden");
  }

  private maybeFit() {
    if (!this.map || this.people.length === 0) return;
    const hasPeers = this.people.some((p) => !p.isMe);
    if (!this.fitted) {
      this.fitted = true;
      this.fittedWithPeers = hasPeers;
      this.fitAll(false);
      return;
    }
    // If initial auto-fit only framed our own pin before friends' locations arrived,
    // automatically re-frame once the first friend pin arrives (unless user already moved/locked).
    if (!this.fittedWithPeers && hasPeers && !this.userMovedMap && !this.focusedKey) {
      this.fittedWithPeers = true;
      this.fitAll(true);
    }
  }

  fitWorld(animate: boolean) {
    if (!this.map) return;
    this.unlockFocus();
    const zoom = this.computeWorldZoom();
    if (!animate) {
      this.map.jumpTo({ center: WORLD_CENTER, zoom });
      return;
    }
    this.programmaticMove = true;
    this.map.flyTo({
      center: WORLD_CENTER,
      zoom,
      speed: 1.4,
      curve: 1.42,
      essential: true,
    });
  }

  fitAll(animate: boolean) {
    const map = this.map;
    if (!map) return;
    this.unlockFocus();
    const pts = this.people;
    if (pts.length === 0) {
      this.fitWorld(animate);
      return;
    }
    if (pts.length === 1) {
      const target = {
        center: [pts[0].lon, pts[0].lat] as [number, number],
        zoom: Math.max(map.getZoom(), 14),
      };
      if (!animate) {
        map.jumpTo(target);
      } else {
        this.programmaticMove = true;
        map.flyTo({ ...target, speed: 1.4, curve: 1.42, essential: true });
      }
      return;
    }
    const b = new maplibregl.LngLatBounds();
    pts.forEach((p) => b.extend([p.lon, p.lat]));
    if (animate) this.programmaticMove = true;
    map.fitBounds(b, { padding: 90, maxZoom: 15, duration: animate ? 1000 : 0 });
  }

  private flyToKey(key: string, minZoom = 14.5) {
    const p = this.people.find((x) => x.key === key);
    if (!p || !this.map) return false;
    const targetZoom = Math.max(this.map.getZoom(), minZoom);
    if (this.focusedKey === key) {
      this.lockedZoom = targetZoom;
      this.lastFollowedPos = { key: p.key, lat: p.lat, lon: p.lon };
    }
    this.programmaticMove = true;
    this.map.flyTo({
      center: [p.lon, p.lat],
      zoom: targetZoom,
      speed: 1.4,
      curve: 1.42,
      essential: true,
    });
    return true;
  }

  /** Fly to the first live device of a user and lock onto them. Returns false when they have no position. */
  flyToUser(userId: string): boolean {
    const p = this.people.find((x) => x.userId === userId);
    if (!p) return false;
    this.focusPerson(p.key);
    return true;
  }

  private triggerPing() {
    this.onPing?.();
  }

  private removePingByKey(key: string) {
    const existing = this.activePings.get(key);
    if (existing) {
      existing.marker.remove();
      this.activePings.delete(key);
    }
    if (this.pingToastKey === key) {
      this.pingToastKey = null;
      this.pingToastEl.classList.add("hidden");
      if (this.pingToastTimer !== null) {
        window.clearTimeout(this.pingToastTimer);
        this.pingToastTimer = null;
      }
    }
  }

  /** Toggles or updates a pure graphical pulsing wave at a position in the sender's colour. */
  setPingState(p: MapPingInput) {
    const map = this.map;
    if (!map) return;
    const key = p.isMe ? "me" : p.userId ?? p.label;

    if (!p.active) {
      this.removePingByKey(key);
      if (p.isMe) this.setPingButtonActive(false);
      return;
    }

    const existing = this.activePings.get(key);
    if (existing) {
      existing.marker.setLngLat([p.lon, p.lat]);
      existing.el.style.setProperty("--c", p.color);
      existing.label = p.label;
    } else {
      const el = document.createElement("div");
      el.className = "map-ping";
      el.style.setProperty("--c", p.color);
      // Pure graphical wave only (no "PING YOU" text label)
      el.innerHTML =
        '<span class="ring"></span><span class="ring r2"></span><span class="ring r3"></span><span class="beacon"></span>';
      const marker = new maplibregl.Marker({ element: el, anchor: "center" })
        .setLngLat([p.lon, p.lat])
        .addTo(map);
      this.activePings.set(key, { marker, el, isMe: Boolean(p.isMe), label: p.label });
    }

    if (p.isMe) {
      this.setPingButtonActive(true);
    } else {
      this.lastPingTarget = { lat: p.lat, lon: p.lon };
      this.pingToastKey = key;
      this.pingToastEl.style.setProperty("--c", p.color);
      this.pingToastEl.textContent = `◉ ${p.label}${p.simulated ? " [SIM]" : ""} PINGED — CLICK TO LOCATE`;
      this.pingToastEl.classList.remove("hidden");
      if (this.pingToastTimer !== null) window.clearTimeout(this.pingToastTimer);
      this.pingToastTimer = window.setTimeout(() => {
        this.pingToastEl.classList.add("hidden");
        this.pingToastTimer = null;
      }, 9000);
    }
  }
}

function isSafeAvatarUrl(src?: string | null): boolean {
  return Boolean(src && src.startsWith("data:image/"));
}

function approxDistanceM(lat1: number, lon1: number, lat2: number, lon2: number): number {
  const rad = Math.PI / 180;
  const dLat = (lat2 - lat1) * rad;
  const dLon = (lon2 - lon1) * rad;
  const a =
    Math.sin(dLat / 2) ** 2 +
    Math.cos(lat1 * rad) * Math.cos(lat2 * rad) * Math.sin(dLon / 2) ** 2;
  return 6371000 * 2 * Math.atan2(Math.sqrt(a), Math.sqrt(1 - a));
}

function formatStaleDuration(ageSec: number): string {
  if (ageSec < 60) return `${ageSec}s`;
  const mins = Math.floor(ageSec / 60);
  if (mins < 60) return `${mins}m`;
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  if (hours < 24) return remMins > 0 ? `${hours}h ${remMins}m` : `${hours}h`;
  const days = Math.floor(hours / 24);
  const remHours = hours % 24;
  return remHours > 0 ? `${days}d ${remHours}h` : `${days}d`;
}

function escapeMapHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}
