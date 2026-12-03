import type { LiveDeviceTelemetry, MyLocation, PeerSummary } from "./types";

export interface RadarHitTarget {
  userId: string;
  deviceId: string;
  label: string;
  cx: number;
  cy: number;
}

export class TerminalRadar {
  private canvas: HTMLCanvasElement;
  private ctx: CanvasRenderingContext2D;
  private sweepAngle = 0;
  private rafId: number | null = null;
  private hitTargets: RadarHitTarget[] = [];

  public rangeMeters = 2000;
  public inspectedUserId: string | null = null;
  public myLocation: MyLocation | null = null;
  public peers: PeerSummary[] = [];
  public locations: Record<string, LiveDeviceTelemetry> = {};
  public onSelectUser: ((userId: string) => void) | null = null;

  constructor(canvas: HTMLCanvasElement) {
    this.canvas = canvas;
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      throw new Error("2D canvas context unavailable");
    }
    this.ctx = ctx;
    this.canvas.addEventListener("click", this.handleClick);
  }

  public start() {
    if (this.rafId !== null) return;
    const tick = () => {
      this.sweepAngle = (this.sweepAngle + 0.018) % (Math.PI * 2);
      this.draw();
      this.rafId = requestAnimationFrame(tick);
    };
    this.rafId = requestAnimationFrame(tick);
  }

  public stop() {
    if (this.rafId !== null) {
      cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
    this.canvas.removeEventListener("click", this.handleClick);
  }

  private handleClick = (ev: MouseEvent) => {
    const rect = this.canvas.getBoundingClientRect();
    const x = ev.clientX - rect.left;
    const y = ev.clientY - rect.top;

    let closest: RadarHitTarget | null = null;
    let bestDist = 28;
    for (const target of this.hitTargets) {
      const d = Math.hypot(target.cx - x, target.cy - y);
      if (d < bestDist) {
        bestDist = d;
        closest = target;
      }
    }
    if (closest && this.onSelectUser) {
      this.onSelectUser(closest.userId);
    }
  };

  private getThemeColor(varName: string, fallback: string): string {
    const val = getComputedStyle(document.documentElement).getPropertyValue(varName).trim();
    return val || fallback;
  }

  private draw() {
    const dpr = window.devicePixelRatio || 1;
    const cssW = this.canvas.clientWidth || 280;
    const cssH = this.canvas.clientHeight || 280;
    if (this.canvas.width !== Math.round(cssW * dpr) || this.canvas.height !== Math.round(cssH * dpr)) {
      this.canvas.width = Math.round(cssW * dpr);
      this.canvas.height = Math.round(cssH * dpr);
    }

    const ctx = this.ctx;
    ctx.save();
    ctx.scale(dpr, dpr);

    const bg = this.getThemeColor("--bg-panel", "#070b08");
    const fg = this.getThemeColor("--accent", "#39ff88");
    const dim = this.getThemeColor("--accent-dim", "#174f2e");
    const warn = this.getThemeColor("--warn", "#ffb347");

    ctx.fillStyle = bg;
    ctx.fillRect(0, 0, cssW, cssH);

    const cx = cssW / 2;
    const cy = cssH / 2;
    const radius = Math.min(cssW, cssH) * 0.42;

    // Concentric range rings
    ctx.strokeStyle = dim;
    ctx.lineWidth = 1;
    for (const mult of [0.33, 0.66, 1.0]) {
      ctx.beginPath();
      ctx.arc(cx, cy, radius * mult, 0, Math.PI * 2);
      ctx.stroke();
    }

    // Crosshairs
    ctx.beginPath();
    ctx.moveTo(cx - radius - 6, cy);
    ctx.lineTo(cx + radius + 6, cy);
    ctx.moveTo(cx, cy - radius - 6);
    ctx.lineTo(cx, cy + radius + 6);
    ctx.stroke();

    // Cardinal labels
    ctx.fillStyle = fg;
    ctx.font = "11px 'SF Mono', 'JetBrains Mono', Menlo, monospace";
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.fillText("N", cx, cy - radius - 13);
    ctx.fillText("S", cx, cy + radius + 13);
    ctx.fillText("E", cx + radius + 13, cy);
    ctx.fillText("W", cx - radius - 13, cy);

    // Sweeping beam
    const grad = ctx.createRadialGradient(cx, cy, 2, cx, cy, radius);
    grad.addColorStop(0, "rgba(57, 255, 136, 0.04)");
    grad.addColorStop(1, "rgba(57, 255, 136, 0.14)");
    ctx.fillStyle = grad;
    ctx.beginPath();
    ctx.moveTo(cx, cy);
    ctx.arc(cx, cy, radius, this.sweepAngle - 0.35, this.sweepAngle);
    ctx.closePath();
    ctx.fill();

    ctx.strokeStyle = fg;
    ctx.globalAlpha = 0.55;
    ctx.beginPath();
    ctx.moveTo(cx, cy);
    ctx.lineTo(cx + Math.cos(this.sweepAngle) * radius, cy + Math.sin(this.sweepAngle) * radius);
    ctx.stroke();
    ctx.globalAlpha = 1;

    // Origin center crosshair (+)
    ctx.fillStyle = fg;
    ctx.fillRect(cx - 2, cy - 2, 4, 4);

    // Range readout
    ctx.fillStyle = dim;
    ctx.textAlign = "right";
    ctx.font = "10px 'SF Mono', 'JetBrains Mono', Menlo, monospace";
    const rangeTxt = this.rangeMeters >= 1000 ? `R=${(this.rangeMeters / 1000).toFixed(1)}km` : `R=${this.rangeMeters}m`;
    ctx.fillText(rangeTxt, cssW - 8, cssH - 10);

    // Plot peers (single blip per peer unless inspected -> expand per-device markers!)
    this.hitTargets = [];
    const now = Date.now();

    for (const peer of this.peers) {
      const peerTelems = peer.devices
        .map((d) => this.locations[d.device_id])
        .filter((t): t is LiveDeviceTelemetry => Boolean(t));

      if (peerTelems.length === 0) continue;

      const isInspected = this.inspectedUserId === peer.user_id;

      // When inspected, plot EACH device separately (e.g. kirito (iphone), kirito (mac))!
      // When not inspected, collapse to the single freshest/closest blip showing ONLY @callsign!
      const itemsToPlot = isInspected
        ? peerTelems
        : [
            peerTelems.slice().sort((a, b) => {
              const da = a.distance_m ?? Number.MAX_VALUE;
              const db = b.distance_m ?? Number.MAX_VALUE;
              return da - db;
            })[0],
          ];

      for (const telem of itemsToPlot) {
        const pt = this.project(telem);
        if (!pt) continue;
        const bx = cx + pt.x * radius;
        const by = cy - pt.y * radius;
        const ageSec = Math.max(0, Math.floor((now - telem.ts_ms) / 1000));
        const stale = ageSec > 120;

        // Blip dot
        ctx.beginPath();
        ctx.arc(bx, by, isInspected ? 5 : 4, 0, Math.PI * 2);
        ctx.fillStyle = isInspected ? warn : stale ? dim : fg;
        ctx.fill();

        if (isInspected) {
          ctx.beginPath();
          ctx.arc(bx, by, 9, 0, Math.PI * 2);
          ctx.strokeStyle = warn;
          ctx.lineWidth = 1;
          ctx.stroke();
        }

        // Blip label: hide device label until peer is clicked/inspected on radar!
        const label = isInspected
          ? `${peer.callsign} (${telem.device_label})`
          : `@${peer.callsign}`;

        ctx.font = "11px 'SF Mono', 'JetBrains Mono', Menlo, monospace";
        ctx.textAlign = "left";
        ctx.fillStyle = isInspected ? warn : fg;
        ctx.fillText(label, bx + 8, by - 4);

        this.hitTargets.push({
          userId: peer.user_id,
          deviceId: telem.device_id,
          label,
          cx: bx,
          cy: by,
        });
      }
    }

    if (!this.myLocation) {
      ctx.fillStyle = warn;
      ctx.textAlign = "center";
      ctx.font = "11px 'SF Mono', 'JetBrains Mono', Menlo, monospace";
      ctx.fillText("NO LOCAL GPS FIX — CLICK [GPS] OR RUN /simloc", cx, 16);
    }

    ctx.restore();
  }

  private project(telem: LiveDeviceTelemetry): { x: number; y: number } | null {
    if (!this.myLocation) return null;
    const dist = telem.distance_m ?? 0;
    const bearingDeg = telem.bearing_deg ?? 0;
    const ratio = Math.min(1.0, dist / Math.max(1, this.rangeMeters));
    const rad = (bearingDeg * Math.PI) / 180;
    return {
      x: ratio * Math.sin(rad),
      y: ratio * Math.cos(rad),
    };
  }
}
