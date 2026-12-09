import type maplibregl from "maplibre-gl";

export type EdgeSide = "left" | "right";

export interface EdgeZoomConfig {
  /** Width in CSS px of the invisible left/right edge capture strips. */
  edgeWidth: number;
  /** Fraction of viewport height excluded at both top and bottom (0.125 = middle 75% active). */
  verticalMarginRatio: number;
  /** Minimum inward bulge depth in CSS px when dragging right along the screen bezel. */
  minBulgeWidth: number;
  /** Maximum inward bulge depth in CSS px when pulled slightly toward the center (hard cap). */
  maxBulgeWidth: number;
  /** Inward horizontal distance in CSS px from the active edge that reaches maxBulgeWidth. */
  inwardPullFullPx: number;
  /** Minimum vertical span in CSS px of the bell curve at minimum bulge depth. */
  minCurveHeight: number;
  /** Maximum vertical span in CSS px of the bell curve at full bulge depth. */
  curveHeight: number;
  /** Zoom sensitivity multiplier (1.0 maps ~68% viewport height across minZoom..maxZoom). */
  zoomSensitivity: number;
  /** Touch movement slop in CSS px before committing to vertical edge zoom vs horizontal gesture. */
  slopPx: number;
  /** Vertical drag distance in CSS px per scroll-wheel haptic tick (matches scroll speed). */
  hapticStepPx: number;
  /** Minimum interval in ms between consecutive scroll haptic ticks. */
  hapticMinIntervalMs: number;
  /** Solid true-black fill colour for the elastic edge curve. */
  bulgeColor: string;
  /** Spring stiffness for inward bulge depth animation. */
  depthStiffness: number;
  /** Spring damping for inward bulge depth animation. */
  depthDamping: number;
  /** Spring stiffness for vertical finger tracking. */
  yStiffness: number;
  /** Spring damping for vertical finger tracking. */
  yDamping: number;
}

export const DEFAULT_EDGE_ZOOM_CONFIG: EdgeZoomConfig = {
  edgeWidth: 32,
  verticalMarginRatio: 0.125,
  minBulgeWidth: 14,
  maxBulgeWidth: 40,
  inwardPullFullPx: 88,
  minCurveHeight: 160,
  curveHeight: 220,
  zoomSensitivity: 1.0,
  slopPx: 6,
  hapticStepPx: 14,
  hapticMinIntervalMs: 18,
  bulgeColor: "#000000",
  depthStiffness: 380,
  depthDamping: 32,
  yStiffness: 520,
  yDamping: 34,
};

type GestureState = "idle" | "pending" | "active";
type HapticKind = "engage" | "tick" | "limit";

const INTERACTIVE_SELECTOR =
  ".map-toolbar, .map-pin-card, .map-cluster, .map-cluster-sheet, .map-ping-toast, .map-pick-banner, .maplibregl-ctrl-group, .maplibregl-ctrl-attrib, button, input";

function triggerHaptic(kind: HapticKind) {
  try {
    const bridge = (
      window as unknown as {
        DumpAndroidHaptics?: { trigger(kind: string): void };
      }
    ).DumpAndroidHaptics;
    if (bridge?.trigger) {
      bridge.trigger(kind);
      return;
    }
  } catch {
    // Ignore native bridge errors and fall through to Web Vibration API.
  }

  try {
    if (typeof navigator !== "undefined" && typeof navigator.vibrate === "function") {
      if (kind === "tick") navigator.vibrate(5);
      else if (kind === "engage") navigator.vibrate(12);
      else navigator.vibrate(24);
    }
  } catch {
    // Ignore vibration errors on unsupported environments.
  }
}

function clamp(v: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, v));
}

/**
 * One-handed "Edge Zoom" map interaction for Android (inspired by Bump / Zenly).
 *
 * Captures vertical drags along the left/right screen edges (middle 75% vertically),
 * maps drag delta 1:1 to MapLibre's zoom level with the center coordinate locked,
 * triggers continuous speed-matched scroll haptics, and renders a pointer-transparent
 * true-black elastic cubic-Bézier teardrop whose size responds dynamically to inward pull.
 */
export class EdgeZoomController {
  private readonly container: HTMLElement;
  private readonly map: maplibregl.Map;
  private readonly config: EdgeZoomConfig;
  private readonly canvas: HTMLCanvasElement;
  private readonly ctx: CanvasRenderingContext2D | null;

  private enabled = false;
  private destroyed = false;

  // Gesture tracking
  private state: GestureState = "idle";
  private touchId: number | null = null;
  private activeEdge: EdgeSide = "right";
  private startX = 0;
  private startY = 0;
  private anchorY = 0;
  private startZoom = 0;
  private lockedCenter: maplibregl.LngLat | null = null;
  private disabledDragPan = false;
  private limitState: "none" | "min" | "max" = "none";
  private lastClientX = 0;
  private lastMoveY = 0;
  private lastMoveTime = 0;
  private hapticAccumPx = 0;
  private lastHapticTimeMs = 0;

  // Spring physics state
  private depth = 0;
  private depthVel = 0;
  private targetDepth = 0;
  private yPos = 0;
  private yVel = 0;
  private targetY = 0;
  private rafId: number | null = null;
  private lastFrameMs = 0;

  // Cached canvas size
  private cssW = 0;
  private cssH = 0;
  private dpr = 1;

  constructor(
    container: HTMLElement,
    map: maplibregl.Map,
    config: Partial<EdgeZoomConfig> = {}
  ) {
    this.container = container;
    this.map = map;
    this.config = { ...DEFAULT_EDGE_ZOOM_CONFIG, ...config };

    this.canvas = document.createElement("canvas");
    this.canvas.className = "map-edge-zoom-canvas";
    this.canvas.setAttribute("aria-hidden", "true");
    this.ctx = this.canvas.getContext("2d");
    this.container.appendChild(this.canvas);

    this.container.addEventListener("touchstart", this.onTouchStart, {
      passive: true,
      capture: true,
    });
    this.container.addEventListener("touchmove", this.onTouchMove, {
      passive: false,
      capture: true,
    });
    this.container.addEventListener("touchend", this.onTouchEnd, {
      passive: true,
      capture: true,
    });
    this.container.addEventListener("touchcancel", this.onTouchEnd, {
      passive: true,
      capture: true,
    });
  }

  setEnabled(enabled: boolean) {
    if (this.destroyed) return;
    this.enabled = enabled;
    this.canvas.style.display = enabled ? "" : "none";
    if (!enabled) {
      this.cancelGesture(true);
    }
  }

  destroy() {
    if (this.destroyed) return;
    this.destroyed = true;
    this.cancelGesture(true);
    if (this.rafId !== null) {
      cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
    this.container.removeEventListener("touchstart", this.onTouchStart, {
      capture: true,
    });
    this.container.removeEventListener("touchmove", this.onTouchMove, {
      capture: true,
    });
    this.container.removeEventListener("touchend", this.onTouchEnd, {
      capture: true,
    });
    this.container.removeEventListener("touchcancel", this.onTouchEnd, {
      capture: true,
    });
    this.canvas.remove();
  }

  private findTouch(list: TouchList, id: number): Touch | null {
    for (let i = 0; i < list.length; i++) {
      if (list[i].identifier === id) return list[i];
    }
    return null;
  }

  private computeDynamicTargetDepth(
    clientX: number,
    rect: DOMRect,
    speedPxPerMs: number
  ): number {
    const inwardPx =
      this.activeEdge === "left"
        ? Math.max(0, clientX - rect.left)
        : Math.max(0, rect.right - clientX);

    const span = Math.max(1, this.config.inwardPullFullPx - 10);
    const rawPull = clamp((inwardPx - 10) / span, 0, 1);
    // Ease-out response so pulling slightly toward the center visibly expands the teardrop.
    const pull = 1 - (1 - rawPull) * (1 - rawPull);

    // Subtle alive swell when scrubbing along the edge, without ever exceeding maxBulgeWidth.
    const speedBreath = clamp(speedPxPerMs * 3.5, 0, 5) * (1 - pull * 0.85);
    const baseDepth =
      this.config.minBulgeWidth +
      pull * (this.config.maxBulgeWidth - this.config.minBulgeWidth);

    return clamp(
      baseDepth + speedBreath,
      this.config.minBulgeWidth,
      this.config.maxBulgeWidth
    );
  }

  private onTouchStart = (ev: TouchEvent) => {
    if (!this.enabled || this.destroyed) return;

    // Multi-touch (pinch-to-zoom) always wins; cancel any pending/active edge zoom.
    if (ev.touches.length !== 1) {
      if (this.state !== "idle") this.cancelGesture(false);
      return;
    }

    const target = ev.target as HTMLElement | null;
    if (target?.closest(INTERACTIVE_SELECTOR)) return;

    const touch = ev.touches[0];
    const rect = this.container.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;

    const localX = touch.clientX - rect.left;
    const localY = touch.clientY - rect.top;

    const topBound = rect.height * this.config.verticalMarginRatio;
    const bottomBound = rect.height * (1 - this.config.verticalMarginRatio);
    if (localY < topBound || localY > bottomBound) return;

    let edge: EdgeSide | null = null;
    if (localX <= this.config.edgeWidth) {
      edge = "left";
    } else if (localX >= rect.width - this.config.edgeWidth) {
      edge = "right";
    }
    if (!edge) return;

    this.state = "pending";
    this.touchId = touch.identifier;
    this.activeEdge = edge;
    this.startX = touch.clientX;
    this.startY = touch.clientY;
    this.anchorY = touch.clientY;
    this.lastMoveY = touch.clientY;
    this.lastMoveTime = performance.now();
    this.hapticAccumPx = 0;
    this.limitState = "none";
  };

  private onTouchMove = (ev: TouchEvent) => {
    if (!this.enabled || this.destroyed || this.state === "idle" || this.touchId === null) {
      return;
    }

    if (ev.touches.length !== 1) {
      this.cancelGesture(false);
      return;
    }

    const touch = this.findTouch(ev.touches, this.touchId);
    if (!touch) return;

    const rect = this.container.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;

    const localY = clamp(touch.clientY - rect.top, 20, rect.height - 20);
    const now = performance.now();

    if (this.state === "pending") {
      const dx = touch.clientX - this.startX;
      const dy = touch.clientY - this.startY;
      const dist = Math.hypot(dx, dy);
      if (dist < this.config.slopPx) return;

      // Only engage if the gesture is primarily vertical; yield horizontal drags
      // to Android system edge-back gestures and normal map panning.
      if (Math.abs(dy) <= Math.abs(dx)) {
        this.state = "idle";
        this.touchId = null;
        return;
      }

      // Engage Edge Zoom!
      this.state = "active";
      this.anchorY = touch.clientY;
      this.lastClientX = touch.clientX;
      this.lastMoveY = touch.clientY;
      this.lastMoveTime = now;
      this.hapticAccumPx = 0;
      this.lastHapticTimeMs = now;
      this.map.stop();
      this.startZoom = this.map.getZoom();
      this.lockedCenter = this.map.getCenter();
      this.limitState = "none";

      if (this.map.dragPan.isEnabled()) {
        this.map.dragPan.disable();
        this.disabledDragPan = true;
      }

      // Start the bulge emerging directly from the thumb's vertical position.
      if (this.depth < 1) {
        this.yPos = localY;
        this.yVel = 0;
      }
      this.targetY = localY;
      this.targetDepth = this.computeDynamicTargetDepth(touch.clientX, rect, 0);

      ev.preventDefault();
      ev.stopPropagation();

      triggerHaptic("engage");
      this.ensureLoop();
      return;
    }

    // Active Edge Zoom scrubbing
    ev.preventDefault();
    ev.stopPropagation();

    const stepAbsY = Math.abs(touch.clientY - this.lastMoveY);
    const dtMove = Math.max(1, now - this.lastMoveTime);
    const speedPxPerMs = stepAbsY / dtMove;
    this.lastClientX = touch.clientX;
    this.lastMoveY = touch.clientY;
    this.lastMoveTime = now;

    this.targetDepth = this.computeDynamicTargetDepth(touch.clientX, rect, speedPxPerMs);
    this.targetY = localY;

    const minZoom = this.map.getMinZoom();
    const maxZoom = this.map.getMaxZoom();
    const zoomSpan = Math.max(1, maxZoom - minZoom);
    const effectiveHeight = Math.max(180, rect.height * 0.68);
    const deltaY = touch.clientY - this.anchorY;

    // Swipe UP (deltaY < 0) -> zoom IN; swipe DOWN (deltaY > 0) -> zoom OUT.
    const rawZoom =
      this.startZoom + (-deltaY / effectiveHeight) * zoomSpan * this.config.zoomSensitivity;
    const nextZoom = clamp(rawZoom, minZoom, maxZoom);

    let atBoundary = false;
    if (rawZoom <= minZoom) {
      atBoundary = true;
      if (this.limitState !== "min") {
        this.limitState = "min";
        this.hapticAccumPx = 0;
        this.lastHapticTimeMs = now;
        triggerHaptic("limit");
      }
      // Re-anchor at boundary so reversing thumb direction responds immediately with zero dead zone.
      this.startZoom = minZoom;
      this.anchorY = touch.clientY;
    } else if (rawZoom >= maxZoom) {
      atBoundary = true;
      if (this.limitState !== "max") {
        this.limitState = "max";
        this.hapticAccumPx = 0;
        this.lastHapticTimeMs = now;
        triggerHaptic("limit");
      }
      this.startZoom = maxZoom;
      this.anchorY = touch.clientY;
    } else {
      this.limitState = "none";
    }

    // Speed-matched continuous scroll haptic ticks (like physical scroll detents)
    if (!atBoundary && stepAbsY > 0) {
      this.hapticAccumPx += stepAbsY;
      if (
        this.hapticAccumPx >= this.config.hapticStepPx &&
        now - this.lastHapticTimeMs >= this.config.hapticMinIntervalMs
      ) {
        this.hapticAccumPx = this.hapticAccumPx % this.config.hapticStepPx;
        this.lastHapticTimeMs = now;
        triggerHaptic("tick");
      }
    }

    if (this.lockedCenter) {
      this.map.jumpTo({
        center: this.lockedCenter,
        zoom: nextZoom,
      });
    }

    this.ensureLoop();
  };

  private onTouchEnd = (ev: TouchEvent) => {
    if (this.state === "idle" || this.touchId === null) return;
    const endedTracked = this.findTouch(ev.changedTouches, this.touchId) !== null;
    if (endedTracked || ev.touches.length === 0) {
      this.cancelGesture(false);
    }
  };

  private cancelGesture(immediateVisualReset: boolean) {
    if (this.disabledDragPan) {
      this.map.dragPan.enable();
      this.disabledDragPan = false;
    }
    this.state = "idle";
    this.touchId = null;
    this.lockedCenter = null;
    this.limitState = "none";
    this.hapticAccumPx = 0;
    this.targetDepth = 0;

    if (immediateVisualReset) {
      this.depth = 0;
      this.depthVel = 0;
      this.yVel = 0;
      this.clearCanvas();
    } else if (this.depth > 0.25 || Math.abs(this.depthVel) > 0.5) {
      this.ensureLoop();
    }
  }

  private ensureLoop() {
    if (this.rafId !== null || this.destroyed) return;
    this.lastFrameMs = performance.now();
    this.rafId = requestAnimationFrame(this.tick);
  }

  private tick = (nowMs: number) => {
    this.rafId = null;
    if (this.destroyed) return;

    const dt = Math.min(0.032, Math.max(0.001, (nowMs - this.lastFrameMs) / 1000));
    this.lastFrameMs = nowMs;

    // When the finger pauses mid-drag, relax velocity breath back to the finger's static inward-pull depth
    if (this.state === "active" && nowMs - this.lastMoveTime > 90) {
      const rect = this.container.getBoundingClientRect();
      if (rect.width > 0) {
        const staticDepth = this.computeDynamicTargetDepth(this.lastClientX, rect, 0);
        if (this.targetDepth > staticDepth) {
          this.targetDepth = Math.max(staticDepth, this.targetDepth - 24 * dt);
        }
      }
    }

    // Damped harmonic spring for bulge depth (strictly capped at maxBulgeWidth)
    const depthForce =
      this.config.depthStiffness * (this.targetDepth - this.depth) -
      this.config.depthDamping * this.depthVel;
    this.depthVel += depthForce * dt;
    this.depth += this.depthVel * dt;
    if (this.depth < 0) {
      this.depth = 0;
      if (this.depthVel < 0) this.depthVel = 0;
    } else if (this.depth > this.config.maxBulgeWidth) {
      this.depth = this.config.maxBulgeWidth;
      if (this.depthVel > 0) this.depthVel = 0;
    }

    // Damped harmonic spring for vertical finger position
    const yForce =
      this.config.yStiffness * (this.targetY - this.yPos) -
      this.config.yDamping * this.yVel;
    this.yVel += yForce * dt;
    this.yPos += this.yVel * dt;

    this.draw();

    const depthSettled =
      Math.abs(this.targetDepth - this.depth) < 0.2 && Math.abs(this.depthVel) < 0.5;
    const ySettled =
      Math.abs(this.targetY - this.yPos) < 0.2 && Math.abs(this.yVel) < 0.5;

    if (this.state === "active" || !depthSettled || (this.depth > 0.2 && !ySettled)) {
      this.rafId = requestAnimationFrame(this.tick);
    } else {
      this.depth = clamp(this.targetDepth, 0, this.config.maxBulgeWidth);
      this.depthVel = 0;
      this.yVel = 0;
      if (this.depth <= 0.2) {
        this.clearCanvas();
      } else {
        this.draw();
      }
    }
  };

  private syncCanvasSize(): boolean {
    const w = this.container.clientWidth;
    const h = this.container.clientHeight;
    if (w <= 0 || h <= 0) return false;
    const dpr = Math.min(window.devicePixelRatio || 1, 3);
    if (w !== this.cssW || h !== this.cssH || dpr !== this.dpr) {
      this.cssW = w;
      this.cssH = h;
      this.dpr = dpr;
      this.canvas.width = Math.round(w * dpr);
      this.canvas.height = Math.round(h * dpr);
    }
    return true;
  }

  private clearCanvas() {
    if (!this.ctx) return;
    this.ctx.setTransform(1, 0, 0, 1, 0, 0);
    this.ctx.clearRect(0, 0, this.canvas.width, this.canvas.height);
  }

  private draw() {
    if (!this.ctx || !this.syncCanvasSize()) return;
    const ctx = this.ctx;
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.clearRect(0, 0, this.cssW, this.cssH);

    if (this.depth < 0.35) return;

    const isLeft = this.activeEdge === "left";
    const edgeX = isLeft ? 0 : this.cssW;
    const dir = isLeft ? 1 : -1;
    const clampedDepth = Math.min(this.depth, this.config.maxBulgeWidth);
    const peakX = edgeX + dir * clampedDepth;

    // Scale vertical span smoothly with current depth so smaller drops look compact & organic
    const depthRatio = clamp(clampedDepth / this.config.maxBulgeWidth, 0, 1);
    const activeCurveHeight =
      this.config.minCurveHeight +
      (this.config.curveHeight - this.config.minCurveHeight) * depthRatio;
    const halfH = activeCurveHeight * 0.5;

    // Subtle liquid drag skew trailing slightly behind vertical thumb motion
    const dragSkew = clamp(this.yVel * 0.01, -12, 12);
    const cy = this.yPos;
    const topY = cy - halfH - dragSkew * 0.35;
    const bottomY = cy + halfH - dragSkew * 0.35;
    const peakY = cy + dragSkew * 0.2;

    // Two symmetrical cubic Bézier curves forming a true-black Gaussian teardrop
    // anchored seamlessly to the active screen bezel (no outline).
    ctx.beginPath();
    ctx.moveTo(edgeX, topY);
    ctx.bezierCurveTo(
      edgeX,
      topY + halfH * 0.55,
      peakX,
      peakY - halfH * 0.35,
      peakX,
      peakY
    );
    ctx.bezierCurveTo(
      peakX,
      peakY + halfH * 0.35,
      edgeX,
      bottomY - halfH * 0.55,
      edgeX,
      bottomY
    );
    ctx.closePath();

    ctx.fillStyle = this.config.bulgeColor;
    ctx.fill();
  }
}
