import type { MapPerson } from "./map";

export interface MarkerCluster {
  /** Stable identifier for DOM marker reuse (single person key, or sorted unique userIds). */
  id: string;
  /** Centroid longitude in degrees. */
  lon: number;
  /** Centroid latitude in degrees. */
  lat: number;
  /** Distinct user accounts in this cluster (1 = single user pin, >= 2 = grouped user cluster pill). */
  members: MapPerson[];
  /** Geographic bounding box [minLon, minLat, maxLon, maxLat]. */
  bounds: [number, number, number, number];
}

const MAX_LAT = 85.05112878;

/**
 * Projects WGS84 (lon, lat) into normalized Web Mercator coordinates in [0, 1] x [0, 1].
 */
function projectMercator01(lon: number, lat: number): [number, number] {
  const clampedLat = Math.max(-MAX_LAT, Math.min(MAX_LAT, lat));
  const sin = Math.sin((clampedLat * Math.PI) / 180);
  const x = (lon + 180) / 360;
  const y = 0.5 - (0.25 * Math.log((1 + sin) / (1 - sin))) / Math.PI;
  return [x, Math.max(0, Math.min(1, y))];
}

/**
 * Spatial-hash-grid clustering in Web Mercator screen-pixel space.
 *
 * MapLibre GL JS uses 512px base tiles (worldSize = 512 * 2^zoom), so projecting
 * into world-pixel coordinates and indexing into a grid of cell size `radiusPx`
 * gives O(N) neighbor lookup (3x3 cell neighborhood) with smooth fractional-zoom
 * transitions and zero map-projection roundtrips per pair.
 */
export function clusterPeople(
  people: MapPerson[],
  zoom: number,
  radiusPx = 56
): MarkerCluster[] {
  const valid: Array<{ p: MapPerson; px: number; py: number; cellX: number; cellY: number }> = [];
  const worldSize = 512 * Math.pow(2, Math.max(0, zoom));
  const cellSize = Math.max(16, radiusPx);
  const gridCols = Math.max(1, Math.ceil(worldSize / cellSize));

  // Deterministic ordering keeps cluster formation and avatar order stable across pan/zoom frames
  const ordered = people
    .filter((p) => Number.isFinite(p.lat) && Number.isFinite(p.lon))
    .slice()
    .sort((a, b) => {
      if (a.isMe !== b.isMe) return a.isMe ? -1 : 1;
      if (b.ts !== a.ts) return b.ts - a.ts;
      return a.key.localeCompare(b.key);
    });

  const grid = new Map<number, number[]>();

  for (let i = 0; i < ordered.length; i++) {
    const p = ordered[i];
    const [mx, my] = projectMercator01(p.lon, p.lat);
    const px = mx * worldSize;
    const py = my * worldSize;
    const cellX = Math.floor(px / cellSize);
    const cellY = Math.floor(py / cellSize);
    valid.push({ p, px, py, cellX, cellY });

    const hash = cellY * (gridCols + 2) + cellX;
    let bucket = grid.get(hash);
    if (!bucket) {
      bucket = [];
      grid.set(hash, bucket);
    }
    bucket.push(i);
  }

  const radiusSq = radiusPx * radiusPx;
  const visited = new Uint8Array(valid.length);
  const clusters: MarkerCluster[] = [];

  for (let i = 0; i < valid.length; i++) {
    if (visited[i]) continue;
    visited[i] = 1;

    const seed = valid[i];
    const rawMembers: MapPerson[] = [seed.p];

    // Check 3x3 surrounding spatial hash cells (wrapping horizontally across the antimeridian)
    for (let dy = -1; dy <= 1; dy++) {
      const ny = seed.cellY + dy;
      if (ny < 0) continue;
      for (let dx = -1; dx <= 1; dx++) {
        let nx = seed.cellX + dx;
        if (nx < 0) nx += gridCols;
        else if (nx >= gridCols) nx -= gridCols;

        const bucket = grid.get(ny * (gridCols + 2) + nx);
        if (!bucket) continue;

        for (let k = 0; k < bucket.length; k++) {
          const j = bucket[k];
          if (visited[j]) continue;
          const cand = valid[j];

          let dpx = Math.abs(seed.px - cand.px);
          if (dpx > worldSize * 0.5) dpx = worldSize - dpx;
          const dpy = seed.py - cand.py;
          if (dpx * dpx + dpy * dpy <= radiusSq) {
            visited[j] = 1;
            rawMembers.push(cand.p);
          }
        }
      }
    }

    // Deduplicate by account (userId): multiple devices of the same user count as 1 user,
    // never forming a cluster pill on their own or inflating another cluster's user count.
    // Because `ordered` sorts `isMe` first and then by freshest `ts`, the first entry per
    // userId is automatically that user's primary / most-recent device.
    const uniqueUsers: MapPerson[] = [];
    const seenUsers = new Set<string>();
    for (const m of rawMembers) {
      if (!seenUsers.has(m.userId)) {
        seenUsers.add(m.userId);
        uniqueUsers.push(m);
      }
    }

    const anchor = uniqueUsers[0];
    let sumLat = anchor.lat;
    let sumRelLon = 0;
    let minLon = anchor.lon;
    let maxLon = anchor.lon;
    let minLat = anchor.lat;
    let maxLat = anchor.lat;
    for (let u = 1; u < uniqueUsers.length; u++) {
      const m = uniqueUsers[u];
      sumLat += m.lat;
      let relLon = m.lon - anchor.lon;
      if (relLon > 180) relLon -= 360;
      else if (relLon < -180) relLon += 360;
      sumRelLon += relLon;
      if (m.lon < minLon) minLon = m.lon;
      if (m.lon > maxLon) maxLon = m.lon;
      if (m.lat < minLat) minLat = m.lat;
      if (m.lat > maxLat) maxLat = m.lat;
    }

    let avgLon = anchor.lon + sumRelLon / uniqueUsers.length;
    if (avgLon > 180) avgLon -= 360;
    else if (avgLon < -180) avgLon += 360;

    const id =
      uniqueUsers.length === 1
        ? `pin:${uniqueUsers[0].key}`
        : `cluster:${uniqueUsers
            .map((m) => m.userId)
            .sort()
            .join("|")}`;

    clusters.push({
      id,
      lon: avgLon,
      lat: sumLat / uniqueUsers.length,
      members: uniqueUsers,
      bounds: [minLon, minLat, maxLon, maxLat],
    });
  }

  return clusters;
}

/**
 * Generates a crisp 1-2 character avatar monogram from a callsign.
 */
export function avatarInitials(callsign: string): string {
  const cleaned = callsign.replace(/^@+/, "").trim();
  if (!cleaned) return "?";
  const parts = cleaned.split(/[\s._-]+/).filter(Boolean);
  if (parts.length >= 2) {
    return (parts[0][0] + parts[1][0]).toUpperCase();
  }
  return cleaned.slice(0, 2).toUpperCase();
}

/**
 * Picks dark or light ink for maximum legibility over an arbitrary hex avatar colour.
 */
export function contrastInkForHex(hex: string): string {
  const clean = hex.trim().replace("#", "");
  const full =
    clean.length === 3
      ? clean
          .split("")
          .map((c) => c + c)
          .join("")
      : clean;
  const n = parseInt(full.slice(0, 6), 16);
  if (Number.isNaN(n)) return "#050806";
  const r = (n >> 16) & 255;
  const g = (n >> 8) & 255;
  const b = n & 255;
  const luminance = (0.299 * r + 0.587 * g + 0.114 * b) / 255;
  return luminance > 0.55 ? "#050806" : "#ffffff";
}
