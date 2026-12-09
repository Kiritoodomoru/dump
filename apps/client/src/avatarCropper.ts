/**
 * Interactive circular "Move and scale" profile photo cropper.
 * Mounted on document.body so background app state re-renders never interrupt drag/pinch gestures.
 */

function isSafeImageDataUrl(url: string): boolean {
  return /^data:image\/(png|jpeg|jpg|webp|gif);base64,[A-Za-z0-9+/=]+$/.test(url);
}

function readFileAsDataUrl(file: File): Promise<string> {
  return new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ""));
    reader.onerror = () => reject(new Error("Failed to read photo file"));
    reader.readAsDataURL(file);
  });
}

function loadImage(src: string): Promise<HTMLImageElement> {
  return new Promise<HTMLImageElement>((resolve, reject) => {
    const el = new Image();
    el.onload = () => resolve(el);
    el.onerror = () => reject(new Error("Invalid or unsupported image format"));
    el.src = src;
  });
}

/**
 * Opens the "Move and scale" circular cropper for the selected image file.
 * Resolves with a 128x128 compressed JPEG data URL on "Choose", or `null` on "Cancel".
 */
export async function openAvatarCropper(file: File): Promise<string | null> {
  const rawUrl = await readFileAsDataUrl(file);
  const img = await loadImage(rawUrl);
  const nw = img.naturalWidth || img.width;
  const nh = img.naturalHeight || img.height;
  if (!nw || !nh) {
    throw new Error("Image has zero dimensions");
  }

  return new Promise<string | null>((resolve, reject) => {
    const backdrop = document.createElement("div");
    backdrop.className = "avatar-crop-backdrop";
    backdrop.setAttribute("role", "dialog");
    backdrop.setAttribute("aria-modal", "true");
    backdrop.setAttribute("aria-label", "Move and scale");

    backdrop.innerHTML = `
      <div class="avatar-crop-modal">
        <div class="avatar-crop-header">Move and scale</div>
        <div class="avatar-crop-stage" id="avatar-crop-stage">
          <img class="avatar-crop-img" alt="Selected profile photo" draggable="false" />
          <div class="avatar-crop-mask">
            <div class="avatar-crop-circle"></div>
          </div>
        </div>
        <div class="avatar-crop-zoom">
          <button type="button" class="avatar-crop-zoom-btn" data-zoom-dir="-1" aria-label="Zoom out">−</button>
          <input type="range" class="avatar-crop-slider" min="0" max="1000" value="0" aria-label="Scale photo" />
          <button type="button" class="avatar-crop-zoom-btn" data-zoom-dir="1" aria-label="Zoom in">+</button>
        </div>
        <div class="avatar-crop-footer">
          <button type="button" class="avatar-crop-btn avatar-crop-cancel">Cancel</button>
          <button type="button" class="avatar-crop-btn avatar-crop-choose">Choose</button>
        </div>
      </div>
    `;

    document.body.appendChild(backdrop);

    const stage = backdrop.querySelector<HTMLElement>(".avatar-crop-stage")!;
    const imgEl = backdrop.querySelector<HTMLImageElement>(".avatar-crop-img")!;
    const circleEl = backdrop.querySelector<HTMLElement>(".avatar-crop-circle")!;
    const slider = backdrop.querySelector<HTMLInputElement>(".avatar-crop-slider")!;
    const cancelBtn = backdrop.querySelector<HTMLButtonElement>(".avatar-crop-cancel")!;
    const chooseBtn = backdrop.querySelector<HTMLButtonElement>(".avatar-crop-choose")!;
    const zoomBtns = backdrop.querySelectorAll<HTMLButtonElement>(".avatar-crop-zoom-btn");

    imgEl.src = rawUrl;
    imgEl.style.width = `${nw}px`;
    imgEl.style.height = `${nh}px`;

    let cropDiameter = 260;
    let minScale = 1;
    let maxScale = 4;
    let scale = 1;
    let tx = 0;
    let ty = 0;
    let initialized = false;

    const clamp = () => {
      scale = Math.max(minScale, Math.min(maxScale, scale));
      const radius = cropDiameter / 2;
      const maxTx = Math.max(0, (nw * scale) / 2 - radius);
      const maxTy = Math.max(0, (nh * scale) / 2 - radius);
      tx = Math.max(-maxTx, Math.min(maxTx, tx));
      ty = Math.max(-maxTy, Math.min(maxTy, ty));
    };

    const syncSlider = () => {
      if (maxScale <= minScale) {
        slider.value = "0";
        return;
      }
      const t = Math.log(scale / minScale) / Math.log(maxScale / minScale);
      slider.value = String(Math.round(Math.max(0, Math.min(1, t)) * 1000));
    };

    const applyTransform = () => {
      imgEl.style.transform = `translate(calc(-50% + ${tx}px), calc(-50% + ${ty}px)) scale(${scale})`;
      syncSlider();
    };

    const measure = () => {
      const rect = stage.getBoundingClientRect();
      const stageSide = Math.max(120, Math.min(rect.width || 320, rect.height || 320));
      const prevDiameter = cropDiameter;
      cropDiameter = Math.round(stageSide * 0.84);
      circleEl.style.width = `${cropDiameter}px`;
      circleEl.style.height = `${cropDiameter}px`;

      const prevMin = minScale;
      minScale = cropDiameter / Math.min(nw, nh);
      maxScale = Math.max(minScale * 5, minScale + 1);

      if (!initialized) {
        scale = minScale;
        tx = 0;
        ty = 0;
        initialized = true;
      } else if (prevMin > 0 && prevDiameter > 0) {
        const k = cropDiameter / prevDiameter;
        scale *= k;
        tx *= k;
        ty *= k;
      }
      clamp();
      applyTransform();
    };

    const zoomAround = (newScale: number, fx: number, fy: number) => {
      const clampedScale = Math.max(minScale, Math.min(maxScale, newScale));
      if (clampedScale === scale) return;
      const ratio = clampedScale / scale;
      tx = fx - (fx - tx) * ratio;
      ty = fy - (fy - ty) * ratio;
      scale = clampedScale;
      clamp();
      applyTransform();
    };

    // Active pointers for 1-finger drag and 2-finger pinch-to-zoom
    const pointers = new Map<number, { x: number; y: number }>();
    let pinchPrevDist = 0;
    let pinchPrevMid = { x: 0, y: 0 };

    const getPinchMetrics = () => {
      const pts = Array.from(pointers.values());
      const dx = pts[1].x - pts[0].x;
      const dy = pts[1].y - pts[0].y;
      return {
        dist: Math.hypot(dx, dy),
        mid: { x: (pts[0].x + pts[1].x) / 2, y: (pts[0].y + pts[1].y) / 2 },
      };
    };

    const onPointerDown = (ev: PointerEvent) => {
      ev.preventDefault();
      stage.setPointerCapture(ev.pointerId);
      pointers.set(ev.pointerId, { x: ev.clientX, y: ev.clientY });
      stage.classList.add("dragging");
      if (pointers.size === 2) {
        const m = getPinchMetrics();
        pinchPrevDist = m.dist;
        pinchPrevMid = m.mid;
      }
    };

    const onPointerMove = (ev: PointerEvent) => {
      const prev = pointers.get(ev.pointerId);
      if (!prev) return;
      ev.preventDefault();

      if (pointers.size === 1) {
        const dx = ev.clientX - prev.x;
        const dy = ev.clientY - prev.y;
        pointers.set(ev.pointerId, { x: ev.clientX, y: ev.clientY });
        tx += dx;
        ty += dy;
        clamp();
        applyTransform();
      } else if (pointers.size >= 2) {
        pointers.set(ev.pointerId, { x: ev.clientX, y: ev.clientY });
        const m = getPinchMetrics();
        if (pinchPrevDist > 0 && m.dist > 0) {
          const rect = stage.getBoundingClientRect();
          const cx = rect.left + rect.width / 2;
          const cy = rect.top + rect.height / 2;
          const fx = m.mid.x - cx;
          const fy = m.mid.y - cy;
          tx += m.mid.x - pinchPrevMid.x;
          ty += m.mid.y - pinchPrevMid.y;
          zoomAround(scale * (m.dist / pinchPrevDist), fx, fy);
        }
        pinchPrevDist = m.dist;
        pinchPrevMid = m.mid;
      }
    };

    const onPointerUp = (ev: PointerEvent) => {
      pointers.delete(ev.pointerId);
      if (pointers.size === 2) {
        const m = getPinchMetrics();
        pinchPrevDist = m.dist;
        pinchPrevMid = m.mid;
      } else if (pointers.size === 0) {
        stage.classList.remove("dragging");
      }
    };

    const onWheel = (ev: WheelEvent) => {
      ev.preventDefault();
      const rect = stage.getBoundingClientRect();
      const fx = ev.clientX - (rect.left + rect.width / 2);
      const fy = ev.clientY - (rect.top + rect.height / 2);
      const factor = Math.exp(-ev.deltaY * 0.0022);
      zoomAround(scale * factor, fx, fy);
    };

    const onSliderInput = () => {
      const t = Number(slider.value) / 1000;
      const targetScale = minScale * Math.pow(maxScale / minScale, t);
      zoomAround(targetScale, 0, 0);
    };

    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        cleanup();
        resolve(null);
      } else if (ev.key === "Enter") {
        ev.preventDefault();
        commit();
      }
    };

    const onResize = () => measure();

    const cleanup = () => {
      window.removeEventListener("resize", onResize);
      window.removeEventListener("keydown", onKeyDown);
      backdrop.remove();
    };

    const commit = () => {
      try {
        const radius = cropDiameter / 2;
        const sSize = cropDiameter / scale;
        const sx = nw / 2 + (-radius - tx) / scale;
        const sy = nh / 2 + (-radius - ty) / scale;

        const outSize = 128;
        const canvas = document.createElement("canvas");
        canvas.width = outSize;
        canvas.height = outSize;
        const ctx = canvas.getContext("2d");
        if (!ctx) {
          throw new Error("Canvas 2D unavailable");
        }
        ctx.imageSmoothingEnabled = true;
        ctx.imageSmoothingQuality = "high";
        ctx.drawImage(img, sx, sy, sSize, sSize, 0, 0, outSize, outSize);

        const out = canvas.toDataURL("image/jpeg", 0.82);
        if (!isSafeImageDataUrl(out) || out.length > 240_000) {
          throw new Error("Profile photo could not be compressed");
        }
        cleanup();
        resolve(out);
      } catch (err) {
        cleanup();
        reject(err);
      }
    };

    stage.addEventListener("pointerdown", onPointerDown);
    stage.addEventListener("pointermove", onPointerMove);
    stage.addEventListener("pointerup", onPointerUp);
    stage.addEventListener("pointercancel", onPointerUp);
    stage.addEventListener("wheel", onWheel, { passive: false });
    slider.addEventListener("input", onSliderInput);

    zoomBtns.forEach((btn) => {
      btn.addEventListener("click", () => {
        const dir = Number(btn.dataset.zoomDir ?? "0");
        zoomAround(scale * (dir > 0 ? 1.2 : 1 / 1.2), 0, 0);
      });
    });

    cancelBtn.addEventListener("click", () => {
      cleanup();
      resolve(null);
    });
    chooseBtn.addEventListener("click", () => commit());
    backdrop.addEventListener("click", (ev) => {
      if (ev.target === backdrop) {
        cleanup();
        resolve(null);
      }
    });

    window.addEventListener("resize", onResize);
    window.addEventListener("keydown", onKeyDown);

    // Measure after layout so getBoundingClientRect() has real dimensions.
    requestAnimationFrame(() => measure());
  });
}
