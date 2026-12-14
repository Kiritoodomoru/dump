import "maplibre-gl/dist/maplibre-gl.css";
import "./style.css";
import { isPermissionGranted, requestPermission } from "@tauri-apps/plugin-notification";
import { dumpApi } from "./api";
import {
  MapView,
  defaultColorFor,
  distinctDefaultColorFor,
  validHex,
  type MapPerson,
  type MapPingInput,
} from "./map";
import { avatarInitials, contrastInkForHex } from "./cluster";
import { openAvatarCropper } from "./avatarCropper";
import { CallManager } from "./call";
import type {
  ClientSnapshot,
  GroupSummary,
  LocationPrecision,
  PeerSummary,
  PingEvent,
  SystemLogLine,
  UpdateAvailableInfo,
} from "./types";

const BANNER = String.raw`
 ██████╗ ██╗   ██╗███╗   ███╗██████╗ 
 ██╔══██╗██║   ██║████╗ ████║██╔══██╗
 ██║  ██║██║   ██║██╔████╔██║██████╔╝
 ██║  ██║██║   ██║██║╚██╔╝██║██╔═══╝ 
 ██████╔╝╚██████╔╝██║ ╚═╝ ██║██║     
 ╚═════╝  ╚═════╝ ╚═╝     ╚═╝╚═╝     
`;

const THEMES = ["phosphor", "amber", "cyan", "mono"] as const;
const THEME_STORAGE_KEY = "dump_theme";
const DEFAULT_RELAY_URL = "https://lil-mac.tail9795d9.ts.net";

class DumpApp {
  private root: HTMLElement;
  private snapshot: ClientSnapshot | null = null;
  private selectedChannel: { kind: "peer" | "group"; id: string } | null = null;
  private showProfile = true;
  private showMap = false;
  private mapView: MapView | null = null;
  private callManager: CallManager;
  private activePeerPings = new Map<string, MapPingInput>();
  private mapPingAlertUntil = 0;
  private showChatDevices = false;
  private showGroupCreate = false;
  private pendingDeleteDeviceId: string | null = null;
  private mobileTab: "peers" | "chat" | "info" | "map" = "chat";
  private gateMode: "onboarding" | "link" = "onboarding";
  private showCustomServer = false;
  private gateError = "";
  private gateBusy = false;
  private themeIdx = 0;
  private addressCache = new Map<string, string>();
  private pendingGeocode = new Set<string>();
  private stickToBottom = true;
  private savedScrollTop = 0;
  private lastChannelKey = "";
  private lastLayoutSig = "";

  private systemLogs: SystemLogLine[] = [];
  private commandHistory: string[] = [];
  private historyIdx = -1;
  private gpsWatchId: number | null = null;
  private desktopGpsTimerId: number | null = null;
  private androidGpsActive = false;
  private simTimerId: number | null = null;
  private simCoords: { lat: number; lon: number } | null = null;
  private simRestoredOnBoot = false;
  private autoColorAssigned = false;

  private availableUpdate: UpdateAvailableInfo | null = null;
  private updateDismissed = false;
  private dismissedUpdateVersion: string | null = null;
  private updateInProgress = false;
  private updateStatusText = "";

  private pendingImageDataUrl: string | null = null;
  private pendingImageLabel = "";
  private lightboxSrc: string | null = null;
  private appVersion = "1.9.9";
  private showUserModal = false;
  private userModalLinkCode: string | null = null;
  private userModalLinkCopied = false;
  private userModalLinkBusy = false;
  private userModalError = "";
  private friendModal:
    | { kind: "request"; code: string; copied: boolean }
    | { kind: "add"; value: string; error: string; busy: boolean }
    | null = null;
  private contextMenu: {
    kind: "peer" | "group";
    id: string;
    label: string;
    x: number;
    y: number;
    confirmAction?: "delete" | "remove";
  } | null = null;
  private suppressRowClickUntil = 0;

  constructor(root: HTMLElement) {
    this.root = root;
    this.restoreTheme();
    this.callManager = new CallManager({
      getPeerInfo: (userId, fallbackCallsign) => this.resolveCallPeerInfo(userId, fallbackCallsign),
      getPeerById: (userId) => this.snapshot?.peers.find((p) => p.user_id === userId),
      isConnected: () => Boolean(this.snapshot?.connected),
      onLog: (kind, text) => {
        this.pushLog(kind, text);
        this.render();
      },
    });
  }

  private syncNativeThemeIcon(theme: string) {
    try {
      (
        window as unknown as {
          DumpAndroidTheme?: { setTheme(t: string): void };
        }
      ).DumpAndroidTheme?.setTheme(theme);
    } catch {
      // ignore
    }
    void dumpApi.setAppIconTheme(theme).catch(() => {});
  }

  private restoreTheme() {
    try {
      const saved = localStorage.getItem(THEME_STORAGE_KEY);
      const idx = saved ? THEMES.indexOf(saved as (typeof THEMES)[number]) : -1;
      if (idx >= 0) {
        this.themeIdx = idx;
        document.documentElement.setAttribute("data-theme", THEMES[idx]);
        this.syncNativeThemeIcon(THEMES[idx]);
      }
    } catch {
      // Ignore storage errors.
    }
  }

  private resolveCallPeerInfo(userId: string, fallbackCallsign?: string) {
    const snap = this.snapshot;
    const peer = snap?.peers.find((p) => p.user_id === userId);
    const callsign = peer?.callsign ?? fallbackCallsign ?? "peer";
    let avatarUrl: string | null = null;
    let color = defaultColorFor(userId);
    if (snap) {
      let bestTs = -1;
      for (const loc of Object.values(snap.locations)) {
        if (loc.user_id === userId && loc.ts_ms >= bestTs) {
          bestTs = loc.ts_ms;
          if (loc.avatar_data_url && isSafeImageDataUrl(loc.avatar_data_url)) {
            avatarUrl = loc.avatar_data_url;
          }
          const hex = validHex(loc.color);
          if (hex) color = hex;
        }
      }
    }
    return { userId, callsign, avatarUrl, color };
  }

  private applyAccountTheme(themeName: string) {
    const idx = THEMES.indexOf(themeName.toLowerCase() as (typeof THEMES)[number]);
    if (idx < 0) return;
    const theme = THEMES[idx];
    const changed =
      this.themeIdx !== idx || document.documentElement.getAttribute("data-theme") !== theme;
    this.themeIdx = idx;
    document.documentElement.setAttribute("data-theme", theme);
    try {
      localStorage.setItem(THEME_STORAGE_KEY, theme);
    } catch {
      // Ignore storage errors.
    }
    if (changed) {
      this.mapView?.applyTheme();
    }
    this.syncNativeThemeIcon(theme);
  }

  private setTheme(idx: number) {
    const normalized = ((idx % THEMES.length) + THEMES.length) % THEMES.length;
    this.themeIdx = normalized;
    const theme = THEMES[normalized];
    document.documentElement.setAttribute("data-theme", theme);
    try {
      localStorage.setItem(THEME_STORAGE_KEY, theme);
    } catch {
      // Ignore storage errors.
    }
    this.mapView?.applyTheme();
    this.syncNativeThemeIcon(theme);
    if (this.snapshot?.session) {
      void dumpApi.setTheme(theme).catch((err) => {
        this.pushLog("err", `Failed to sync theme to account: ${String(err)}`);
      });
    }
  }

  private async ensureNotificationPermission() {
    try {
      const granted = await isPermissionGranted();
      if (!granted) {
        await requestPermission();
      }
    } catch {
      // Ignore when running outside Tauri runtime.
    }
  }

  public async init() {
    const ver = await dumpApi.getAppVersion().catch(() => "1.9.9");
    this.appVersion = ver;
    this.pushLog("info", `DUMP v${ver} initialized. Type /help for terminal commands.`);
    void this.ensureNotificationPermission();
    await dumpApi.onState((snap) => {
      this.applySnapshot(snap);
    });
    await dumpApi.onPing((ev) => {
      this.handlePing(ev);
    });
    await dumpApi.onCallSignal((ev) => {
      void this.callManager.handleSignal(ev);
    });
    await dumpApi.onChat((msg) => {
      if (this.snapshot?.session && msg.sender_user_id !== this.snapshot.session.user_id) {
        if (!this.selectedChannel) {
          this.selectedChannel = { kind: "peer", id: msg.sender_user_id };
        }
      }
    });
    await dumpApi.onGroupChat((msg) => {
      if (!this.selectedChannel) {
        this.selectedChannel = { kind: "group", id: msg.group_id };
      }
    });
    await dumpApi.onError((err) => {
      if (err.code === "ERR_DEVICE_REVOKED") {
        void this.callManager.hangup("revoked");
        this.stopAllLocationLoops();
        this.selectedChannel = null;
        this.pendingDeleteDeviceId = null;
        this.gateError = err.message;
      }
      this.pushLog("err", `[RELAY ${err.code}] ${err.message}`);
      this.render();
    });
    await dumpApi.onSystemNotice((notice) => {
      this.pushLog(notice.kind, notice.text);
      if (
        this.showMap &&
        this.mapView &&
        (notice.text.includes("SIMULATED location") || notice.text.includes("REAL GPS location"))
      ) {
        this.mapView.notify(notice.text.toUpperCase());
      }
      this.render();
    });
    window.addEventListener("keydown", (ev) => {
      if (
        ev.key === "Escape" &&
        (this.contextMenu || this.lightboxSrc || this.friendModal || this.showUserModal)
      ) {
        this.contextMenu = null;
        this.lightboxSrc = null;
        this.showUserModal = false;
        this.pendingDeleteDeviceId = null;
        if (this.friendModal && !(this.friendModal.kind === "add" && this.friendModal.busy)) {
          this.friendModal = null;
        }
        this.render();
      }
    });
    window.addEventListener("scroll", () => this.resetHorizontalScroll(), { passive: true });
    window.visualViewport?.addEventListener("scroll", () => this.resetHorizontalScroll());
    window.visualViewport?.addEventListener("resize", () => this.resetHorizontalScroll());
    await dumpApi.onUpdateProgress((prog) => {
      if (prog.stage === "installing") {
        this.updateStatusText = "Installing update...";
      } else if (prog.percent !== null) {
        this.updateStatusText = `Downloading v${this.availableUpdate?.version ?? ""}... ${prog.percent}%`;
      } else {
        this.updateStatusText = `Downloading... ${(prog.downloaded / (1024 * 1024)).toFixed(1)} MB`;
      }
      this.render();
    });
    await dumpApi.onUpdateCheckRequested((info) => {
      this.pushLog(
        "warn",
        `New Dump update v${info.version} pushed by server${info.notes ? `: ${info.notes}` : "!"}`
      );
      void this.checkUpdates(true);
    });
    await dumpApi.onUpdateTriggered(async (ev) => {
      if (this.updateInProgress) return;
      this.pushLog(
        "warn",
        `Update to v${ev.version} accepted on (${ev.triggered_by_device_label}) — proceeding update on this device...`
      );
      if (!this.availableUpdate || this.availableUpdate.version !== ev.version) {
        await this.checkUpdates(true);
      }
      if (this.availableUpdate) {
        await this.triggerInstallUpdate(true);
      } else {
        this.render();
      }
    });

    try {
      const snap = await dumpApi.getSnapshot();
      this.applySnapshot(snap);
    } catch (e) {
      this.gateError = `Unable to reach Dump Rust engine: ${String(e)}`;
      this.render();
    }

    this.restoreAndroidBackgroundGps();
    this.setupAndroidNotificationBridges();

    window.setTimeout(() => void this.checkUpdates(true), 3000);
    window.setInterval(() => void this.checkUpdates(true), 30 * 60 * 1000);
  }

  private applySnapshot(snap: ClientSnapshot) {
    const prevLoggedIn = Boolean(this.snapshot?.session);
    this.snapshot = snap;
    if (snap.theme) {
      this.applyAccountTheme(snap.theme);
    }
    const groups = snap.groups ?? [];
    if (this.selectedChannel) {
      const stillValid =
        this.selectedChannel.kind === "peer"
          ? snap.peers.some((p) => p.user_id === this.selectedChannel!.id)
          : groups.some((g) => g.group_id === this.selectedChannel!.id);
      if (!stillValid) {
        this.selectedChannel = null;
      }
    }
    if (!this.selectedChannel) {
      if (snap.peers.length > 0) {
        this.selectedChannel = { kind: "peer", id: snap.peers[0].user_id };
      } else if (groups.length > 0) {
        this.selectedChannel = { kind: "group", id: groups[0].group_id };
      }
    }
    if (!prevLoggedIn && snap.session) {
      this.pushLog(
        "ok",
        `Authenticated as @${snap.session.callsign} (${snap.session.device_label}) // FP ${snap.session.fingerprint}`
      );
      this.pushLog(
        "info",
        this.isSimAllowed()
          ? "Zero-search mode active. Use /invite, /pair, /link, /redeem <code>, /map, or /simloc."
          : "Zero-search mode active. Use /invite, /pair, /link, /redeem <code>, or /map."
      );
      // Automatically keep Android connected in background for live GPS, chats, and incoming calls
      const androidLoc = this.getAndroidLocationBridge();
      if (androidLoc) {
        this.bindAndroidLocationCallbacks(false);
        const autoGps = snap.precision !== "ghost";
        androidLoc.ensureBackgroundService?.(autoGps);
        if (autoGps) {
          this.androidGpsActive = true;
        }
      }
    }
    // Restore saved simulated location automatically on app reopen (Mac/Windows)
    if (!this.simRestoredOnBoot && snap.session) {
      this.simRestoredOnBoot = true;
      if (snap.my_location?.simulated && this.isSimAllowed() && this.simTimerId === null) {
        this.simCoords = { lat: snap.my_location.lat, lon: snap.my_location.lon };
        this.simTimerId = window.setInterval(() => {
          if (!this.simCoords) return;
          void dumpApi.publishLocation(
            this.simCoords.lat,
            this.simCoords.lon,
            6.0,
            null,
            0,
            true
          );
        }, 5000);
      }
    }
    // If the user hasn't chosen a colour yet, assign & persist a vivid colour distinct from other peers
    if (!this.autoColorAssigned && snap.session && !validHex(snap.my_color)) {
      this.autoColorAssigned = true;
      const chosen = this.myMapColor();
      void dumpApi.setMyColor(chosen).catch(() => {});
    }
    this.render();
  }

  private pushLog(kind: SystemLogLine["kind"], text: string) {
    this.systemLogs.push({
      id: `${Date.now()}-${Math.random()}`,
      ts_ms: Date.now(),
      kind,
      text,
    });
    if (this.systemLogs.length > 200) {
      this.systemLogs.shift();
    }
  }

  private render() {
    if (!this.snapshot?.session) {
      this.renderGate();
      return;
    }
    this.renderShell();
  }

  private renderGate() {
    const defaultLabel = detectDefaultDeviceLabel();
    const rawSaved = localStorage.getItem("dump_last_server_url");
    const savedServer =
      rawSaved && !rawSaved.startsWith("http://127.0.0.1") ? rawSaved : DEFAULT_RELAY_URL;
    this.root.innerHTML = `
      ${this.buildUpdateBannerHtml()}
      <div class="gate-wrap">
        <div class="gate-card">
          <pre class="ascii-banner">${BANNER}</pre>
          <div class="gate-sub">
            ZERO-SEARCH E2EE TERMINAL // REDEEM CODE REQUIRED TO ACCESS
          </div>
          <div class="gate-tabs">
            <button id="tab-onboard" class="${this.gateMode === "onboarding" ? "active" : ""}">
              NEW ACCOUNT (ROOT / INV)
            </button>
            <button id="tab-link" class="${this.gateMode === "link" ? "active" : ""}">
              LINK DEVICE (LINK CODE)
            </button>
          </div>
          <form id="gate-form">
            ${
              this.showCustomServer
                ? `<div class="field">
                    <label>Server Endpoint (optional override)</label>
                    <input id="f-server" type="text" value="${escapeHtml(savedServer)}" placeholder="${DEFAULT_RELAY_URL}" required />
                  </div>`
                : `<input id="f-server" type="hidden" value="${escapeHtml(savedServer)}" />`
            }
            <div class="field">
              <label>${this.gateMode === "onboarding" ? "Redeem Code (ROOT-... or INV-...)" : "Device Link Code (LINK-...)"}</label>
              <input id="f-code" type="text" placeholder="${this.gateMode === "onboarding" ? "INV-XXXX-XXXX-XXXX-XXXX" : "LINK-XXXX-XXXX-XXXX-XXXX"}" required autocomplete="off" />
            </div>
            ${
              this.gateMode === "onboarding"
                ? `<div class="field">
                    <label>Name (lowercase only, visible only to linked peers)</label>
                    <input id="f-callsign" type="text" placeholder="lowercase name" maxlength="24" autocapitalize="none" required autocomplete="off" />
                  </div>`
                : ""
            }
            <div class="field">
              <label>This Device Label (shown in profile & in chat)</label>
              <input id="f-label" type="text" value="${escapeHtml(defaultLabel)}" placeholder="mac / iphone / windows / android" maxlength="24" required autocomplete="off" />
            </div>
            <button class="gate-submit" type="submit" ${this.gateBusy ? "disabled" : ""}>
              ${this.gateBusy ? "AUTHENTICATING & GENERATING E2EE KEYS..." : "REDEEM & INITIALIZE TERMINAL"}
            </button>
            <div style="margin-top:10px;text-align:right;">
              <button type="button" id="toggle-server" style="font-size:11px;color:var(--fg-dim);border:none;padding:2px 0;">
                ${this.showCustomServer ? "Hide server settings" : "Custom server…"}
              </button>
            </div>
            ${this.gateError ? `<div class="gate-error">${escapeHtml(this.gateError)}</div>` : ""}
          </form>
        </div>
      </div>
    `;

    this.root.querySelector("#tab-onboard")?.addEventListener("click", () => {
      this.gateMode = "onboarding";
      this.gateError = "";
      this.renderGate();
    });
    this.bindUpdateBannerEvents();
    this.root.querySelector("#tab-link")?.addEventListener("click", () => {
      this.gateMode = "link";
      this.gateError = "";
      this.renderGate();
    });
    this.root.querySelector("#toggle-server")?.addEventListener("click", () => {
      this.showCustomServer = !this.showCustomServer;
      this.renderGate();
    });

    this.root.querySelector("#gate-form")?.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      if (this.gateBusy) return;
      const server =
        (this.root.querySelector("#f-server") as HTMLInputElement | null)?.value.trim() ||
        DEFAULT_RELAY_URL;
      const code = (this.root.querySelector("#f-code") as HTMLInputElement).value.trim();
      const label = (this.root.querySelector("#f-label") as HTMLInputElement).value.trim();
      const callsignInput = this.root.querySelector("#f-callsign") as HTMLInputElement | null;
      const callsignVal = callsignInput?.value.trim() ?? "";
      if (this.gateMode === "onboarding" && /[A-Z]/.test(callsignVal)) {
        this.gateError = "Username cannot contain capital letters.";
        this.renderGate();
        return;
      }
      if (server !== DEFAULT_RELAY_URL) {
        localStorage.setItem("dump_last_server_url", server);
      } else {
        localStorage.removeItem("dump_last_server_url");
      }

      this.gateBusy = true;
      this.gateError = "";
      this.renderGate();

      try {
        const snap =
          this.gateMode === "onboarding"
            ? await dumpApi.redeemOnboarding(server, code, callsignVal, label)
            : await dumpApi.redeemLink(server, code, label);
        this.gateBusy = false;
        this.applySnapshot(snap);
      } catch (err) {
        this.gateBusy = false;
        this.gateError = String(err);
        this.renderGate();
      }
    });
  }

  private renderShell() {
    const snap = this.snapshot!;
    const session = snap.session!;
    const groups = snap.groups ?? [];
    const selectedPeer =
      this.selectedChannel?.kind === "peer"
        ? snap.peers.find((p) => p.user_id === this.selectedChannel!.id) ?? null
        : null;
    const selectedGroup: GroupSummary | null =
      this.selectedChannel?.kind === "group"
        ? groups.find((g) => g.group_id === this.selectedChannel!.id) ?? null
        : null;

    // Preserve prompt input value & focus across state re-renders
    const prevInput = this.root.querySelector("#cmd-input") as HTMLInputElement | null;
    const prevValue = prevInput?.value ?? "";
    const hadFocus = document.activeElement === prevInput;

    const prevFriendInput = this.root.querySelector("#friend-code-input") as HTMLInputElement | null;
    const friendInputHadFocus = document.activeElement === prevFriendInput;
    if (this.friendModal?.kind === "add" && prevFriendInput) {
      this.friendModal.value = prevFriendInput.value;
    }

    // Preserve chat scroll position when user is reading older messages
    const channelKey = this.selectedChannel
      ? `${this.selectedChannel.kind}:${this.selectedChannel.id}`
      : "";
    const prevStream = this.root.querySelector("#terminal-stream") as HTMLElement | null;
    if (channelKey !== this.lastChannelKey) {
      this.stickToBottom = true;
      this.savedScrollTop = 0;
      this.lastChannelKey = channelKey;
    } else if (prevStream && prevStream.clientHeight > 0) {
      const distFromBottom =
        prevStream.scrollHeight - prevStream.scrollTop - prevStream.clientHeight;
      this.stickToBottom = distFromBottom <= 40;
      this.savedScrollTop = prevStream.scrollTop;
    }

    const timers = snap.chat_timers ?? {};

    const peerRowsHtml =
      snap.peers.length === 0
        ? `<div class="peer-empty">No linked peers yet. Run <strong>/invite</strong> or <strong>/pair</strong>.</div>`
        : snap.peers
            .map((peer) => {
              const anyOnline = peer.devices.some((d) => d.online);
              const closest = this.getClosestTelemetry(peer);
              const selected =
                selectedPeer?.user_id === peer.user_id ? "selected" : "";
              const meta = closest
                ? `${closest.arrow ?? ""} ${closest.distance_label ?? "LOC"} ${formatAge(closest.ts_ms)}`
                : anyOnline
                ? "ONLINE"
                : "OFFLINE";
              const ttl = timers[peer.user_id];
              const swatchHtml = this.showMap
                ? `<span class="peer-swatch" style="--c:${this.colorForPeer(peer)}"></span>`
                : "";
              const srcTagHtml = closest
                ? closest.simulated
                  ? `<span class="loc-src-tag sim" title="Simulated location">SIM</span>`
                  : `<span class="loc-src-tag real" title="Real GPS location">GPS</span>`
                : "";
              const timerHtml = ttl ? `<span class="timer-badge">⏱${formatTimerShort(ttl)}</span>` : "";
              return `<div class="peer-row ${selected}" data-peer-id="${peer.user_id}" data-label="@${escapeHtml(peer.callsign)}"><div class="peer-name">${swatchHtml}<span class="dot ${anyOnline ? "online" : "offline"}">${anyOnline ? "●" : "○"}</span><span>@${escapeHtml(peer.callsign)}</span>${srcTagHtml}${timerHtml}</div><div class="peer-meta">${escapeHtml(meta)}</div></div>`;
            })
            .join("");

    const groupRowsHtml =
      groups.length === 0
        ? `<div class="peer-empty">No groups yet. Click <strong>+ NEW</strong> or run <code>/group create</code>.</div>`
        : groups
            .map((grp) => {
              const selected =
                selectedGroup?.group_id === grp.group_id ? "selected" : "";
              const onlineCount = grp.members.filter((m) =>
                m.devices.some((d) => d.online)
              ).length;
              const ttl = timers[grp.group_id];
              const timerHtml = ttl ? `<span class="timer-badge">⏱${formatTimerShort(ttl)}</span>` : "";
              return `<div class="peer-row ${selected}" data-group-id="${grp.group_id}" data-label="#${escapeHtml(grp.name)}"><div class="peer-name"><span class="dot ${onlineCount > 0 ? "online" : "offline"}">#</span><span>${escapeHtml(grp.name)}</span>${timerHtml}</div><div class="peer-meta">${grp.members.length} MBR</div></div>`;
            })
            .join("");

    const groupCreateHtml = this.showGroupCreate
      ? `<form id="group-create-form" class="group-create-box">
          <input id="g-name" type="text" placeholder="group name" maxlength="32" required autocomplete="off" />
          ${
            snap.peers.length > 0
              ? `<div class="group-member-picks">${snap.peers
                  .map(
                    (p) =>
                      `<label><input type="checkbox" class="g-member-cb" value="${p.user_id}" />@${escapeHtml(p.callsign)}</label>`
                  )
                  .join("")}</div>`
              : `<div style="font-size:11px;color:var(--fg-dim)">No peers yet — mint a GRP code after creating.</div>`
          }
          <div style="display:flex;gap:6px;">
            <button type="submit" class="active" style="flex:1;">CREATE</button>
            <button type="button" id="btn-group-cancel">CANCEL</button>
          </div>
        </form>`
      : "";

    const chatMessages = selectedPeer ? snap.messages[selectedPeer.user_id] ?? [] : [];
    const groupMessages = selectedGroup ? (snap.group_messages ?? {})[selectedGroup.group_id] ?? [] : [];
    const combinedStreamHtml = this.buildStreamHtml(selectedPeer, selectedGroup, chatMessages, groupMessages);

    let chatDeviceDrawerHtml = "";
    if (selectedPeer && this.showChatDevices) {
      chatDeviceDrawerHtml = `<div class="chat-device-drawer"><div style="color:var(--warn);margin-bottom:4px;">ACTIVE DEVICES FOR @${escapeHtml(selectedPeer.callsign)} (${selectedPeer.devices.length})</div>${selectedPeer.devices
        .map((d) => {
          const telem = snap.locations[d.device_id];
          const srcLabel = telem ? (telem.simulated ? " [SIM]" : " [REAL GPS]") : "";
          const locTxt = telem
            ? `${telem.lat.toFixed(4)}, ${telem.lon.toFixed(4)} (${telem.distance_label ?? "—"} ${telem.cardinal ?? ""})${srcLabel}`
            : "no live fix";
          return `<div class="chat-device-row"><span><span class="dot ${d.online ? "online" : "offline"}">${d.online ? "●" : "○"}</span> <strong>${escapeHtml(selectedPeer.callsign)} (${escapeHtml(d.label)})</strong> <span style="color:var(--fg-dim)">[${escapeHtml(d.platform)}]</span></span><span style="color:var(--fg-dim)">${escapeHtml(locTxt)}</span></div>`;
        })
        .join("")}</div>`;
    } else if (selectedGroup && this.showChatDevices) {
      const nonMembers = snap.peers.filter(
        (p) => !selectedGroup.members.some((m) => m.user_id === p.user_id)
      );
      chatDeviceDrawerHtml = `<div class="chat-device-drawer">
        <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:6px;gap:6px;flex-wrap:wrap;">
          <span style="color:var(--warn);">GROUP #${escapeHtml(selectedGroup.name)} (${selectedGroup.members.length} MEMBERS)</span>
          <div style="display:flex;gap:6px;">
            <button id="btn-grp-code">MINT GRP CODE</button>
            <button id="btn-grp-leave" style="border-color:var(--err);color:var(--err);">LEAVE GROUP</button>
          </div>
        </div>
        ${selectedGroup.members
          .map((m) => {
            const onlineDevs = m.devices.filter((d) => d.online).map((d) => d.label);
            const status = onlineDevs.length > 0 ? `online (${onlineDevs.join(", ")})` : `${m.devices.length} dev(s) offline`;
            return `<div class="chat-device-row"><span><strong>@${escapeHtml(m.callsign)}</strong></span><span style="color:var(--fg-dim)">${escapeHtml(status)}</span></div>`;
          })
          .join("")}
        ${
          nonMembers.length > 0
            ? `<div style="margin-top:6px;display:flex;gap:6px;flex-wrap:wrap;align-items:center;"><span style="color:var(--fg-dim)">Add peer:</span>${nonMembers
                .map((p) => `<button data-add-grp-member="${p.user_id}">+ @${escapeHtml(p.callsign)}</button>`)
                .join("")}</div>`
            : ""
        }
      </div>`;
    }

    const profilePanelHtml = this.buildProfilePanelHtml(selectedPeer, selectedGroup);
    const simAllowed = this.isSimAllowed();
    const hasPingAlert = !this.showMap && Date.now() < this.mapPingAlertUntil;
    const promptPath = selectedPeer
      ? `~/chat/${selectedPeer.callsign}`
      : selectedGroup
      ? `~/group/${selectedGroup.name}`
      : "~";
    const inputPlaceholder = selectedPeer
      ? `Message @${selectedPeer.callsign} or type /command...`
      : selectedGroup
      ? `Message #${selectedGroup.name} or type /command...`
      : "Type /invite, /pair, /group create <name>, /redeem <code>, or /help...";

    const wsText = snap.connected ? "ONLINE" : "OFFLINE";
    const gpsActive = this.isGpsActive();
    const simActive = simAllowed && this.simTimerId !== null;
    const locModeLabel = simAllowed ? (gpsActive ? "SIM" : "GPS") : "GPS";
    const locModeActive = gpsActive || simActive;
    const locModeTitle = simAllowed
      ? gpsActive
        ? "GPS active — click to switch to SIM mode"
        : simActive
        ? "SIM active — click to switch to GPS mode"
        : "Start real GPS"
      : gpsActive
      ? "GPS active — click to stop"
      : "Start real GPS";
    const mapBtnLabel = this.showMap ? "CHAT" : `MAP${hasPingAlert ? " ●" : ""}`;
    const isNarrowViewport = typeof window !== "undefined" && window.innerWidth <= 900;
    const infoActive = !this.showMap && (isNarrowViewport ? this.mobileTab === "info" : this.showProfile);

    // Keep the live WebGL canvas mounted across background state ticks while in map mode
    const existingShell = this.root.querySelector(".shell.map-mode");
    const existingSlot = this.root.querySelector("#map-slot") as HTMLElement | null;
    if (
      this.showMap &&
      existingShell &&
      existingSlot &&
      this.mapView &&
      this.mapView.el.parentElement === existingSlot &&
      !this.contextMenu &&
      !this.lightboxSrc &&
      !this.friendModal &&
      !this.showUserModal &&
      !this.showGroupCreate &&
      !this.buildUpdateBannerHtml() &&
      !this.root.querySelector(
        ".update-banner, #user-modal-backdrop, #friend-modal-backdrop, #lightbox-overlay, #ctx-backdrop, .context-menu, #group-create-form"
      )
    ) {
      const wsPill = this.root.querySelector("#ws-status-pill");
      if (wsPill) {
        wsPill.className = `pill ${snap.connected ? "ok" : "err"}`;
        wsPill.textContent = wsText;
      }
      const locBtn = this.root.querySelector("#btn-loc-mode") as HTMLButtonElement | null;
      if (locBtn) {
        locBtn.textContent = locModeLabel;
        locBtn.title = locModeTitle;
        locBtn.classList.toggle("active", locModeActive);
      }
      const userMenuBtn = this.root.querySelector("#btn-user-menu") as HTMLButtonElement | null;
      if (userMenuBtn) {
        const color = this.myMapColor();
        const ink = contrastInkForHex(color);
        const avatar = this.getMyAvatarUrl();
        userMenuBtn.style.setProperty("--c", color);
        userMenuBtn.style.setProperty("--ink", ink);
        const desiredInner = avatar
          ? `<img class="topbar-avatar-img" src="${avatar}" alt="@${escapeHtml(session.callsign)}" />`
          : `<span class="topbar-avatar-initials">${escapeHtml(avatarInitials(session.callsign))}</span>`;
        if (userMenuBtn.innerHTML !== desiredInner) {
          userMenuBtn.innerHTML = desiredInner;
        }
      }

      const peersHead = this.root.querySelector(".workspace > section.pane:first-child .pane-header strong");
      if (peersHead && peersHead.parentElement) {
        peersHead.parentElement.innerHTML = `<strong>PEERS</strong> (${snap.peers.length})`;
      }
      const peersList = this.root.querySelector(".peers-list");
      if (peersList) {
        peersList.innerHTML = `
          ${peerRowsHtml}
          <div class="sidebar-section-head">
            <span><strong>GROUPS</strong> (${groups.length})</span>
            <button id="btn-group-toggle">${this.showGroupCreate ? "CLOSE" : "+ NEW"}</button>
          </div>
          ${groupRowsHtml}
        `;
        this.bindSidebarRows();
        this.root.querySelector("#btn-group-toggle")?.addEventListener("click", () => {
          this.showGroupCreate = !this.showGroupCreate;
          this.render();
        });
      }

      const peersPane = this.root.querySelector(".workspace > section.pane:first-child");
      const mapPane = this.root.querySelector(".map-pane");
      peersPane?.setAttribute("data-mobile-hidden", String(this.mobileTab !== "peers"));
      mapPane?.setAttribute("data-mobile-hidden", String(this.mobileTab !== "map"));
      this.root.querySelectorAll<HTMLElement>("[data-mtab]").forEach((btn) => {
        btn.classList.toggle("active", btn.dataset.mtab === this.mobileTab);
      });

      this.mapView.setSimAllowed(simAllowed);
      this.mapView.update(
        this.buildMapPeople(),
        this.myMapColor(),
        validHex(snap.my_color) !== null,
        Boolean(snap.my_ping_active)
      );
      for (const p of this.activePeerPings.values()) {
        this.mapView.setPingState(p);
      }
      return;
    }

    const updateBannerHtml = this.buildUpdateBannerHtml();
    const layoutSig = JSON.stringify([
      channelKey,
      this.showMap,
      this.showProfile,
      this.showChatDevices,
      this.showGroupCreate,
      this.mobileTab,
      Boolean(this.contextMenu),
      Boolean(this.lightboxSrc),
      this.showUserModal,
      this.userModalLinkCode ?? "",
      this.userModalLinkCopied,
      this.userModalLinkBusy,
      this.userModalError,
      snap.my_avatar ? snap.my_avatar.length : 0,
      this.themeIdx,
      this.friendModal
        ? `${this.friendModal.kind}:${
            this.friendModal.kind === "request"
              ? this.friendModal.copied
              : `${this.friendModal.busy}:${this.friendModal.error}`
          }`
        : "",
      Boolean(this.pendingImageDataUrl),
      Boolean(updateBannerHtml),
      this.pendingDeleteDeviceId ?? "",
    ]);

    // When the user is actively typing in any input (e.g. #cmd-input or #friend-code-input),
    // patch live data in place instead of replacing this.root.innerHTML. Destroying a focused
    // <input> on Android WebView disconnects the IME InputConnection and closes the keyboard.
    const activeEl = document.activeElement;
    const typingInShell =
      activeEl instanceof HTMLInputElement || activeEl instanceof HTMLTextAreaElement;
    const existingAnyShell = this.root.querySelector(".shell");
    if (
      typingInShell &&
      existingAnyShell &&
      this.root.contains(activeEl) &&
      this.lastLayoutSig === layoutSig
    ) {
      const wsPill = this.root.querySelector("#ws-status-pill");
      if (wsPill) {
        wsPill.className = `pill ${snap.connected ? "ok" : "err"}`;
        wsPill.textContent = wsText;
      }
      const locBtn = this.root.querySelector("#btn-loc-mode") as HTMLButtonElement | null;
      if (locBtn) {
        locBtn.textContent = locModeLabel;
        locBtn.title = locModeTitle;
        locBtn.classList.toggle("active", locModeActive);
      }
      const userMenuBtn = this.root.querySelector("#btn-user-menu") as HTMLButtonElement | null;
      if (userMenuBtn) {
        const color = this.myMapColor();
        const ink = contrastInkForHex(color);
        const avatar = this.getMyAvatarUrl();
        userMenuBtn.style.setProperty("--c", color);
        userMenuBtn.style.setProperty("--ink", ink);
        const desiredInner = avatar
          ? `<img class="topbar-avatar-img" src="${avatar}" alt="@${escapeHtml(session.callsign)}" />`
          : `<span class="topbar-avatar-initials">${escapeHtml(avatarInitials(session.callsign))}</span>`;
        if (userMenuBtn.innerHTML !== desiredInner) {
          userMenuBtn.innerHTML = desiredInner;
        }
      }

      const streamEl = this.root.querySelector("#terminal-stream") as HTMLElement | null;
      if (streamEl) {
        streamEl.innerHTML = combinedStreamHtml;
        if (this.stickToBottom) {
          streamEl.scrollTop = streamEl.scrollHeight;
        } else {
          streamEl.scrollTop = this.savedScrollTop;
        }
        streamEl.querySelectorAll<HTMLElement>("[data-lightbox-src]").forEach((el) => {
          el.addEventListener("click", () => {
            this.lightboxSrc = el.dataset.lightboxSrc ?? null;
            this.render();
          });
        });
      }

      const peersList = this.root.querySelector(".peers-list");
      if (peersList && !peersList.contains(activeEl)) {
        const peersHead = this.root.querySelector(
          ".workspace > section.pane:first-child .pane-header > span:first-child"
        );
        if (peersHead) {
          peersHead.innerHTML = `<strong>PEERS</strong> (${snap.peers.length})`;
        }
        peersList.innerHTML = `
          ${peerRowsHtml}
          <div class="sidebar-section-head">
            <span><strong>GROUPS</strong> (${groups.length})</span>
            <button id="btn-group-toggle">${this.showGroupCreate ? "CLOSE" : "+ NEW"}</button>
          </div>
          ${groupCreateHtml}
          ${groupRowsHtml}
        `;
        this.bindSidebarRows();
        this.root.querySelector("#btn-group-toggle")?.addEventListener("click", () => {
          this.showGroupCreate = !this.showGroupCreate;
          this.render();
        });
      }

      const profilePanel = this.root.querySelector(".profile-panel");
      if (profilePanel && !profilePanel.contains(activeEl)) {
        profilePanel.innerHTML = profilePanelHtml;
        this.bindProfileCallButtons();
      }

      if (this.showMap && this.mapView) {
        this.mapView.setSimAllowed(simAllowed);
        this.mapView.update(
          this.buildMapPeople(),
          this.myMapColor(),
          validHex(snap.my_color) !== null,
          Boolean(snap.my_ping_active)
        );
        for (const p of this.activePeerPings.values()) {
          this.mapView.setPingState(p);
        }
      }

      return;
    }

    this.lastLayoutSig = layoutSig;
    this.root.innerHTML = `
      <div class="shell ${this.showMap ? "map-mode" : ""}">
        <header class="topbar">
          <div class="topbar-left">
            <span class="brand" id="btn-own-profile" style="cursor:pointer;" title="View your profile & linked devices">DUMP</span>
            <span id="ws-status-pill" class="pill ${snap.connected ? "ok" : "err"}">${wsText}</span>
          </div>
          <div class="topbar-right">
            <button id="btn-loc-mode" class="${locModeActive ? "active" : ""}" title="${escapeHtml(locModeTitle)}">${locModeLabel}</button>
            <button id="btn-map" class="${this.showMap ? "active" : ""} ${hasPingAlert ? "ping-alert" : ""}">${mapBtnLabel}</button>
            <button id="btn-info" class="${infoActive ? "active" : ""}">INFO</button>
            ${this.buildTopbarAvatarButtonHtml()}
          </div>
        </header>
        ${this.buildUpdateBannerHtml()}

        <main class="workspace ${this.showProfile ? "" : "info-hidden"} ${this.showMap ? "map-mode" : ""}">
          <section class="pane" data-mobile-hidden="${this.mobileTab !== "peers"}">
            <div class="pane-header">
              <span><strong>PEERS</strong> (${snap.peers.length})</span>
              <span>NO-SEARCH</span>
            </div>
            <div class="peers-list">
              ${peerRowsHtml}
              <div class="sidebar-section-head">
                <span><strong>GROUPS</strong> (${groups.length})</span>
                <button id="btn-group-toggle">${this.showGroupCreate ? "CLOSE" : "+ NEW"}</button>
              </div>
              ${groupCreateHtml}
              ${groupRowsHtml}
            </div>
          </section>

          <section class="pane ${this.showMap ? "collapsed" : ""}" data-mobile-hidden="${this.mobileTab !== "chat"}">
            <div class="pane-header">
              <span style="display:flex;align-items:center;gap:6px;min-width:0;">
                <button type="button" class="mobile-peers-btn" data-mtab="peers" title="Peers & Groups">☰</button>
                <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">
                ${
                  selectedPeer
                    ? `CHANNEL: <strong>@${escapeHtml(selectedPeer.callsign)}</strong> [E2EE ✓]${
                        timers[selectedPeer.user_id]
                          ? `<span class="timer-badge">⏱${formatTimerShort(timers[selectedPeer.user_id])}</span>`
                          : ""
                      }`
                    : selectedGroup
                    ? `GROUP: <strong>#${escapeHtml(selectedGroup.name)}</strong> [E2EE ✓]${
                        timers[selectedGroup.group_id]
                          ? `<span class="timer-badge">⏱${formatTimerShort(timers[selectedGroup.group_id])}</span>`
                          : ""
                      }`
                    : `CONSOLE: <strong>@${escapeHtml(session.callsign)}</strong>`
                }
                </span>
              </span>
              <span style="display:flex;align-items:center;gap:6px;flex-shrink:0;">
                ${
                  selectedPeer
                    ? `<button type="button" id="btn-call-voice" class="chan-call-btn" title="Start E2EE voice call with @${escapeHtml(selectedPeer.callsign)}">
                         <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M22 16.92v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.5 19.5 0 0 1-6-6 19.79 19.79 0 0 1-3.07-8.67A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91a16 16 0 0 0 6 6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7A2 2 0 0 1 22 16.92z"/></svg>
                         <span>CALL</span>
                       </button>
                       <button type="button" id="btn-call-video" class="chan-call-btn" title="Start E2EE video call with @${escapeHtml(selectedPeer.callsign)}">
                         <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polygon points="23 7 16 12 23 17 23 7"/><rect x="1" y="5" width="15" height="14" rx="2" ry="2"/></svg>
                         <span>VID</span>
                       </button>
                       <button id="btn-chat-devs" class="${this.showChatDevices ? "active" : ""}">
                         ${selectedPeer.devices.length} DEVICE${selectedPeer.devices.length === 1 ? "" : "S"}
                       </button>
                       <button id="btn-chan-menu" title="Chat options (Timer / Delete)">⋯</button>`
                    : selectedGroup
                    ? `<button id="btn-chat-devs" class="${this.showChatDevices ? "active" : ""}">
                         ${selectedGroup.members.length} MEMBER${selectedGroup.members.length === 1 ? "" : "S"}
                       </button>
                       <button id="btn-chan-menu" title="Group options (Timer / Delete)">⋯</button>`
                    : `<span>${snap.own_devices.length} OWN DEV</span>`
                }
              </span>
            </div>
            ${chatDeviceDrawerHtml}
            <div class="stream-wrap">
              <div class="stream" id="terminal-stream">${combinedStreamHtml}</div>
              <button
                type="button"
                id="btn-scroll-bottom"
                class="scroll-bottom-btn ${this.stickToBottom ? "hidden" : ""}"
                title="Jump to latest message"
              >↓ LATEST</button>
            </div>
          </section>

          ${
            this.showProfile
              ? `
            <section class="pane ${this.showMap ? "collapsed" : ""}" data-mobile-hidden="${this.mobileTab !== "info"}">
              <div class="pane-header">
                <span><strong>${
                  selectedPeer
                    ? `PROFILE: @${escapeHtml(selectedPeer.callsign)}`
                    : selectedGroup
                    ? `GROUP: #${escapeHtml(selectedGroup.name)}`
                    : `PROFILE: @${escapeHtml(session.callsign)}`
                }</strong></span>
                <span>${
                  selectedPeer
                    ? selectedPeer.devices.some((d) => d.online)
                      ? "● ONLINE"
                      : "○ OFFLINE"
                    : selectedGroup
                    ? `${selectedGroup.members.length} MBR`
                    : "YOU"
                }</span>
              </div>
              <div class="profile-panel">${profilePanelHtml}</div>
            </section>
          `
              : ""
          }
          ${
            this.showMap
              ? `<section class="pane map-pane" data-mobile-hidden="${this.mobileTab !== "map"}">
              <div class="map-slot" id="map-slot"></div>
            </section>`
              : ""
          }
        </main>

        <footer class="footer">
          <div class="quickbar">
            <button data-qcmd="/friend request">/friend request</button>
            <button data-qcmd="/add friend">/add friend</button>
            <button data-qcmd="/invite">/invite</button>
            <button data-qcmd="/pair">/pair</button>
            <button data-qcmd="/link">/link</button>
            <button data-qcmd="/devices">/devices</button>
            <button data-qcmd="/whois">/whois</button>
            <button data-qcmd="/loc live">/loc live</button>
            <button data-qcmd="/loc fuzzy">/loc fuzzy</button>
            <button data-qcmd="/loc ghost">/loc ghost</button>
            ${simAllowed ? `<button data-qcmd="/simloc">/simloc</button>` : ""}
            <button data-qcmd="/map">/map</button>
            <button data-qcmd="/update">/update</button>
            <button data-qcmd="/help">/help</button>
          </div>
          ${
            this.pendingImageDataUrl
              ? `<div class="img-preview-bar">
                  <div class="img-preview-left">
                    <img class="img-preview-thumb" src="${this.pendingImageDataUrl}" alt="preview" />
                    <span>IMAGE READY: ${escapeHtml(this.pendingImageLabel)} (press Enter or add caption)</span>
                  </div>
                  <button type="button" id="btn-img-clear">[×]</button>
                </div>`
              : ""
          }
          <form class="prompt-form" id="cmd-form">
            <span class="prompt-prefix">${escapeHtml(session.callsign)}@dump:${escapeHtml(promptPath)}$</span>
            <input
              id="cmd-input"
              class="prompt-input"
              type="text"
              autocomplete="off"
              spellcheck="false"
              placeholder="${escapeHtml(inputPlaceholder)}"
            />
            <input id="img-file-input" type="file" accept="image/*" style="display:none" />
            <button type="button" id="btn-attach-img" title="Share image">[IMG]</button>
          </form>
        </footer>
      </div>
      ${this.buildContextMenuHtml()}
      ${this.buildLightboxHtml()}
      ${this.buildFriendModalHtml()}
      ${this.buildUserModalHtml()}
    `;

    // Restore prompt text & focus (MainActivity blurs activeElement when Android IME is
    // dismissed, so hadFocus is only true when the user actually has the input focused).
    const cmdInput = this.root.querySelector("#cmd-input") as HTMLInputElement;
    cmdInput.value = prevValue;
    if (this.friendModal?.kind === "add") {
      const friendInput = this.root.querySelector("#friend-code-input") as HTMLInputElement | null;
      if (friendInput && (!prevFriendInput || friendInputHadFocus)) {
        friendInput.focus();
        friendInput.setSelectionRange(friendInput.value.length, friendInput.value.length);
      }
    } else if (hadFocus) {
      cmdInput.focus();
    }

    // Restore scroll position or stick to latest message
    const streamEl = this.root.querySelector("#terminal-stream") as HTMLElement | null;
    const scrollBtn = this.root.querySelector("#btn-scroll-bottom") as HTMLButtonElement | null;
    if (streamEl) {
      if (this.stickToBottom) {
        streamEl.scrollTop = streamEl.scrollHeight;
      } else {
        streamEl.scrollTop = this.savedScrollTop;
      }
      const syncScrollBtn = () => {
        // The chat is collapsed while the map is open; don't treat that as "scrolled up".
        if (streamEl.clientHeight === 0) return;
        const dist = streamEl.scrollHeight - streamEl.scrollTop - streamEl.clientHeight;
        this.stickToBottom = dist <= 40;
        this.savedScrollTop = streamEl.scrollTop;
        scrollBtn?.classList.toggle("hidden", this.stickToBottom);
      };
      syncScrollBtn();
      streamEl.addEventListener("scroll", syncScrollBtn, { passive: true });
      scrollBtn?.addEventListener("click", () => {
        this.stickToBottom = true;
        scrollBtn.classList.add("hidden");
        streamEl.scrollTo({ top: streamEl.scrollHeight, behavior: "smooth" });
      });
    }

    // Bind events
    this.bindShellEvents(cmdInput);
    this.bindUpdateBannerEvents();

    // Mount the persistent live map into its slot (the map itself survives re-renders)
    if (this.showMap) {
      const slot = this.root.querySelector("#map-slot") as HTMLElement | null;
      if (slot) {
        if (!this.mapView) {
          this.mapView = new MapView();
          this.mapView.onPing = () => void this.sendMapPing();
          this.mapView.onColor = (hex) => {
            void dumpApi.setMyColor(hex).catch((err) => {
              this.pushLog("err", String(err));
              this.mapView?.notify(String(err));
            });
          };
          this.mapView.onOpenChat = (userId) => {
            this.selectedChannel = { kind: "peer", id: userId };
            this.showMap = false;
            this.mobileTab = "chat";
            this.render();
          };
          this.mapView.onStartCall = (userId, kind) => {
            void this.callManager.startCall(userId, kind);
          };
          this.mapView.onPickSim = (lat, lon) => {
            void this.setSimulatedLocation(lat, lon);
          };
        }
        this.mapView.setSimAllowed(simAllowed);
        this.mapView.setEdgeZoomEnabled(this.isAndroidPlatform());
        this.mapView.attach(slot);
        this.mapView.update(
          this.buildMapPeople(),
          this.myMapColor(),
          validHex(snap.my_color) !== null,
          Boolean(snap.my_ping_active)
        );
        for (const p of this.activePeerPings.values()) {
          this.mapView.setPingState(p);
        }
      }
    }
  }

  private isGpsActive(): boolean {
    return this.gpsWatchId !== null || this.desktopGpsTimerId !== null || this.androidGpsActive;
  }

  private getAndroidLocationBridge(): {
    startLocationUpdates(): void;
    stopLocationUpdates(): void;
    ensureBackgroundService?(autoStartGps: boolean): void;
    stopBackgroundService?(): void;
    consumePendingOpenChannel?(): string | null;
    isRunning?(): boolean;
  } | undefined {
    return (
      window as unknown as {
        DumpAndroidLocation?: {
          startLocationUpdates(): void;
          stopLocationUpdates(): void;
          ensureBackgroundService?(autoStartGps: boolean): void;
          stopBackgroundService?(): void;
          consumePendingOpenChannel?(): string | null;
          isRunning?(): boolean;
        };
      }
    ).DumpAndroidLocation;
  }

  private setupAndroidNotificationBridges() {
    window.__dumpAndroidCallAction = (action: string, callId: string) => {
      void this.callManager.handleAndroidNotificationAction(action, callId);
    };
    window.__dumpAndroidAppResumed = () => {
      void this.callManager.hydratePendingIncomingCall(null);
    };
    window.__dumpAndroidOpenChannel = (kind: string, id: string) => {
      if (kind === "peer" || kind === "group") {
        this.selectedChannel = { kind, id };
        this.mobileTab = "chat";
        this.showMap = false;
        this.render();
      }
    };

    // Consume any pending action that launched MainActivity from a background notification
    let autoAnswerCallId: string | null = null;
    try {
      const rawCall = window.DumpAndroidCall?.consumePendingCallAction?.();
      if (rawCall) {
        const parsed = JSON.parse(rawCall) as { action?: string; callId?: string };
        if (parsed.action === "answer") {
          autoAnswerCallId = parsed.callId ?? "";
        }
      }
    } catch {
      // ignore
    }
    void this.callManager.hydratePendingIncomingCall(autoAnswerCallId);

    try {
      const rawChan = this.getAndroidLocationBridge()?.consumePendingOpenChannel?.();
      if (rawChan) {
        const parsed = JSON.parse(rawChan) as { kind?: string; id?: string };
        if ((parsed.kind === "peer" || parsed.kind === "group") && parsed.id) {
          this.selectedChannel = { kind: parsed.kind, id: parsed.id };
          this.mobileTab = "chat";
          this.showMap = false;
          this.render();
        }
      }
    } catch {
      // ignore
    }
  }

  private bindAndroidLocationCallbacks(announceFirstFix: boolean) {
    let announced = !announceFirstFix;
    const win = window as unknown as {
      __dumpAndroidLocation?: (fix: {
        lat: number;
        lon: number;
        accuracy: number;
        heading: number | null;
        speed: number | null;
        provider: string;
      }) => void;
      __dumpAndroidLocationError?: (msg: string) => void;
      __dumpAndroidLocationStopped?: () => void;
    };
    win.__dumpAndroidLocation = (fix) => {
      if (!this.androidGpsActive) return;
      if (typeof fix.lat !== "number" || typeof fix.lon !== "number") return;
      // BackgroundLocationService / MainActivity already publishes directly via Rust JNI
      if (!announced) {
        announced = true;
        this.render();
      }
    };
    win.__dumpAndroidLocationError = (msg) => {
      this.androidGpsActive = false;
      this.pushLog("err", `Android GPS error: ${msg}`);
      this.mapView?.notify(`GPS ERROR: ${msg}`);
      this.render();
    };
    win.__dumpAndroidLocationStopped = () => {
      this.androidGpsActive = false;
      this.pushLog("info", "Background GPS sharing stopped.");
      this.render();
    };
  }

  private restoreAndroidBackgroundGps() {
    const androidLoc = this.getAndroidLocationBridge();
    if (!androidLoc) return;
    this.bindAndroidLocationCallbacks(false);
    try {
      if (androidLoc.isRunning?.()) {
        this.androidGpsActive = true;
        this.render();
      }
    } catch {
      // Ignore bridge errors.
    }
  }

  private isDesktopPlatform(): boolean {
    const plat = this.snapshot?.session?.platform;
    return plat === "macos" || plat === "windows";
  }

  private isAndroidPlatform(): boolean {
    const plat = this.snapshot?.session?.platform;
    if (plat === "android") return true;
    if (plat === "macos" || plat === "windows" || plat === "linux" || plat === "ios") {
      return false;
    }
    return Boolean(this.getAndroidLocationBridge()) || /Android/i.test(navigator.userAgent);
  }

  private isSimAllowed(): boolean {
    const plat = this.snapshot?.session?.platform;
    if (plat === "android" || plat === "ios") return false;
    if (plat === "macos" || plat === "windows") return true;
    const ua = navigator.userAgent.toLowerCase();
    return !ua.includes("android") && !ua.includes("iphone") && !ua.includes("ipad");
  }

  private myMapColor(): string {
    const snap = this.snapshot!;
    const existing = validHex(snap.my_color);
    if (existing) return existing;
    const peerColors = snap.peers.map((p) => this.colorForPeer(p));
    return distinctDefaultColorFor(snap.session!.user_id, peerColors);
  }

  private colorForPeer(peer: PeerSummary): string {
    const snap = this.snapshot!;
    for (const d of peer.devices) {
      const c = validHex(snap.locations[d.device_id]?.color);
      if (c) return c;
    }
    return defaultColorFor(peer.user_id);
  }

  private buildMapPeople(): MapPerson[] {
    const snap = this.snapshot;
    const session = snap?.session;
    if (!snap || !session) return [];

    const activeDeviceIds = new Set<string>();
    for (const d of snap.own_devices) {
      if (d.device_id !== session.device_id) activeDeviceIds.add(d.device_id);
    }
    for (const p of snap.peers) {
      for (const d of p.devices) activeDeviceIds.add(d.device_id);
    }
    const hasDeviceCatalog = snap.own_devices.length > 0 || snap.peers.length > 0;
    const telems = Object.values(snap.locations).filter(
      (t) =>
        t.device_id !== session.device_id &&
        (!hasDeviceCatalog || activeDeviceIds.has(t.device_id))
    );
    const perUser = new Map<string, number>();
    for (const t of telems) perUser.set(t.user_id, (perUser.get(t.user_id) ?? 0) + 1);

    const people: MapPerson[] = telems.map((t) => {
      const own = t.user_id === session.user_id;
      const peer = own ? null : snap.peers.find((p) => p.user_id === t.user_id) ?? null;
      const multi = (perUser.get(t.user_id) ?? 0) > 1;
      const detailParts = [t.simulated ? "SIMULATED" : "REAL GPS", t.precision.toUpperCase()];
      if (t.distance_label) detailParts.push(`${t.distance_label} ${t.arrow ?? ""}`.trim());
      const speedKmh = t.speed_mps !== null && t.speed_mps > 0.3 ? t.speed_mps * 3.6 : null;
      if (speedKmh !== null) {
        detailParts.push(`${speedKmh.toFixed(1)} km/h`);
      }
      const rawDevices = own ? snap.own_devices : peer?.devices ?? [];
      const thisDev = rawDevices.find((d) => d.device_id === t.device_id);
      const isOnline = thisDev ? thisDev.online : rawDevices.some((d) => d.online);
      return {
        key: t.device_id,
        userId: t.user_id,
        callsign: t.callsign,
        deviceLabel: t.device_label,
        label: own || multi ? `@${t.callsign} (${t.device_label})` : `@${t.callsign}`,
        title: `${t.callsign} (${t.device_label}) · ${detailParts.join(" · ")}`,
        detail: detailParts.join(" · "),
        lat: t.lat,
        lon: t.lon,
        color: validHex(t.color) ?? defaultColorFor(t.user_id),
        ts: t.ts_ms,
        isMe: false,
        isOwnAccount: own,
        simulated: Boolean(t.simulated),
        home: t.home
          ? { lat: t.home.lat, lon: t.home.lon, detectedAtMs: t.home.detected_at_ms }
          : null,
        avatarUrl: t.avatar_data_url ?? (own ? this.getMyAvatarUrl() : null),
        online: isOnline,
        accuracyM: t.accuracy_m,
        speedKmh,
        distanceLabel: t.distance_label,
        cardinal: t.cardinal,
        arrow: t.arrow,
        precision: t.precision,
        devices: rawDevices.map((d) => ({
          label: d.label,
          platform: d.platform,
          online: d.online,
          lastSeenMs: d.last_seen_ms,
        })),
        shareModeFromMe: peer?.share_mode_from_me ?? null,
        linkedAtMs: peer?.linked_at_ms ?? null,
        joinedAtMs: own ? session.joined_at_ms ?? null : peer?.joined_at_ms ?? null,
        invitedByCallsign: own ? session.invited_by_callsign ?? null : peer?.invited_by_callsign ?? null,
        invitedCount: own ? session.invited_count ?? null : peer?.invited_count ?? null,
      };
    });

    if (snap.my_location) {
      const isSim = Boolean(snap.my_location.simulated);
      const mySpeedKmh =
        snap.my_location.speed_mps !== null && snap.my_location.speed_mps > 0.3
          ? snap.my_location.speed_mps * 3.6
          : null;
      people.push({
        key: "me",
        userId: session.user_id,
        callsign: session.callsign,
        deviceLabel: session.device_label,
        label: `@${session.callsign} (you)`,
        title: `You · ${session.device_label} · ${isSim ? "SIMULATED" : "REAL GPS"}`,
        detail: `${isSim ? "SIMULATED" : "REAL GPS"} · ${snap.precision.toUpperCase()} · ±${Math.round(snap.my_location.accuracy_m)}m`,
        lat: snap.my_location.lat,
        lon: snap.my_location.lon,
        color: this.myMapColor(),
        ts: snap.my_location.ts_ms,
        isMe: true,
        isOwnAccount: true,
        simulated: isSim,
        home: snap.my_home
          ? {
              lat: snap.my_home.lat,
              lon: snap.my_home.lon,
              detectedAtMs: snap.my_home.detected_at_ms,
            }
          : null,
        avatarUrl: this.getMyAvatarUrl(),
        online: snap.connected,
        accuracyM: snap.my_location.accuracy_m,
        speedKmh: mySpeedKmh,
        precision: snap.precision,
        devices: snap.own_devices.map((d) => ({
          label: d.label,
          platform: d.platform,
          online: d.online,
          lastSeenMs: d.last_seen_ms,
        })),
        joinedAtMs: session.joined_at_ms ?? null,
        invitedByCallsign: session.invited_by_callsign ?? null,
        invitedCount: session.invited_count ?? null,
      });
    }
    return people;
  }

  private toggleMap() {
    this.showMap = !this.showMap;
    if (this.showMap) {
      this.mapPingAlertUntil = 0;
    }
    this.mobileTab = this.showMap ? "map" : "chat";
    this.render();
  }

  private async sendMapPing() {
    try {
      const ev = await dumpApi.sendPing();
      const active = ev.active !== false;
      const pingPayload: MapPingInput = {
        lat: ev.lat,
        lon: ev.lon,
        color: validHex(ev.color) ?? defaultColorFor(ev.user_id),
        label: "YOU",
        userId: ev.user_id,
        isMe: true,
        simulated: Boolean(ev.simulated),
        active,
      };
      if (this.showMap && this.mapView) {
        this.mapView.setPingState(pingPayload);
      }
      if (!active) {
        this.pushLog("info", "Ping turned OFF.");
      } else {
        const peerCount = this.snapshot?.peers.length ?? 0;
        const msg =
          peerCount > 0
            ? "Ping ON — flashing on your friends' maps (press PING again to stop)."
            : "Ping ON on your map (press PING again to stop).";
        this.pushLog("ok", msg);
      }
    } catch (err) {
      const msg = String(err);
      this.pushLog("err", msg);
      this.mapView?.notify(msg);
    }
    this.render();
  }

  private handlePing(ev: PingEvent) {
    const mine = ev.user_id === this.snapshot?.session?.user_id;
    const active = ev.active !== false;
    const label = mine ? `@${ev.callsign} (${ev.device_label})` : `@${ev.callsign}`;
    const key = mine ? "me" : ev.user_id;
    const pingInput: MapPingInput = {
      lat: ev.lat,
      lon: ev.lon,
      color: validHex(ev.color) ?? defaultColorFor(ev.user_id),
      label,
      userId: ev.user_id,
      isMe: mine,
      simulated: Boolean(ev.simulated),
      active,
    };

    if (!active) {
      if (!mine) {
        this.activePeerPings.delete(key);
        this.pushLog("info", `${label} turned ping OFF.`);
      }
      if (this.showMap && this.mapView) {
        this.mapView.setPingState(pingInput);
      }
      this.render();
      return;
    }

    const srcNote = ev.simulated ? " [SIMULATED]" : " [REAL GPS]";
    const alreadyActive = !mine && this.activePeerPings.has(key);
    if (!mine) {
      this.activePeerPings.set(key, pingInput);
    }
    if (!alreadyActive) {
      this.pushLog("warn", `${label} pinged at ${ev.lat.toFixed(4)}, ${ev.lon.toFixed(4)}${srcNote}.`);
    }
    if (this.showMap && this.mapView) {
      this.mapView.setPingState(pingInput);
    } else if (!mine) {
      this.mapPingAlertUntil = Date.now() + 10000;
      window.setTimeout(() => {
        if (!this.showMap && Date.now() >= this.mapPingAlertUntil) {
          this.render();
        }
      }, 10100);
    }
    this.render();
  }

  private buildStreamHtml(
    selectedPeer: PeerSummary | null,
    selectedGroup: GroupSummary | null,
    chatMessages: ClientSnapshot["messages"][string],
    groupMessages: ClientSnapshot["group_messages"][string]
  ): string {
    const myUserId = this.snapshot?.session?.user_id;

    type Entry =
      | {
          ts: number;
          kind: "chat";
          msg:
            | ClientSnapshot["messages"][string][number]
            | ClientSnapshot["group_messages"][string][number];
        }
      | { ts: number; kind: "sys"; log: SystemLogLine };

    const activeMessages = selectedGroup ? groupMessages : chatMessages;
    const sortedLogs = [...this.systemLogs].sort((a, b) => a.ts_ms - b.ts_ms);
    const entries: Entry[] = [];
    let mi = 0;
    let li = 0;
    let lastChatTs = -Infinity;
    while (mi < activeMessages.length && li < sortedLogs.length) {
      // Preserve stored send/receive order for chat messages (immune to device clock skew)
      // while interleaving system logs monotonically by timestamp.
      const msgTs = Math.max(activeMessages[mi].sent_at_ms, lastChatTs);
      if (msgTs <= sortedLogs[li].ts_ms) {
        lastChatTs = msgTs;
        entries.push({ ts: activeMessages[mi].sent_at_ms, kind: "chat", msg: activeMessages[mi] });
        mi++;
      } else {
        entries.push({ ts: sortedLogs[li].ts_ms, kind: "sys", log: sortedLogs[li] });
        li++;
      }
    }
    while (mi < activeMessages.length) {
      entries.push({ ts: activeMessages[mi].sent_at_ms, kind: "chat", msg: activeMessages[mi] });
      mi++;
    }
    while (li < sortedLogs.length) {
      entries.push({ ts: sortedLogs[li].ts_ms, kind: "sys", log: sortedLogs[li] });
      li++;
    }

    if (entries.length === 0 && selectedPeer) {
      return `<div class="line line-sys">Encrypted channel with @${escapeHtml(selectedPeer.callsign)} ready. Say hello!</div>`;
    }
    if (entries.length === 0 && selectedGroup) {
      return `<div class="line line-sys">Encrypted group #${escapeHtml(selectedGroup.name)} ready. Say hello!</div>`;
    }

    return entries
      .map((item) => {
        if (item.kind === "sys") {
          return `<div class="line line-sys ${item.log.kind}"><span class="line-ts">${formatClock(item.log.ts_ms)}</span>[SYS] ${escapeHtml(item.log.text)}</div>`;
        }
        const m = item.msg;
        const isSelf = m.sender_user_id === myUserId;
        const textHtml = m.body ? ` ${escapeHtml(m.body)}` : "";
        const imgHtml =
          m.image_data_url && isSafeImageDataUrl(m.image_data_url)
            ? `<div class="chat-img-wrap"><img class="chat-img" src="${m.image_data_url}" data-lightbox-src="${m.image_data_url}" alt="shared image" /></div>`
            : "";
        // Single-line HTML with zero indentation so white-space:pre-wrap renders flush-left & compact!
        return `<div class="line"><span class="line-ts">${formatClock(m.sent_at_ms)}</span><span class="line-author ${isSelf ? "self" : ""}">@${escapeHtml(m.sender_callsign)}</span><span class="line-dev">(${escapeHtml(m.sender_device_label)})</span>:${textHtml}${imgHtml}</div>`;
      })
      .join("");
  }

  private getAddressFor(lat: number, lon: number): string {
    const key = `${lat.toFixed(4)},${lon.toFixed(4)}`;
    const cached = this.addressCache.get(key);
    if (cached) return cached;
    if (!this.pendingGeocode.has(key)) {
      this.pendingGeocode.add(key);
      void dumpApi
        .reverseGeocode(lat, lon)
        .then((addr) => {
          this.addressCache.set(key, addr);
        })
        .catch(() => {
          this.addressCache.set(key, "Address unavailable");
        })
        .finally(() => {
          this.pendingGeocode.delete(key);
          this.render();
        });
    }
    return "Resolving possible address...";
  }

  private buildProfilePanelHtml(
    selectedPeer: PeerSummary | null,
    selectedGroup: GroupSummary | null
  ): string {
    const snap = this.snapshot!;
    const session = snap.session!;

    if (selectedPeer) {
      const onlineDevs = selectedPeer.devices.filter((d) => d.online).length;
      const broughtBy = selectedPeer.invited_by_callsign
        ? `@${selectedPeer.invited_by_callsign}`
        : "ROOT (Founder)";
      const invitedCount = selectedPeer.invited_count ?? 0;
      const joinedLabel = formatDateShort(
        selectedPeer.joined_at_ms && selectedPeer.joined_at_ms > 0
          ? selectedPeer.joined_at_ms
          : selectedPeer.linked_at_ms
      );

      const deviceCards = selectedPeer.devices
        .map((dev) => {
          const telem = snap.locations[dev.device_id];
          const addr = telem ? this.getAddressFor(telem.lat, telem.lon) : null;
          return `
            <div class="device-card">
              <div class="device-card-head">
                <span>${escapeHtml(selectedPeer.callsign)} (${escapeHtml(dev.label)})</span>
                <span>${dev.online ? "● LIVE" : "○ OFF"}</span>
              </div>
              ${
                telem
                  ? `
                <div class="device-card-grid">
                  <span>SRC: <strong style="color:${telem.simulated ? "var(--warn)" : "var(--accent)"}">${telem.simulated ? "SIMULATED" : "REAL GPS"}</strong></span>
                  <span>PING: ${formatAge(telem.ts_ms)} ago</span>
                  <span>POS: ${telem.lat.toFixed(5)}, ${telem.lon.toFixed(5)}</span>
                  <span>DIST: ${telem.distance_label ?? "—"} ${telem.arrow ?? ""}</span>
                  <span>BRG: ${telem.bearing_deg !== null ? `${Math.round(telem.bearing_deg)}° ${telem.cardinal ?? ""}` : "—"}</span>
                  <span>ACC: ±${Math.round(telem.accuracy_m)}m (${telem.precision})</span>
                  <span>SPD: ${telem.speed_mps !== null ? `${(telem.speed_mps * 3.6).toFixed(1)}km/h` : "0.0km/h"}</span>
                </div>
                <div class="profile-addr"><strong>POSSIBLE ADDRESS:</strong> ${escapeHtml(addr ?? "")}</div>
              `
                  : `<div style="color:var(--fg-dim);font-size:11px;">No live position reported from this device yet (${escapeHtml(dev.platform)}).</div>`
              }
            </div>
          `;
        })
        .join("");

      return `
        <div class="profile-card">
          <div class="profile-title">
            <span>@${escapeHtml(selectedPeer.callsign)}</span>
            <span style="font-size:11px;color:var(--fg-dim)">${onlineDevs}/${selectedPeer.devices.length} DEVS</span>
          </div>
          <div class="profile-row">
            <span class="profile-label">BROUGHT TO DUMP BY</span>
            <span class="profile-val"><strong>${escapeHtml(broughtBy)}</strong></span>
          </div>
          <div class="profile-row">
            <span class="profile-label">FRIENDS BROUGHT</span>
            <span class="profile-val"><strong>${invitedCount}</strong> ${invitedCount === 1 ? "friend" : "friends"}</span>
          </div>
          <div class="profile-row">
            <span class="profile-label">JOINED DUMP</span>
            <span class="profile-val">${escapeHtml(joinedLabel)}</span>
          </div>
          <div class="profile-row">
            <span class="profile-label">YOUR LOC SHARE</span>
            <span class="profile-val">${selectedPeer.share_mode_from_me.toUpperCase()}</span>
          </div>
          <div class="profile-call-actions">
            <button type="button" data-profile-call="${escapeHtml(selectedPeer.user_id)}" title="Start E2EE voice call">VOICE CALL</button>
            <button type="button" data-profile-video="${escapeHtml(selectedPeer.user_id)}" title="Start E2EE video call">VIDEO CALL</button>
          </div>
        </div>
        <div class="profile-section-title">POSITION & POSSIBLE ADDRESS</div>
        ${deviceCards}
      `;
    }

    if (selectedGroup) {
      const memberCards = selectedGroup.members
        .map((m) => {
          const peerMatch = snap.peers.find((p) => p.user_id === m.user_id);
          const isMe = m.user_id === session.user_id;
          const broughtBy = isMe
            ? session.invited_by_callsign
              ? `@${session.invited_by_callsign}`
              : "ROOT (Founder)"
            : peerMatch?.invited_by_callsign
            ? `@${peerMatch.invited_by_callsign}`
            : peerMatch
            ? "ROOT (Founder)"
            : "—";
          const invitedCount = isMe
            ? session.invited_count ?? 0
            : peerMatch?.invited_count;
          const liveDev = m.devices.find((d) => Boolean(snap.locations[d.device_id]));
          const telem = liveDev ? snap.locations[liveDev.device_id] : null;
          const addr = telem ? this.getAddressFor(telem.lat, telem.lon) : null;
          const anyOnline = m.devices.some((d) => d.online);
          return `
            <div class="device-card">
              <div class="device-card-head">
                <span>@${escapeHtml(m.callsign)}${isMe ? " (YOU)" : ""}</span>
                <span>${anyOnline ? "● ONLINE" : "○ OFF"}</span>
              </div>
              <div class="profile-row">
                <span class="profile-label">BROUGHT BY</span>
                <span class="profile-val">${escapeHtml(broughtBy)}</span>
              </div>
              ${
                invitedCount !== undefined
                  ? `<div class="profile-row"><span class="profile-label">FRIENDS BROUGHT</span><span class="profile-val"><strong>${invitedCount}</strong></span></div>`
                  : ""
              }
              ${
                telem
                  ? `<div class="profile-row"><span class="profile-label">SOURCE</span><span class="profile-val" style="color:${telem.simulated ? "var(--warn)" : "var(--accent)"}"><strong>${telem.simulated ? "SIMULATED" : "REAL GPS"}</strong></span></div>
                     <div class="profile-row"><span class="profile-label">POS</span><span class="profile-val">${telem.lat.toFixed(5)}, ${telem.lon.toFixed(5)} (${telem.distance_label ?? "—"})</span></div>
                     <div class="profile-addr">${escapeHtml(addr ?? "")}</div>`
                  : `<div style="color:var(--fg-dim);font-size:11px;">No live position reported.</div>`
              }
            </div>
          `;
        })
        .join("");

      return `
        <div class="profile-card">
          <div class="profile-title">
            <span>#${escapeHtml(selectedGroup.name)}</span>
            <span style="font-size:11px;color:var(--fg-dim)">${selectedGroup.members.length} MEMBERS</span>
          </div>
          <div class="profile-row">
            <span class="profile-label">CREATED</span>
            <span class="profile-val">${escapeHtml(formatDateShort(selectedGroup.created_at_ms))}</span>
          </div>
        </div>
        <div class="profile-section-title">MEMBERS & POSITIONS</div>
        ${memberCards}
      `;
    }

    // Fallback: Own profile when no peer/group is selected
    const myBroughtBy = session.invited_by_callsign
      ? `@${session.invited_by_callsign}`
      : "ROOT (Founder)";
    const myInvited = session.invited_count ?? 0;
    const myAddr = snap.my_location
      ? this.getAddressFor(snap.my_location.lat, snap.my_location.lon)
      : null;
    const primaryDevice = snap.own_devices[0] ?? null;
    const isPrimaryDevice =
      primaryDevice !== null && primaryDevice.device_id === session.device_id;

    const ownDeviceCards = snap.own_devices
      .map((d) => {
        const isFirst = primaryDevice !== null && d.device_id === primaryDevice.device_id;
        const isThis = d.device_id === session.device_id;
        const canDelete = isPrimaryDevice && !isThis;
        const isConfirming = canDelete && this.pendingDeleteDeviceId === d.device_id;
        const actionHtml = !canDelete
          ? ""
          : isConfirming
          ? `<div style="display:flex;gap:6px;margin-top:6px;">
               <button type="button" data-confirm-del-device="${d.device_id}" style="border-color:var(--err);color:var(--err);font-size:11px;padding:2px 8px;">CONFIRM DELETE</button>
               <button type="button" data-cancel-del-device="1" style="font-size:11px;padding:2px 8px;">CANCEL</button>
             </div>`
          : `<div style="margin-top:6px;">
               <button type="button" data-del-device="${d.device_id}" style="border-color:var(--err);color:var(--err);font-size:11px;padding:2px 8px;">DELETE DEVICE</button>
             </div>`;
        const tags = [
          isFirst ? "[FIRST]" : "",
          isThis ? "[THIS DEVICE]" : "",
        ]
          .filter(Boolean)
          .join(" ");
        return `
          <div class="device-card">
            <div class="device-card-head">
              <span><span class="dot ${d.online ? "online" : ""}"></span> <strong>${escapeHtml(d.label)}</strong> <span style="color:var(--fg-dim);font-size:11px;">[${escapeHtml(d.platform)}]</span></span>
              <span style="color:var(--fg-dim);font-size:10px;">${escapeHtml(tags || (d.online ? "ONLINE" : "OFFLINE"))}</span>
            </div>
            ${actionHtml}
          </div>
        `;
      })
      .join("");

    return `
      <div class="profile-card">
        <div class="profile-title">
          <span>@${escapeHtml(session.callsign)}</span>
          <span style="font-size:11px;color:var(--fg-dim)">${snap.own_devices.length} DEVS</span>
        </div>
        <div class="profile-row">
          <span class="profile-label">BROUGHT TO DUMP BY</span>
          <span class="profile-val"><strong>${escapeHtml(myBroughtBy)}</strong></span>
        </div>
        <div class="profile-row">
          <span class="profile-label">FRIENDS BROUGHT</span>
          <span class="profile-val"><strong>${myInvited}</strong> ${myInvited === 1 ? "friend" : "friends"}</span>
        </div>
        <div class="profile-row">
          <span class="profile-label">FINGERPRINT</span>
          <span class="profile-val">${escapeHtml(session.fingerprint)}</span>
        </div>
      </div>
      <div class="profile-section-title">YOUR POSITION & POSSIBLE ADDRESS</div>
      <div class="device-card">
        ${
          snap.my_location
            ? `
          <div class="device-card-grid">
            <span>SRC: <strong style="color:${snap.my_location.simulated ? "var(--warn)" : "var(--accent)"}">${snap.my_location.simulated ? "SIMULATED" : "REAL GPS"}</strong></span>
            <span>ACC: ±${Math.round(snap.my_location.accuracy_m)}m (${snap.precision})</span>
            <span>POS: ${snap.my_location.lat.toFixed(5)}, ${snap.my_location.lon.toFixed(5)}</span>
          </div>
          <div class="profile-addr"><strong>POSSIBLE ADDRESS:</strong> ${escapeHtml(myAddr ?? "")}</div>
        `
            : `<div style="color:var(--fg-dim);font-size:11px;">${
                this.isSimAllowed()
                  ? "Click <strong>GPS</strong> or <strong>SIM</strong> in the top bar (or <strong>◎ PICK SIM</strong> on the map) to share your position."
                  : "Click <strong>GPS</strong> in the top bar to share your real live position."
              }</div>`
        }
      </div>
      <div class="profile-section-title">YOUR LINKED DEVICES (${snap.own_devices.length})</div>
      ${ownDeviceCards}
      ${
        !isPrimaryDevice && snap.own_devices.length > 1 && primaryDevice
          ? `<div style="color:var(--fg-dim);font-size:11px;margin-top:4px;">Only your first logged device (<strong>${escapeHtml(primaryDevice.label)}</strong>) can delete devices.</div>`
          : ""
      }
    `;
  }

  private getClosestTelemetry(peer: PeerSummary) {
    if (!this.snapshot) return null;
    const list = peer.devices
      .map((d) => this.snapshot!.locations[d.device_id])
      .filter((t) => Boolean(t));
    if (list.length === 0) return null;
    return list.sort((a, b) => (a.distance_m ?? 1e12) - (b.distance_m ?? 1e12))[0];
  }

  private bindSidebarRows() {
    const bindRow = (el: HTMLElement, kind: "peer" | "group", id: string | undefined) => {
      if (!id) return;
      const label = el.dataset.label ?? id;
      let pressTimer: number | null = null;
      let startX = 0;
      let startY = 0;

      const cancelPress = () => {
        if (pressTimer !== null) {
          window.clearTimeout(pressTimer);
          pressTimer = null;
        }
      };

      el.addEventListener("click", () => {
        if (Date.now() < this.suppressRowClickUntil) return;
        this.selectedChannel = { kind, id };
        this.showChatDevices = false;
        if (this.showMap) {
          if (kind === "peer") {
            this.mobileTab = "map";
            this.render();
            if (!this.mapView?.flyToUser(id)) {
              this.mapView?.notify(`${label} HAS NO LIVE POSITION YET`);
            }
            return;
          }
          // Clicking a group exits map mode to open the group chat
          this.showMap = false;
        }
        this.mobileTab = "chat";
        this.render();
      });

      el.addEventListener("dblclick", () => {
        if (!this.showMap) return;
        this.selectedChannel = { kind, id };
        this.showChatDevices = false;
        this.showMap = false;
        this.mobileTab = "chat";
        this.render();
      });

      el.addEventListener("contextmenu", (ev) => {
        ev.preventDefault();
        this.openContextMenu(kind, id, label, ev.clientX, ev.clientY);
      });

      el.addEventListener(
        "touchstart",
        (ev) => {
          if (ev.touches.length !== 1) return;
          const t = ev.touches[0];
          startX = t.clientX;
          startY = t.clientY;
          cancelPress();
          pressTimer = window.setTimeout(() => {
            pressTimer = null;
            this.suppressRowClickUntil = Date.now() + 700;
            this.openContextMenu(kind, id, label, startX, startY);
          }, 500);
        },
        { passive: true }
      );

      el.addEventListener(
        "touchmove",
        (ev) => {
          if (pressTimer === null || ev.touches.length !== 1) return;
          const t = ev.touches[0];
          if (Math.hypot(t.clientX - startX, t.clientY - startY) > 10) {
            cancelPress();
          }
        },
        { passive: true }
      );

      el.addEventListener("touchend", cancelPress, { passive: true });
      el.addEventListener("touchcancel", cancelPress, { passive: true });
    };

    this.root.querySelectorAll<HTMLElement>("[data-peer-id]").forEach((el) => {
      bindRow(el, "peer", el.dataset.peerId);
    });

    this.root.querySelectorAll<HTMLElement>("[data-group-id]").forEach((el) => {
      bindRow(el, "group", el.dataset.groupId);
    });
  }

  private bindProfileCallButtons() {
    this.root.querySelectorAll<HTMLElement>("[data-profile-call]").forEach((el) => {
      el.addEventListener("click", () => {
        const uid = el.dataset.profileCall;
        if (uid) void this.callManager.startCall(uid, "audio");
      });
    });
    this.root.querySelectorAll<HTMLElement>("[data-profile-video]").forEach((el) => {
      el.addEventListener("click", () => {
        const uid = el.dataset.profileVideo;
        if (uid) void this.callManager.startCall(uid, "video");
      });
    });
  }

  private bindShellEvents(cmdInput: HTMLInputElement) {
    this.bindSidebarRows();
    this.bindProfileCallButtons();

    this.root.querySelector("#btn-call-voice")?.addEventListener("click", () => {
      if (this.selectedChannel?.kind === "peer") {
        void this.callManager.startCall(this.selectedChannel.id, "audio");
      }
    });

    this.root.querySelector("#btn-call-video")?.addEventListener("click", () => {
      if (this.selectedChannel?.kind === "peer") {
        void this.callManager.startCall(this.selectedChannel.id, "video");
      }
    });

    this.root.querySelector("#btn-chan-menu")?.addEventListener("click", (ev) => {
      if (!this.selectedChannel || !this.snapshot) return;
      const rect = (ev.currentTarget as HTMLElement).getBoundingClientRect();
      const label =
        this.selectedChannel.kind === "peer"
          ? `@${this.snapshot.peers.find((p) => p.user_id === this.selectedChannel!.id)?.callsign ?? "peer"}`
          : `#${(this.snapshot.groups ?? []).find((g) => g.group_id === this.selectedChannel!.id)?.name ?? "group"}`;
      this.openContextMenu(
        this.selectedChannel.kind,
        this.selectedChannel.id,
        label,
        rect.right - 220,
        rect.bottom + 4
      );
    });

    this.root.querySelector("#ctx-backdrop")?.addEventListener("click", () => {
      this.contextMenu = null;
      this.render();
    });

    this.root.querySelector("#ctx-close")?.addEventListener("click", () => {
      this.contextMenu = null;
      this.render();
    });

    this.root.querySelectorAll<HTMLElement>("[data-timer-ttl]").forEach((el) => {
      el.addEventListener("click", async () => {
        if (!this.contextMenu) return;
        const raw = el.dataset.timerTtl ?? "";
        const ttl = raw === "" ? null : Number(raw);
        const { kind, id, label } = this.contextMenu;
        this.contextMenu = null;
        try {
          await dumpApi.setChatTimer(kind, id, ttl);
          this.pushLog(
            "ok",
            `Chat timer for ${label} set to ${ttl ? formatTimerShort(ttl) : "OFF"}.`
          );
        } catch (err) {
          this.pushLog("err", String(err));
        }
        this.render();
      });
    });

    this.root.querySelector("#ctx-delete-chat")?.addEventListener("click", async () => {
      if (!this.contextMenu) return;
      if (this.contextMenu.confirmAction !== "delete") {
        this.contextMenu.confirmAction = "delete";
        this.render();
        return;
      }
      const { kind, id, label } = this.contextMenu;
      this.contextMenu = null;
      try {
        await dumpApi.deleteChatCompletely(kind, id);
        this.pushLog("warn", `Deleted chat with ${label} completely (for both sides).`);
      } catch (err) {
        this.pushLog("err", String(err));
      }
      this.render();
    });

    this.root.querySelector("#ctx-remove-chan")?.addEventListener("click", async () => {
      if (!this.contextMenu) return;
      if (this.contextMenu.confirmAction !== "remove") {
        this.contextMenu.confirmAction = "remove";
        this.render();
        return;
      }
      const { kind, id, label } = this.contextMenu;
      this.contextMenu = null;
      try {
        if (kind === "peer") {
          await dumpApi.revokePeer(id);
          this.pushLog("warn", `Removed peer ${label}.`);
        } else {
          await dumpApi.leaveGroup(id);
          this.pushLog("warn", `Left group ${label}.`);
        }
      } catch (err) {
        this.pushLog("err", String(err));
      }
      this.render();
    });

    this.root.querySelectorAll<HTMLElement>("[data-lightbox-src]").forEach((el) => {
      el.addEventListener("click", () => {
        this.lightboxSrc = el.dataset.lightboxSrc ?? null;
        this.render();
      });
    });

    this.root.querySelector("#lightbox-overlay")?.addEventListener("click", () => {
      this.lightboxSrc = null;
      this.render();
    });

    this.root.querySelector("#friend-modal-backdrop")?.addEventListener("click", (ev) => {
      if (ev.target !== ev.currentTarget) return;
      if (this.friendModal?.kind === "add" && this.friendModal.busy) return;
      this.friendModal = null;
      this.render();
    });

    this.root.querySelector("#btn-friend-close")?.addEventListener("click", () => {
      if (this.friendModal?.kind === "add" && this.friendModal.busy) return;
      this.friendModal = null;
      this.render();
    });

    this.root.querySelector("#btn-friend-copy")?.addEventListener("click", async () => {
      if (this.friendModal?.kind !== "request") return;
      const code = this.friendModal.code;
      try {
        if (navigator.clipboard?.writeText) {
          await navigator.clipboard.writeText(code);
        } else {
          const ta = document.createElement("textarea");
          ta.value = code;
          ta.style.position = "fixed";
          ta.style.opacity = "0";
          document.body.appendChild(ta);
          ta.select();
          document.execCommand("copy");
          document.body.removeChild(ta);
        }
        this.friendModal.copied = true;
        this.pushLog("ok", `Copied friend request code ${code} to clipboard.`);
        this.render();
      } catch {
        this.pushLog("warn", `Copy failed — select and copy manually: ${code}`);
        this.render();
      }
    });

    this.root.querySelector("#friend-add-form")?.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      if (this.friendModal?.kind !== "add" || this.friendModal.busy) return;
      const input = this.root.querySelector("#friend-code-input") as HTMLInputElement | null;
      const code = (input?.value ?? this.friendModal.value).trim();
      if (!code) {
        this.friendModal.error = "Please enter a friend request redeem code.";
        this.render();
        return;
      }
      this.friendModal.value = code;
      this.friendModal.error = "";
      this.friendModal.busy = true;
      this.render();
      try {
        const peer = await dumpApi.redeemPairCode(code);
        this.friendModal = null;
        this.selectedChannel = { kind: "peer", id: peer.user_id };
        this.showMap = false;
        this.mobileTab = "chat";
        this.pushLog("ok", `Added @${peer.callsign} as a friend (${peer.devices.length} device(s))! E2EE chat ready.`);
        this.render();
        const isAndroid =
          /Android/i.test(navigator.userAgent) || this.snapshot?.session?.platform === "android";
        if (!isAndroid) {
          (this.root.querySelector("#cmd-input") as HTMLInputElement | null)?.focus();
        }
      } catch (err) {
        if (this.friendModal?.kind === "add") {
          this.friendModal.busy = false;
          this.friendModal.error = String(err);
        }
        this.render();
      }
    });

    const imgFileInput = this.root.querySelector("#img-file-input") as HTMLInputElement | null;
    this.root.querySelector("#btn-attach-img")?.addEventListener("click", () => {
      imgFileInput?.click();
    });

    imgFileInput?.addEventListener("change", () => {
      const file = imgFileInput.files?.[0];
      imgFileInput.value = "";
      if (file) void this.attachImageFile(file);
    });

    this.root.querySelector("#btn-img-clear")?.addEventListener("click", () => {
      this.pendingImageDataUrl = null;
      this.pendingImageLabel = "";
      this.render();
    });

    cmdInput.addEventListener("paste", (ev) => {
      const items = ev.clipboardData?.items;
      if (!items) return;
      for (const item of Array.from(items)) {
        if (item.type.startsWith("image/")) {
          const file = item.getAsFile();
          if (file) {
            ev.preventDefault();
            void this.attachImageFile(file);
            return;
          }
        }
      }
    });

    const streamDropEl = this.root.querySelector("#terminal-stream");
    streamDropEl?.addEventListener("dragover", (ev) => {
      ev.preventDefault();
      streamDropEl.classList.add("drag-over");
    });
    streamDropEl?.addEventListener("dragleave", () => {
      streamDropEl.classList.remove("drag-over");
    });
    streamDropEl?.addEventListener("drop", (ev) => {
      ev.preventDefault();
      streamDropEl.classList.remove("drag-over");
      const file = (ev as DragEvent).dataTransfer?.files?.[0];
      if (file && file.type.startsWith("image/")) {
        void this.attachImageFile(file);
      }
    });

    this.root.querySelector("#btn-group-toggle")?.addEventListener("click", () => {
      this.showGroupCreate = !this.showGroupCreate;
      this.render();
    });

    this.root.querySelector("#btn-group-cancel")?.addEventListener("click", () => {
      this.showGroupCreate = false;
      this.render();
    });

    this.root.querySelector("#group-create-form")?.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      const nameInput = this.root.querySelector("#g-name") as HTMLInputElement | null;
      const name = nameInput?.value.trim() ?? "";
      if (!name) return;
      const checked = Array.from(
        this.root.querySelectorAll<HTMLInputElement>(".g-member-cb:checked")
      ).map((cb) => cb.value);
      try {
        const grp = await dumpApi.createGroup(name, checked);
        this.showGroupCreate = false;
        this.selectedChannel = { kind: "group", id: grp.group_id };
        this.mobileTab = "chat";
        this.pushLog("ok", `Created E2EE group #${grp.name} (${grp.members.length} member(s)).`);
      } catch (err) {
        this.pushLog("err", String(err));
      }
      this.render();
    });

    this.root.querySelectorAll<HTMLElement>("[data-add-grp-member]").forEach((el) => {
      el.addEventListener("click", async () => {
        const userId = el.dataset.addGrpMember;
        if (!userId || this.selectedChannel?.kind !== "group") return;
        try {
          const grp = await dumpApi.addGroupMember(this.selectedChannel.id, userId);
          this.pushLog("ok", `Added member to #${grp.name} (${grp.members.length} members).`);
        } catch (err) {
          this.pushLog("err", String(err));
        }
        this.render();
      });
    });

    this.root.querySelector("#btn-grp-code")?.addEventListener("click", async () => {
      if (this.selectedChannel?.kind !== "group") return;
      try {
        const res = await dumpApi.createRedeemCode("GRP", undefined, this.selectedChannel.id);
        this.pushLog("code", `GROUP INVITE CODE (single-use, 24h):\n${res.code}`);
      } catch (err) {
        this.pushLog("err", String(err));
      }
      this.render();
    });

    this.root.querySelector("#btn-grp-leave")?.addEventListener("click", async () => {
      if (this.selectedChannel?.kind !== "group") return;
      try {
        await dumpApi.leaveGroup(this.selectedChannel.id);
        this.selectedChannel = null;
        this.showChatDevices = false;
        this.pushLog("warn", "Left group.");
      } catch (err) {
        this.pushLog("err", String(err));
      }
      this.render();
    });

    this.root.querySelector("#btn-own-profile")?.addEventListener("click", () => {
      this.selectedChannel = null;
      this.showMap = false;
      this.showProfile = true;
      this.mobileTab = "info";
      this.pendingDeleteDeviceId = null;
      this.render();
    });

    this.root.querySelectorAll<HTMLElement>("[data-del-device]").forEach((el) => {
      el.addEventListener("click", () => {
        const id = el.dataset.delDevice;
        if (!id) return;
        this.pendingDeleteDeviceId = id;
        this.render();
      });
    });

    this.root.querySelectorAll<HTMLElement>("[data-cancel-del-device]").forEach((el) => {
      el.addEventListener("click", () => {
        this.pendingDeleteDeviceId = null;
        this.render();
      });
    });

    this.root.querySelectorAll<HTMLElement>("[data-confirm-del-device]").forEach((el) => {
      el.addEventListener("click", async () => {
        const id = el.dataset.confirmDelDevice;
        if (!id) return;
        const dev = this.snapshot?.own_devices.find((d) => d.device_id === id);
        this.pendingDeleteDeviceId = null;
        try {
          await dumpApi.revokeDevice(id);
          this.pushLog(
            "warn",
            `Deleted device ${dev ? `@${this.snapshot?.session?.callsign} (${dev.label})` : id}.`
          );
        } catch (err) {
          this.pushLog("err", String(err));
        }
        this.render();
      });
    });

    this.root.querySelector("#btn-chat-devs")?.addEventListener("click", () => {
      this.showChatDevices = !this.showChatDevices;
      this.render();
    });

    this.root.querySelector("#btn-map")?.addEventListener("click", () => {
      this.toggleMap();
    });

    this.root.querySelector("#btn-info")?.addEventListener("click", () => {
      const isNarrow = window.innerWidth <= 900;
      if (this.showMap) {
        this.showMap = false;
        this.showProfile = true;
        this.mobileTab = "info";
      } else if (isNarrow) {
        this.showProfile = true;
        this.mobileTab = this.mobileTab === "info" ? "chat" : "info";
      } else {
        this.showProfile = !this.showProfile;
      }
      this.render();
    });

    this.root.querySelector("#btn-user-menu")?.addEventListener("click", () => {
      this.showUserModal = !this.showUserModal;
      this.userModalError = "";
      this.pendingDeleteDeviceId = null;
      this.render();
    });

    this.root.querySelector("#user-modal-backdrop")?.addEventListener("click", (ev) => {
      if (ev.target !== ev.currentTarget) return;
      this.showUserModal = false;
      this.pendingDeleteDeviceId = null;
      this.render();
    });

    this.root.querySelector("#btn-user-modal-close")?.addEventListener("click", () => {
      this.showUserModal = false;
      this.pendingDeleteDeviceId = null;
      this.render();
    });

    const avatarFileInput = this.root.querySelector("#avatar-file-input") as HTMLInputElement | null;
    this.root.querySelector("#btn-avatar-change")?.addEventListener("click", () => {
      avatarFileInput?.click();
    });
    avatarFileInput?.addEventListener("change", async () => {
      const file = avatarFileInput.files?.[0];
      avatarFileInput.value = "";
      if (!file) return;
      try {
        this.userModalError = "";
        const dataUrl = await openAvatarCropper(file);
        if (!dataUrl) return;
        await dumpApi.setMyAvatar(dataUrl);
        this.saveLocalAvatar(dataUrl);
        this.pushLog("ok", "Updated your profile photo.");
      } catch (err) {
        this.userModalError = String(err);
        this.pushLog("err", `Profile photo error: ${String(err)}`);
      }
      this.render();
    });

    this.root.querySelector("#btn-avatar-remove")?.addEventListener("click", async () => {
      try {
        this.userModalError = "";
        await dumpApi.setMyAvatar(null);
        this.saveLocalAvatar(null);
        this.pushLog("info", "Removed your profile photo.");
      } catch (err) {
        this.userModalError = String(err);
      }
      this.render();
    });

    this.root.querySelectorAll<HTMLElement>("[data-set-theme]").forEach((el) => {
      el.addEventListener("click", () => {
        const idx = Number(el.dataset.setTheme);
        if (!Number.isFinite(idx) || idx < 0 || idx >= THEMES.length) return;
        this.setTheme(idx);
        this.pushLog("info", `Switched terminal theme to "${THEMES[this.themeIdx]}".`);
        this.render();
      });
    });

    this.root.querySelector("#btn-user-add-device")?.addEventListener("click", async () => {
      if (this.userModalLinkBusy) return;
      this.userModalLinkBusy = true;
      this.userModalError = "";
      this.userModalLinkCopied = false;
      this.render();
      try {
        const res = await dumpApi.createRedeemCode("LINK");
        this.userModalLinkCode = res.code;
        this.pushLog("code", `DEVICE LINK CODE (single-use, 5m):\n${res.code}`);
      } catch (err) {
        this.userModalError = String(err);
      } finally {
        this.userModalLinkBusy = false;
      }
      this.render();
    });

    this.root.querySelector("#btn-user-copy-link")?.addEventListener("click", async () => {
      const code = this.userModalLinkCode;
      if (!code) return;
      try {
        if (navigator.clipboard?.writeText) {
          await navigator.clipboard.writeText(code);
        } else {
          const ta = document.createElement("textarea");
          ta.value = code;
          ta.style.position = "fixed";
          ta.style.opacity = "0";
          document.body.appendChild(ta);
          ta.select();
          document.execCommand("copy");
          document.body.removeChild(ta);
        }
        this.userModalLinkCopied = true;
        this.pushLog("ok", `Copied link code ${code} to clipboard.`);
      } catch {
        this.userModalError = `Copy failed — select manually: ${code}`;
      }
      this.render();
    });

    this.root.querySelector("#btn-user-check-update")?.addEventListener("click", async () => {
      this.showUserModal = false;
      this.render();
      await this.checkUpdates(false);
      this.render();
    });

    this.root.querySelector("#btn-loc-mode")?.addEventListener("click", () => {
      if (!this.isSimAllowed()) {
        this.toggleRealGps();
        return;
      }
      if (this.isGpsActive()) {
        this.toggleSimLocation();
      } else {
        this.toggleRealGps();
      }
    });

    this.root.querySelectorAll<HTMLElement>("[data-mtab]").forEach((el) => {
      el.addEventListener("click", () => {
        const t = el.dataset.mtab as "peers" | "chat" | "info" | "map";
        if (t === "map") {
          this.showMap = true;
          this.mapPingAlertUntil = 0;
        } else if (t === "chat" || t === "info") {
          this.showMap = false;
        }
        this.mobileTab = t;
        this.render();
      });
    });

    this.root.querySelectorAll<HTMLElement>("[data-qcmd]").forEach((el) => {
      el.addEventListener("click", () => {
        const q = el.dataset.qcmd ?? "";
        void this.executeInput(q);
      });
    });

    this.root.querySelector("#cmd-form")?.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      const val = cmdInput.value.trim();
      if (!val && !this.pendingImageDataUrl) return;
      cmdInput.value = "";
      cmdInput.scrollLeft = 0;
      this.resetHorizontalScroll();
      if (val) {
        this.commandHistory.unshift(val);
        if (this.commandHistory.length > 50) this.commandHistory.pop();
        this.historyIdx = -1;
      }
      await this.executeInput(val);
      this.resetHorizontalScroll();
    });

    cmdInput.addEventListener("input", () => this.resetHorizontalScroll());
    cmdInput.addEventListener("focus", () => this.resetHorizontalScroll());
    cmdInput.addEventListener("blur", () => this.resetHorizontalScroll());

    cmdInput.addEventListener("keydown", (ev) => {
      if (ev.key === "ArrowUp") {
        ev.preventDefault();
        if (this.historyIdx + 1 < this.commandHistory.length) {
          this.historyIdx++;
          cmdInput.value = this.commandHistory[this.historyIdx];
        }
      } else if (ev.key === "ArrowDown") {
        ev.preventDefault();
        if (this.historyIdx > 0) {
          this.historyIdx--;
          cmdInput.value = this.commandHistory[this.historyIdx];
        } else {
          this.historyIdx = -1;
          cmdInput.value = "";
        }
      }
    });
  }

  private resetHorizontalScroll() {
    if (window.scrollX !== 0 || window.scrollY !== 0) {
      window.scrollTo(0, 0);
    }
    if (document.documentElement.scrollLeft !== 0) {
      document.documentElement.scrollLeft = 0;
    }
    if (document.body.scrollLeft !== 0) {
      document.body.scrollLeft = 0;
    }
    if (this.root.scrollLeft !== 0) {
      this.root.scrollLeft = 0;
    }
    const shell = this.root.querySelector(".shell") as HTMLElement | null;
    if (shell && shell.scrollLeft !== 0) {
      shell.scrollLeft = 0;
    }
    const form = this.root.querySelector("#cmd-form") as HTMLElement | null;
    if (form && form.scrollLeft !== 0) {
      form.scrollLeft = 0;
    }
  }

  private async executeInput(raw: string) {
    if (!raw.startsWith("/")) {
      if (!this.selectedChannel) {
        this.pushLog("warn", "No active chat selected. Select a peer/group or run /invite, /pair, or /group create.");
        this.render();
        return;
      }
      const img = this.pendingImageDataUrl;
      this.stickToBottom = true;
      try {
        if (this.selectedChannel.kind === "group") {
          await dumpApi.sendGroupMessage(this.selectedChannel.id, raw, img);
        } else {
          await dumpApi.sendChatMessage(this.selectedChannel.id, raw, img);
        }
        this.pendingImageDataUrl = null;
        this.pendingImageLabel = "";
      } catch (err) {
        this.pushLog("err", String(err));
      }
      this.render();
      return;
    }

    const parts = raw.slice(1).trim().split(/\s+/);
    const cmd = (parts[0] ?? "").toLowerCase();
    const args = parts.slice(1);

    try {
      switch (cmd) {
        case "help": {
          this.pushLog(
            "info",
            [
              "COMMANDS:",
              "  /friend request         Generate a friend redeem code to copy & share outside Dump",
              "  /add friend             Open popup to enter a friend's redeem code & start chatting",
              "  /invite                 Mint single-use INV code (new account + auto-pair with you)",
              "  /pair                   Mint single-use PAIR code (connect with existing user)",
              "  /link                   Mint single-use LINK code (add another device to YOUR account)",
              "  /group create <name>    Create an E2EE group chat (or click + NEW in sidebar)",
              "  /group add <@callsign>  Add a linked peer to the active group",
              "  /group code             Mint single-use GRP code for the active group",
              "  /group leave            Leave the active group",
              "  /redeem <CODE>          Redeem a PAIR-... or GRP-... code",
              "  /chat <@callsign|#grp>  Switch active chat or group channel",
              "  /call [@callsign]       Start an E2EE voice call with active or named peer",
              "  /video [@callsign]      Start an E2EE video call with active or named peer",
              "  /hangup                 End the active voice or video call",
              "  /timer <off|5m|1h|5h|24h> Set disappearing message timer for active chat",
              "  /delchat                Delete active chat completely (for both sides)",
              "  /devices                List your own linked devices (e.g. mac, iphone)",
              "  /deldevice <label>      Delete a linked device (first logged device only)",
              "  /whois [@callsign]      Inspect peer devices, E2EE fingerprints & telemetry",
              "  /loc <live|fuzzy|ghost> Set location precision",
              "  /simloc [lat lon]       Send/toggle simulated live GPS movement for testing",
              "  /map                    Toggle live interactive Bump-style map",
              "  /ping                   Flash your live position on your friends' maps",
              "  /color <#hex>           Set your map marker hex colour (e.g. /color #ff00aa)",
              "  /info                   Toggle profile info panel",
              "  /update                 Check for & install Dump updates",
              "  /theme <name>           Switch theme (phosphor, amber, cyan, mono)",
              "  /revoke <@callsign>     Permanently sever peer link",
              "  /clear                  Clear local system console lines",
              "  /logout                 Sign out this device",
            ].join("\n")
          );
          break;
        }
        case "friend": {
          const sub = (args[0] ?? "").toLowerCase();
          if (sub === "request") {
            const res = await dumpApi.createRedeemCode("PAIR");
            this.friendModal = { kind: "request", code: res.code, copied: false };
            this.pushLog(
              "code",
              `FRIEND REQUEST CODE (single-use, 15m — copy & share outside Dump):\n${res.code}`
            );
          } else {
            this.pushLog("warn", "Usage: /friend request");
          }
          break;
        }
        case "add": {
          const sub = (args[0] ?? "").toLowerCase();
          if (sub === "friend") {
            const directCode = (args[1] ?? "").trim();
            if (directCode) {
              const peer = await dumpApi.redeemPairCode(directCode);
              this.selectedChannel = { kind: "peer", id: peer.user_id };
              this.showMap = false;
              this.mobileTab = "chat";
              this.pushLog(
                "ok",
                `Added @${peer.callsign} as a friend (${peer.devices.length} device(s))! E2EE chat ready.`
              );
            } else {
              this.friendModal = { kind: "add", value: "", error: "", busy: false };
            }
          } else {
            this.pushLog("warn", "Usage: /add friend");
          }
          break;
        }
        case "invite": {
          const res = await dumpApi.createRedeemCode("INV");
          this.pushLog(
            "code",
            `INVITE CODE (single-use, 24h — logs new user in & auto-pairs with you):\n${res.code}`
          );
          break;
        }
        case "pair": {
          const res = await dumpApi.createRedeemCode("PAIR");
          this.pushLog(
            "code",
            `PAIR CODE (single-use, 15m — send to an existing Dump user to connect):\n${res.code}`
          );
          break;
        }
        case "link": {
          const res = await dumpApi.createRedeemCode("LINK");
          this.pushLog(
            "code",
            `DEVICE LINK CODE (single-use, 5m — redeem on your iPhone/Mac/Windows/Android):\n${res.code}`
          );
          break;
        }
        case "group": {
          const sub = (args[0] ?? "").toLowerCase();
          if (sub === "create" && args[1]) {
            const grp = await dumpApi.createGroup(args[1], []);
            this.selectedChannel = { kind: "group", id: grp.group_id };
            this.pushLog("ok", `Created group #${grp.name}. Use /group add @peer or /group code.`);
          } else if (sub === "add" && args[1]) {
            if (this.selectedChannel?.kind !== "group") {
              this.pushLog("warn", "Select a group channel first.");
            } else {
              const target = args[1].replace(/^@/, "").toLowerCase();
              const peer = this.snapshot?.peers.find((p) => p.callsign.toLowerCase() === target);
              if (!peer) {
                this.pushLog("warn", `No linked peer named @${target}`);
              } else {
                const grp = await dumpApi.addGroupMember(this.selectedChannel.id, peer.user_id);
                this.pushLog("ok", `Added @${peer.callsign} to #${grp.name}.`);
              }
            }
          } else if (sub === "code") {
            if (this.selectedChannel?.kind !== "group") {
              this.pushLog("warn", "Select a group channel first.");
            } else {
              const res = await dumpApi.createRedeemCode("GRP", undefined, this.selectedChannel.id);
              this.pushLog("code", `GROUP INVITE CODE (single-use, 24h):\n${res.code}`);
            }
          } else if (sub === "leave") {
            if (this.selectedChannel?.kind !== "group") {
              this.pushLog("warn", "Select a group channel first.");
            } else {
              await dumpApi.leaveGroup(this.selectedChannel.id);
              this.selectedChannel = null;
              this.pushLog("warn", "Left group.");
            }
          } else {
            this.pushLog("warn", "Usage: /group create <name> | add <@peer> | code | leave");
          }
          break;
        }
        case "redeem": {
          const code = args[0];
          if (!code) {
            this.pushLog("warn", "Usage: /redeem PAIR-... or GRP-...");
          } else if (code.trim().toUpperCase().startsWith("GRP-")) {
            const grp = await dumpApi.redeemGroupCode(code);
            this.selectedChannel = { kind: "group", id: grp.group_id };
            this.pushLog("ok", `Joined E2EE group #${grp.name} (${grp.members.length} members)!`);
          } else {
            const peer = await dumpApi.redeemPairCode(code);
            this.selectedChannel = { kind: "peer", id: peer.user_id };
            this.pushLog("ok", `Paired with @${peer.callsign} (${peer.devices.length} device(s))! E2EE ready.`);
          }
          break;
        }
        case "chat": {
          const rawTarget = args[0] ?? "";
          if (rawTarget.startsWith("#")) {
            const gName = rawTarget.slice(1).toLowerCase();
            const grp = (this.snapshot?.groups ?? []).find((g) => g.name.toLowerCase() === gName);
            if (!grp) {
              this.pushLog("warn", `No group named #${gName}`);
            } else {
              this.selectedChannel = { kind: "group", id: grp.group_id };
              this.pushLog("info", `Switched channel to #${grp.name}`);
            }
          } else {
            const target = rawTarget.replace(/^@/, "").toLowerCase();
            const peer = this.snapshot?.peers.find((p) => p.callsign.toLowerCase() === target);
            if (!peer) {
              this.pushLog("warn", `No linked peer named @${target}`);
            } else {
              this.selectedChannel = { kind: "peer", id: peer.user_id };
              this.pushLog("info", `Switched channel to @${peer.callsign}`);
            }
          }
          break;
        }
        case "devices": {
          const devs = this.snapshot?.own_devices ?? [];
          const myId = this.snapshot?.session?.device_id;
          const primaryId = devs[0]?.device_id;
          const lines = devs.map((d) => {
            const tags = [
              d.device_id === primaryId ? "<FIRST>" : "",
              d.device_id === myId ? "<THIS DEVICE>" : "",
            ]
              .filter(Boolean)
              .join(" ");
            return `  ${d.online ? "●" : "○"} ${this.snapshot?.session?.callsign} (${d.label}) [${d.platform}] ${tags}`.trimEnd();
          });
          const hint =
            primaryId && primaryId === myId && devs.length > 1
              ? "\nUse /deldevice <label> to delete a linked device."
              : "";
          this.pushLog("info", `YOUR LINKED DEVICES (${devs.length}):\n${lines.join("\n")}${hint}`);
          break;
        }
        case "deldevice":
        case "rmdevice": {
          const devs = this.snapshot?.own_devices ?? [];
          const myId = this.snapshot?.session?.device_id;
          const primary = devs[0];
          if (!primary || primary.device_id !== myId) {
            this.pushLog(
              "warn",
              `Only your first logged device${primary ? ` (${primary.label})` : ""} can delete devices.`
            );
            break;
          }
          const query = args.join(" ").trim().toLowerCase();
          if (!query) {
            this.pushLog("warn", "Usage: /deldevice <device_label>");
            break;
          }
          const target = devs.find(
            (d) =>
              d.label.toLowerCase() === query || d.device_id.toLowerCase().startsWith(query)
          );
          if (!target) {
            this.pushLog("warn", `No linked device matching "${args.join(" ")}". Run /devices to list.`);
            break;
          }
          if (target.device_id === primary.device_id) {
            this.pushLog("warn", "Cannot delete your first logged device.");
            break;
          }
          await dumpApi.revokeDevice(target.device_id);
          this.pushLog(
            "warn",
            `Deleted device @${this.snapshot?.session?.callsign} (${target.label}).`
          );
          break;
        }
        case "whois": {
          const activePeerId =
            this.selectedChannel?.kind === "peer" ? this.selectedChannel.id : null;
          const peer = args[0]
            ? this.snapshot?.peers.find(
                (p) => p.callsign.toLowerCase() === args[0].replace(/^@/, "").toLowerCase()
              )
            : this.snapshot?.peers.find((p) => p.user_id === activePeerId);
          if (!peer) {
            this.pushLog("warn", "Usage: /whois @callsign (or select a peer first)");
          } else {
            const info = await dumpApi.getWhois(peer.user_id);
            const lines = info.devices.map((d) => {
              const loc = d.telemetry
                ? ` | ${d.telemetry.simulated ? "[SIM]" : "[REAL GPS]"} POS ${d.telemetry.lat.toFixed(4)},${d.telemetry.lon.toFixed(4)} (${d.telemetry.distance_label ?? "—"})`
                : "";
              return `  ${d.online ? "●" : "○"} ${info.callsign} (${d.label}) [${d.platform}] FP=${d.fingerprint}${loc}`;
            });
            this.pushLog(
              "info",
              `WHOIS @${info.callsign} (share=${info.share_mode_from_me}):\n${lines.join("\n")}`
            );
          }
          break;
        }
        case "loc": {
          const mode = (args[0] ?? "").toLowerCase() as LocationPrecision;
          if (!["live", "fuzzy", "ghost"].includes(mode)) {
            this.pushLog("warn", "Usage: /loc live | fuzzy | ghost");
          } else {
            await dumpApi.setLocationPrecision(mode, null);
            this.pushLog("ok", `Location precision set to ${mode.toUpperCase()}.`);
          }
          break;
        }
        case "simloc": {
          if (!this.isSimAllowed()) {
            this.pushLog("err", "Simulated location is disabled on Android — only available on macOS and Windows.");
            break;
          }
          if (args[0]?.toLowerCase() === "off" || args[0]?.toLowerCase() === "stop") {
            this.stopSimLocation();
          } else if (args.length >= 2) {
            const lat = Number(args[0]);
            const lon = Number(args[1]);
            if (
              Number.isFinite(lat) &&
              Number.isFinite(lon) &&
              lat >= -90 &&
              lat <= 90 &&
              lon >= -180 &&
              lon <= 180
            ) {
              await this.setSimulatedLocation(lat, lon);
            } else {
              this.pushLog("warn", "Usage: /simloc <lat> <lon> (or /simloc off)");
            }
          } else {
            this.toggleSimLocation();
          }
          break;
        }
        case "map": {
          this.toggleMap();
          return;
        }
        case "ping": {
          await this.sendMapPing();
          return;
        }
        case "color": {
          const rawColor = (args[0] ?? "").trim();
          if (!rawColor) {
            this.pushLog("info", `Your map colour is ${this.myMapColor()}. Usage: /color #ff00aa`);
          } else {
            const hex = validHex(rawColor);
            if (!hex) {
              this.pushLog("warn", "Usage: /color #rrggbb (e.g. /color #39ff88)");
            } else {
              await dumpApi.setMyColor(hex);
              this.pushLog("ok", `Map colour set to ${hex}.`);
            }
          }
          break;
        }
        case "info":
        case "radar": {
          this.showMap = false;
          this.showProfile = !this.showProfile;
          break;
        }
        case "theme": {
          const name = (args[0] ?? "").toLowerCase();
          const idx = THEMES.indexOf(name as (typeof THEMES)[number]);
          if (idx >= 0) {
            this.setTheme(idx);
            this.pushLog("info", `Theme set to ${THEMES[idx]}.`);
          } else {
            this.pushLog("warn", `Themes: ${THEMES.join(", ")}`);
          }
          break;
        }
        case "revoke": {
          const target = (args[0] ?? "").replace(/^@/, "").toLowerCase();
          const peer = this.snapshot?.peers.find((p) => p.callsign.toLowerCase() === target);
          if (!peer) {
            this.pushLog("warn", "Usage: /revoke @callsign");
          } else {
            await dumpApi.revokePeer(peer.user_id);
            this.pushLog("warn", `Revoked peer link with @${peer.callsign}.`);
          }
          break;
        }
        case "clear": {
          this.systemLogs = [];
          break;
        }
        case "timer": {
          if (!this.selectedChannel) {
            this.pushLog("warn", "Select a peer or group chat first.");
            break;
          }
          const rawDur = (args[0] ?? "").trim().toLowerCase();
          if (!rawDur) {
            const cur = (this.snapshot?.chat_timers ?? {})[this.selectedChannel.id];
            this.pushLog(
              "info",
              `Current chat timer: ${cur ? formatTimerShort(cur) : "OFF"}. Usage: /timer <off|5m|1h|5h|24h|7d>`
            );
            break;
          }
          const ttl = rawDur === "off" || rawDur === "0" ? null : parseDurationSecs(rawDur);
          if (ttl === undefined) {
            this.pushLog("warn", "Usage: /timer <off|5m|1h|5h|24h|7d>");
            break;
          }
          await dumpApi.setChatTimer(this.selectedChannel.kind, this.selectedChannel.id, ttl);
          this.pushLog(
            "ok",
            `Chat auto-delete timer set to ${ttl ? formatTimerShort(ttl) : "OFF"}.`
          );
          break;
        }
        case "delchat": {
          if (!this.selectedChannel) {
            this.pushLog("warn", "Select a peer or group chat first.");
            break;
          }
          await dumpApi.deleteChatCompletely(this.selectedChannel.kind, this.selectedChannel.id);
          this.pushLog("warn", "Deleted active chat completely (for both sides).");
          break;
        }
        case "update": {
          if (args[0] === "install" && this.availableUpdate) {
            await this.triggerInstallUpdate();
          } else {
            await this.checkUpdates(false);
            if (this.availableUpdate) {
              this.pushLog(
                "warn",
                `Update v${this.availableUpdate.version} ready! Click [INSTALL & RESTART] or run /update install.`
              );
            }
          }
          break;
        }
        case "call":
        case "video": {
          const kind = cmd === "video" ? "video" : "audio";
          const rawTarget = (args[0] ?? "").replace(/^@/, "").trim().toLowerCase();
          let targetPeer: PeerSummary | undefined;
          if (rawTarget) {
            targetPeer = this.snapshot?.peers.find((p) => p.callsign.toLowerCase() === rawTarget);
            if (!targetPeer) {
              this.pushLog("warn", `No linked peer named @${rawTarget}`);
              break;
            }
          } else if (this.selectedChannel?.kind === "peer") {
            targetPeer = this.snapshot?.peers.find((p) => p.user_id === this.selectedChannel!.id);
          }
          if (!targetPeer) {
            this.pushLog("warn", `Select a peer chat first or run /${cmd} @callsign`);
          } else {
            void this.callManager.startCall(targetPeer.user_id, kind);
          }
          break;
        }
        case "hangup": {
          if (!this.callManager.isBusy()) {
            this.pushLog("info", "No active call.");
          } else {
            void this.callManager.hangup("hangup");
          }
          break;
        }
        case "logout": {
          void this.callManager.hangup("logout");
          this.stopAllLocationLoops();
          await dumpApi.logout();
          this.systemLogs = [];
          return;
        }
        default:
          this.pushLog("warn", `Unknown command /${cmd}. Type /help.`);
      }
    } catch (err) {
      this.pushLog("err", String(err));
    }
    this.render();
  }

  private toggleRealGps() {
    if (this.isGpsActive()) {
      if (this.gpsWatchId !== null) {
        navigator.geolocation.clearWatch(this.gpsWatchId);
        this.gpsWatchId = null;
      }
      if (this.desktopGpsTimerId !== null) {
        window.clearInterval(this.desktopGpsTimerId);
        this.desktopGpsTimerId = null;
      }
      if (this.androidGpsActive) {
        this.getAndroidLocationBridge()?.stopLocationUpdates();
        this.androidGpsActive = false;
      }
      this.pushLog("info", "Live GPS watcher stopped.");
      this.mapView?.notify("LIVE GPS STOPPED");
      this.render();
      return;
    }

    // Stop simulated beacon when switching to real GPS
    if (this.simTimerId !== null) {
      window.clearInterval(this.simTimerId);
      this.simTimerId = null;
    }

    // On macOS and Windows, use native Rust OS Location Services (CoreLocation / GeoCoordinateWatcher + fallback)
    if (this.isDesktopPlatform()) {
      let announcedProvider: string | null = null;
      let busy = false;
      const pollDesktopGps = async () => {
        if (busy) return;
        busy = true;
        try {
          const fix = await dumpApi.getDeviceLocation();
          await dumpApi.publishLocation(
            fix.lat,
            fix.lon,
            fix.accuracy_m,
            fix.heading_deg,
            fix.speed_mps,
            false
          );
          if (announcedProvider !== fix.provider) {
            announcedProvider = fix.provider;
            if (fix.provider === "os") {
              this.pushLog(
                "ok",
                `Native OS GPS active (${fix.lat.toFixed(5)}, ${fix.lon.toFixed(5)}, ±${Math.round(fix.accuracy_m)}m).`
              );
              this.mapView?.notify(`REAL GPS LOCKED (±${Math.round(fix.accuracy_m)}m)`);
            } else {
              this.pushLog(
                "ok",
                `Real location active via network (${fix.lat.toFixed(5)}, ${fix.lon.toFixed(5)}). Enable OS Location Services for higher precision.`
              );
              this.mapView?.notify("REAL LOCATION ACTIVE (ENABLE OS LOCATION SERVICES FOR HIGH PRECISION)");
            }
            this.render();
          }
        } catch (err) {
          this.pushLog("err", `GPS error: ${String(err)}`);
          this.mapView?.notify(`GPS ERROR: ${String(err)}`);
          if (this.desktopGpsTimerId !== null) {
            window.clearInterval(this.desktopGpsTimerId);
            this.desktopGpsTimerId = null;
          }
          this.render();
        } finally {
          busy = false;
        }
      };

      this.pushLog("info", "Acquiring real OS location (CoreLocation / Windows Location)...");
      this.mapView?.notify("ACQUIRING REAL GPS...");
      this.desktopGpsTimerId = window.setInterval(() => {
        void pollDesktopGps();
      }, 5000);
      void pollDesktopGps();
      this.render();
      return;
    }

    // On Android, use persistent background LocationManager service silently
    const androidLoc = this.getAndroidLocationBridge();
    if (androidLoc) {
      this.bindAndroidLocationCallbacks(false);
      this.androidGpsActive = true;
      androidLoc.startLocationUpdates();
      this.render();
      return;
    }

    if (!("geolocation" in navigator)) {
      this.pushLog("warn", "Geolocation API unavailable on this device.");
      this.render();
      return;
    }
    this.pushLog("info", "Starting live OS geolocation stream (REAL GPS)...");
    this.gpsWatchId = navigator.geolocation.watchPosition(
      (pos) => {
        void dumpApi.publishLocation(
          pos.coords.latitude,
          pos.coords.longitude,
          pos.coords.accuracy ?? 10,
          pos.coords.heading,
          pos.coords.speed,
          false
        );
      },
      (err) => {
        this.pushLog("warn", `GPS error (${err.message}).`);
        if (this.gpsWatchId !== null) {
          navigator.geolocation.clearWatch(this.gpsWatchId);
          this.gpsWatchId = null;
        }
        this.render();
      },
      { enableHighAccuracy: true, maximumAge: 5000, timeout: 15000 }
    );
    this.render();
  }

  private loadSavedSimCoords(): { lat: number; lon: number } | null {
    if (this.simCoords) return this.simCoords;
    try {
      const raw = localStorage.getItem("dump_sim_coords");
      if (!raw) return null;
      const parsed = JSON.parse(raw) as { lat?: number; lon?: number };
      if (
        typeof parsed.lat === "number" &&
        typeof parsed.lon === "number" &&
        Number.isFinite(parsed.lat) &&
        Number.isFinite(parsed.lon)
      ) {
        this.simCoords = { lat: parsed.lat, lon: parsed.lon };
        return this.simCoords;
      }
    } catch {
      // ignore invalid saved coords
    }
    return null;
  }

  private async setSimulatedLocation(lat: number, lon: number) {
    if (!this.isSimAllowed()) {
      this.pushLog("err", "Simulated location is disabled on Android — only available on macOS and Windows.");
      this.render();
      return;
    }
    // Stop real GPS watcher so real GPS doesn't overwrite simulated location
    if (this.gpsWatchId !== null) {
      navigator.geolocation.clearWatch(this.gpsWatchId);
      this.gpsWatchId = null;
    }
    if (this.desktopGpsTimerId !== null) {
      window.clearInterval(this.desktopGpsTimerId);
      this.desktopGpsTimerId = null;
    }
    if (this.simTimerId !== null) {
      window.clearInterval(this.simTimerId);
      this.simTimerId = null;
    }

    this.simCoords = { lat, lon };
    try {
      localStorage.setItem("dump_sim_coords", JSON.stringify(this.simCoords));
    } catch {
      // ignore storage errors
    }

    const publishSim = () => {
      if (!this.simCoords) return;
      void dumpApi.publishLocation(this.simCoords.lat, this.simCoords.lon, 6.0, null, 0, true);
    };

    try {
      await dumpApi.publishLocation(lat, lon, 6.0, null, 0, true);
      this.simTimerId = window.setInterval(publishSim, 5000);
      this.pushLog(
        "warn",
        `Simulated location set to ${lat.toFixed(5)}, ${lon.toFixed(5)} (friends are notified it is SIMULATED).`
      );
      this.mapView?.notify(
        `SIMULATED POSITION SET (${lat.toFixed(4)}, ${lon.toFixed(4)}) — FRIENDS NOTIFIED [SIM]`
      );
    } catch (err) {
      this.pushLog("err", String(err));
      this.mapView?.notify(String(err));
    }
    this.render();
  }

  private stopSimLocation() {
    if (this.simTimerId !== null) {
      window.clearInterval(this.simTimerId);
      this.simTimerId = null;
      this.pushLog("info", "Simulated location stopped.");
      this.mapView?.notify("SIMULATED LOCATION STOPPED");
      this.render();
    }
  }

  private toggleSimLocation() {
    if (!this.isSimAllowed()) {
      this.pushLog("err", "Simulated location is disabled on Android — only available on macOS and Windows.");
      this.render();
      return;
    }
    if (this.simTimerId !== null) {
      this.stopSimLocation();
      return;
    }

    const saved = this.loadSavedSimCoords();
    if (saved) {
      void this.setSimulatedLocation(saved.lat, saved.lon);
      return;
    }

    // Open the live map directly in Pick-Sim mode so the user can click any desirable location!
    this.showMap = true;
    this.mobileTab = "map";
    this.render();
    this.mapView?.setPickSimMode(true);
    this.pushLog(
      "info",
      "Simulated mode: click anywhere on the map to pick your location, or run /simloc <lat> <lon>."
    );
  }

  private stopAllLocationLoops() {
    if (this.gpsWatchId !== null) {
      navigator.geolocation.clearWatch(this.gpsWatchId);
      this.gpsWatchId = null;
    }
    if (this.desktopGpsTimerId !== null) {
      window.clearInterval(this.desktopGpsTimerId);
      this.desktopGpsTimerId = null;
    }
    if (this.androidGpsActive) {
      this.getAndroidLocationBridge()?.stopLocationUpdates();
      this.androidGpsActive = false;
    }
    this.getAndroidLocationBridge()?.stopBackgroundService?.();
    if (this.simTimerId !== null) {
      window.clearInterval(this.simTimerId);
      this.simTimerId = null;
    }
  }

  private buildUpdateBannerHtml(): string {
    if (!this.availableUpdate || this.updateDismissed) return "";
    const u = this.availableUpdate;
    const notesTxt = u.notes ? ` — ${escapeHtml(u.notes)}` : "";
    const label = this.updateInProgress
      ? escapeHtml(this.updateStatusText || `Updating to v${u.version}...`)
      : `UPDATE AVAILABLE: v${escapeHtml(u.current_version)} → v${escapeHtml(u.version)}${notesTxt} (accepting updates all devices in your account)`;
    return `
      <div class="update-banner">
        <span>${label}</span>
        <div class="update-banner-actions">
          ${
            this.updateInProgress
              ? ""
              : `<button id="btn-update-install" class="primary">${
                  u.platform === "android" ? "DOWNLOAD & INSTALL" : "INSTALL & RESTART"
                }</button>
                 <button id="btn-update-later">LATER</button>`
          }
        </div>
      </div>
    `;
  }

  private bindUpdateBannerEvents() {
    this.root.querySelector("#btn-update-install")?.addEventListener("click", () => {
      void this.triggerInstallUpdate();
    });
    this.root.querySelector("#btn-update-later")?.addEventListener("click", () => {
      this.updateDismissed = true;
      this.dismissedUpdateVersion = this.availableUpdate?.version ?? null;
      this.root.querySelectorAll(".update-banner").forEach((el) => el.remove());
      this.render();
    });
  }

  private async checkUpdates(silent: boolean) {
    try {
      const info = await dumpApi.checkForUpdate();
      if (info) {
        const isSameDismissed =
          silent &&
          this.updateDismissed &&
          this.dismissedUpdateVersion === info.version;
        this.availableUpdate = info;
        if (!isSameDismissed) {
          this.updateDismissed = false;
        }
        this.render();
      } else {
        this.availableUpdate = null;
        this.updateDismissed = false;
        if (!silent) {
          const cur = await dumpApi.getAppVersion().catch(() => "0.1.0");
          this.pushLog("ok", `Already on the latest version (v${cur}).`);
        }
        this.render();
      }
    } catch (err) {
      if (!silent) {
        this.pushLog("warn", `Update check skipped: ${String(err)}`);
        this.render();
      }
    }
  }

  private openContextMenu(
    kind: "peer" | "group",
    id: string,
    label: string,
    clientX: number,
    clientY: number
  ) {
    const x = Math.max(8, Math.min(clientX, window.innerWidth - 252));
    const y = Math.max(8, Math.min(clientY, window.innerHeight - 255));
    this.contextMenu = { kind, id, label, x, y };
    this.render();
  }

  private buildContextMenuHtml(): string {
    if (!this.contextMenu || !this.snapshot) return "";
    const m = this.contextMenu;
    const activeTtl = (this.snapshot.chat_timers ?? {})[m.id] ?? null;
    const presets: Array<{ label: string; ttl: number | null }> = [
      { label: "OFF", ttl: null },
      { label: "5m", ttl: 300 },
      { label: "1h", ttl: 3600 },
      { label: "5h", ttl: 18000 },
      { label: "24h", ttl: 86400 },
      { label: "7d", ttl: 604800 },
    ];
    const deleteLabel =
      m.confirmAction === "delete" ? "CONFIRM: WIPE BOTH SIDES?" : "DELETE CHAT (COMPLETELY)";
    const removeBase = m.kind === "peer" ? "REMOVE PEER" : "LEAVE GROUP";
    const removeLabel = m.confirmAction === "remove" ? `CONFIRM: ${removeBase}?` : removeBase;

    return `
      <div class="context-menu-backdrop" id="ctx-backdrop"></div>
      <div class="context-menu" style="left:${m.x}px;top:${m.y}px;">
        <div class="context-menu-head">
          <span>${escapeHtml(m.label)}</span>
          <button type="button" id="ctx-close" style="padding:0 5px;">×</button>
        </div>
        <div class="context-menu-label">CHAT TIMER (AUTO-DELETE)</div>
        <div class="context-timer-grid">
          ${presets
            .map(
              (p) =>
                `<button type="button" data-timer-ttl="${p.ttl ?? ""}" class="${
                  activeTtl === p.ttl ? "active" : ""
                }">${p.label}</button>`
            )
            .join("")}
        </div>
        <button type="button" id="ctx-delete-chat" class="context-menu-btn danger">${deleteLabel}</button>
        <button type="button" id="ctx-remove-chan" class="context-menu-btn">${removeLabel}</button>
      </div>
    `;
  }

  private buildLightboxHtml(): string {
    if (!this.lightboxSrc || !isSafeImageDataUrl(this.lightboxSrc)) return "";
    return `
      <div class="lightbox" id="lightbox-overlay">
        <button type="button" class="lightbox-close">CLOSE [ESC]</button>
        <img src="${this.lightboxSrc}" alt="full view" />
      </div>
    `;
  }

  private buildFriendModalHtml(): string {
    if (!this.friendModal) return "";
    if (this.friendModal.kind === "request") {
      return `
        <div class="friend-modal-backdrop" id="friend-modal-backdrop">
          <div class="friend-modal" role="dialog" aria-modal="true" aria-label="Friend Request Code">
            <div class="friend-modal-head">
              <span>FRIEND REQUEST CODE</span>
              <button type="button" id="btn-friend-close">[×]</button>
            </div>
            <p class="friend-modal-desc">
              Copy and send this single-use code to your friend outside Dump (expires in 15m). Your friend can run <strong>/add friend</strong> to connect.
            </p>
            <div class="friend-code-box" id="friend-code-display">${escapeHtml(this.friendModal.code)}</div>
            <div class="friend-modal-actions">
              <button type="button" id="btn-friend-copy" class="active">${
                this.friendModal.copied ? "COPIED ✓" : "COPY CODE"
              }</button>
              <button type="button" id="btn-friend-close-foot" onclick="document.getElementById('btn-friend-close')?.click()">DONE</button>
            </div>
          </div>
        </div>
      `;
    }
    return `
      <div class="friend-modal-backdrop" id="friend-modal-backdrop">
        <form class="friend-modal" id="friend-add-form" role="dialog" aria-modal="true" aria-label="Add Friend">
          <div class="friend-modal-head">
            <span>ADD FRIEND</span>
            <button type="button" id="btn-friend-close" ${this.friendModal.busy ? "disabled" : ""}>[×]</button>
          </div>
          <p class="friend-modal-desc">
            Paste the redeem code your friend generated with <strong>/friend request</strong> to add them and start chatting.
          </p>
          <input
            id="friend-code-input"
            class="friend-modal-input"
            type="text"
            autocomplete="off"
            spellcheck="false"
            placeholder="PAIR-XXXX-XXXX-XXXX"
            value="${escapeHtml(this.friendModal.value)}"
            ${this.friendModal.busy ? "disabled" : ""}
          />
          ${
            this.friendModal.error
              ? `<div class="friend-modal-err">${escapeHtml(this.friendModal.error)}</div>`
              : ""
          }
          <div class="friend-modal-actions">
            <button type="submit" class="active" ${this.friendModal.busy ? "disabled" : ""}>${
              this.friendModal.busy ? "ADDING..." : "ADD FRIEND"
            }</button>
            <button type="button" onclick="document.getElementById('btn-friend-close')?.click()" ${
              this.friendModal.busy ? "disabled" : ""
            }>CANCEL</button>
          </div>
        </form>
      </div>
    `;
  }

  private async attachImageFile(file: File) {
    try {
      const dataUrl = await compressImageFile(file);
      this.pendingImageDataUrl = dataUrl;
      const kb = Math.max(1, Math.round((dataUrl.length * 3) / 4 / 1024));
      this.pendingImageLabel = `${file.name || "image"} (~${kb} KB)`;
    } catch (err) {
      this.pushLog("err", `Image error: ${String(err)}`);
    }
    this.render();
    const isAndroid =
      /Android/i.test(navigator.userAgent) || this.snapshot?.session?.platform === "android";
    if (!isAndroid) {
      (this.root.querySelector("#cmd-input") as HTMLInputElement | null)?.focus();
    }
  }

  private async triggerInstallUpdate(fromRemote = false) {
    if (this.updateInProgress || !this.availableUpdate) return;
    this.updateInProgress = true;
    this.updateStatusText = fromRemote
      ? `Account update synced — downloading v${this.availableUpdate.version}...`
      : `Triggering update across all devices -> v${this.availableUpdate.version}...`;
    this.render();

    if (!fromRemote) {
      void dumpApi.triggerAccountUpdate(this.availableUpdate.version).catch(() => {});
    }

    const androidBridge = (
      window as unknown as {
        DumpAndroidUpdater?: {
          installApk(path: string): void;
          downloadAndInstallDelta?: () => void;
        };
      }
    ).DumpAndroidUpdater;

    // On Android, prefer the native differential delta updater so only changed bytes are downloaded.
    if (this.isAndroidPlatform() && androidBridge?.downloadAndInstallDelta) {
      const w = window as unknown as {
        __dumpAndroidUpdateProgress?: (p: {
          stage: string;
          downloaded: number;
          total: number | null;
          percent: number | null;
          detail: string;
        }) => void;
        __dumpAndroidUpdateDone?: (r: {
          ok: boolean;
          mode: string;
          downloadedBytes: number;
          error: string | null;
        }) => void;
      };

      w.__dumpAndroidUpdateProgress = (p) => {
        if (p.stage === "patching") {
          this.updateStatusText = "Applying delta patch...";
        } else if (p.stage === "installing") {
          this.updateStatusText = "Installing update...";
        } else if (p.stage === "downloading_patch") {
          const mb = (p.downloaded / (1024 * 1024)).toFixed(2);
          this.updateStatusText =
            p.percent !== null
              ? `Downloading delta patch ${p.percent}% (${mb} MB)...`
              : `Downloading delta patch (${mb} MB)...`;
        } else if (p.percent !== null) {
          this.updateStatusText = `Downloading update ${p.percent}%...`;
        } else {
          this.updateStatusText = p.detail || "Downloading update...";
        }
        this.render();
      };

      w.__dumpAndroidUpdateDone = (r) => {
        delete w.__dumpAndroidUpdateProgress;
        delete w.__dumpAndroidUpdateDone;
        this.updateInProgress = false;
        this.updateStatusText = "";
        if (r.ok) {
          if (r.mode === "patch") {
            const mb = (r.downloadedBytes / (1024 * 1024)).toFixed(2);
            this.pushLog(
              "ok",
              `Delta patch applied (${mb} MB downloaded instead of full APK). Opening Android installer...`
            );
          } else if (r.mode === "cached") {
            this.pushLog("ok", "Verified update already cached. Opening Android installer...");
          } else if (r.mode === "up_to_date") {
            this.pushLog("info", "App is already up to date.");
          } else {
            this.pushLog("ok", "Downloaded update APK. Opening Android installer...");
          }
        } else {
          this.pushLog("err", `Update failed: ${r.error ?? "unknown error"}`);
        }
        this.render();
      };

      androidBridge.downloadAndInstallDelta();
      return;
    }

    try {
      const androidApkPath = await dumpApi.installUpdate();
      if (androidApkPath) {
        if (androidBridge) {
          androidBridge.installApk(androidApkPath);
          this.pushLog("ok", "Downloaded update APK. Opening Android installer...");
        } else {
          this.pushLog("warn", `APK downloaded to ${androidApkPath}`);
        }
        this.updateInProgress = false;
        this.render();
      }
    } catch (err) {
      this.updateInProgress = false;
      this.updateStatusText = "";
      this.pushLog("err", `Update failed: ${String(err)}`);
      this.render();
    }
  }

  private getMyAvatarUrl(): string | null {
    if (this.snapshot?.session) {
      const snapAvatar = this.snapshot.my_avatar;
      return snapAvatar && isSafeImageDataUrl(snapAvatar) ? snapAvatar : null;
    }
    return null;
  }

  private saveLocalAvatar(dataUrl: string | null) {
    const uid = this.snapshot?.session?.user_id;
    if (!uid) return;
    try {
      if (dataUrl) {
        localStorage.setItem(`dump_avatar_${uid}`, dataUrl);
      } else {
        localStorage.removeItem(`dump_avatar_${uid}`);
      }
    } catch {
      // Ignore storage errors.
    }
  }

  private buildTopbarAvatarButtonHtml(): string {
    const snap = this.snapshot;
    const session = snap?.session;
    if (!snap || !session) return "";
    const color = this.myMapColor();
    const ink = contrastInkForHex(color);
    const avatar = this.getMyAvatarUrl();
    const inner = avatar
      ? `<img class="topbar-avatar-img" src="${avatar}" alt="@${escapeHtml(session.callsign)}" />`
      : `<span class="topbar-avatar-initials">${escapeHtml(avatarInitials(session.callsign))}</span>`;
    return `<button type="button" id="btn-user-menu" class="topbar-avatar-btn ${this.showUserModal ? "active" : ""}" style="--c:${color};--ink:${ink}" title="@${escapeHtml(session.callsign)} — Profile, Settings & Credits">${inner}</button>`;
  }

  private buildUserModalHtml(): string {
    if (!this.showUserModal || !this.snapshot?.session) return "";
    const snap = this.snapshot;
    const session = snap.session!;
    const color = this.myMapColor();
    const ink = contrastInkForHex(color);
    const avatar = this.getMyAvatarUrl();
    const avatarInner = avatar
      ? `<img class="user-modal-avatar-img" src="${avatar}" alt="@${escapeHtml(session.callsign)}" />`
      : `<span class="user-modal-avatar-initials">${escapeHtml(avatarInitials(session.callsign))}</span>`;

    const myBroughtBy = session.invited_by_callsign
      ? `@${session.invited_by_callsign}`
      : "ROOT (Founder)";
    const myInvited = session.invited_count ?? 0;

    const themeButtonsHtml = THEMES.map(
      (name, idx) =>
        `<button type="button" data-set-theme="${idx}" class="${this.themeIdx === idx ? "active" : ""}">${name.toUpperCase()}</button>`
    ).join("");

    const primaryDevice = snap.own_devices[0] ?? null;
    const isPrimaryDevice =
      primaryDevice !== null && primaryDevice.device_id === session.device_id;

    const deviceRowsHtml = snap.own_devices
      .map((d) => {
        const isFirst = primaryDevice !== null && d.device_id === primaryDevice.device_id;
        const isThis = d.device_id === session.device_id;
        const canDelete = isPrimaryDevice && !isThis;
        const isConfirming = canDelete && this.pendingDeleteDeviceId === d.device_id;
        const tags = [isFirst ? "FIRST" : "", isThis ? "THIS" : ""].filter(Boolean).join(" · ");
        const actionHtml = !canDelete
          ? `<span class="user-dev-tag">${escapeHtml(tags || (d.online ? "ONLINE" : "OFFLINE"))}</span>`
          : isConfirming
          ? `<div class="user-dev-actions">
               <button type="button" data-confirm-del-device="${d.device_id}" class="danger-btn">CONFIRM</button>
               <button type="button" data-cancel-del-device="1">CANCEL</button>
             </div>`
          : `<button type="button" data-del-device="${d.device_id}" class="danger-btn">DELETE</button>`;
        return `
          <div class="user-device-row">
            <div class="user-device-info">
              <span class="dot ${d.online ? "online" : "offline"}">${d.online ? "●" : "○"}</span>
              <strong>${escapeHtml(d.label)}</strong>
              <span class="user-dev-plat">[${escapeHtml(d.platform)}]</span>
              ${tags && canDelete ? `<span class="user-dev-tag">${escapeHtml(tags)}</span>` : ""}
            </div>
            ${actionHtml}
          </div>
        `;
      })
      .join("");

    const linkCodeHtml = this.userModalLinkCode
      ? `<div class="user-link-box">
           <div class="friend-code-box" style="font-size:13px;padding:8px;">${escapeHtml(this.userModalLinkCode)}</div>
           <div class="user-link-actions">
             <span class="user-hint">Single-use · expires in 5m · open Dump on another device → Link Device</span>
             <button type="button" id="btn-user-copy-link" class="active">${this.userModalLinkCopied ? "COPIED ✓" : "COPY"}</button>
           </div>
         </div>`
      : "";

    return `
      <div class="friend-modal-backdrop" id="user-modal-backdrop">
        <div class="friend-modal user-modal">
          <div class="friend-modal-head">
            <span>PROFILE & SETTINGS</span>
            <button type="button" id="btn-user-modal-close">[×]</button>
          </div>

          <div class="user-modal-body">
            <div class="user-profile-hero">
              <div class="user-modal-avatar" style="--c:${color};--ink:${ink}">${avatarInner}</div>
              <div class="user-profile-meta">
                <div class="user-profile-name">@${escapeHtml(session.callsign)}</div>
                <div class="user-profile-sub">${escapeHtml(session.device_label)} · ${escapeHtml(session.platform)} · FP ${escapeHtml(session.fingerprint)}</div>
                <div class="user-profile-sub">Brought by <strong>${escapeHtml(myBroughtBy)}</strong> · ${myInvited} friend${myInvited === 1 ? "" : "s"} invited</div>
                <div class="user-photo-actions">
                  <input id="avatar-file-input" type="file" accept="image/*" style="display:none" />
                  <button type="button" id="btn-avatar-change" class="active">CHANGE PHOTO</button>
                  ${avatar ? `<button type="button" id="btn-avatar-remove">REMOVE</button>` : ""}
                </div>
              </div>
            </div>

            ${this.userModalError ? `<div class="friend-modal-err">${escapeHtml(this.userModalError)}</div>` : ""}

            <div class="user-modal-section">
              <div class="user-section-label">THEME</div>
              <div class="user-theme-grid">${themeButtonsHtml}</div>
            </div>

            <div class="user-modal-section">
              <div class="user-section-head">
                <span class="user-section-label">DEVICE CONTROL (${snap.own_devices.length})</span>
                <button type="button" id="btn-user-add-device" ${this.userModalLinkBusy ? "disabled" : ""}>${this.userModalLinkBusy ? "MINTING..." : "+ ADD DEVICE"}</button>
              </div>
              ${linkCodeHtml}
              <div class="user-devices-list">${deviceRowsHtml}</div>
              ${
                !isPrimaryDevice && snap.own_devices.length > 1 && primaryDevice
                  ? `<div class="user-hint">Only your first logged device (<strong>${escapeHtml(primaryDevice.label)}</strong>) can delete linked devices.</div>`
                  : ""
              }
            </div>

            <div class="user-modal-section user-credits-section">
              <div class="user-section-head">
                <span class="user-section-label">CREDITS & ABOUT</span>
                <button type="button" id="btn-user-check-update">CHECK UPDATE</button>
              </div>
              <div class="user-credits-grid">
                <div class="profile-row">
                  <span class="profile-label">APPLICATION</span>
                  <span class="profile-val"><strong>DUMP</strong></span>
                </div>
                <div class="profile-row">
                  <span class="profile-label">VERSION</span>
                  <span class="profile-val"><strong>v${escapeHtml(this.appVersion)}</strong></span>
                </div>
                <div class="profile-row">
                  <span class="profile-label">CREATED BY</span>
                  <span class="profile-val"><strong>Kiritoodomoru</strong></span>
                </div>
                <div class="profile-row">
                  <span class="profile-label">TECH STACK</span>
                  <span class="profile-val">Rust · Tauri 2 · X25519 E2EE · MapLibre</span>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
    `;
  }
}

function detectDefaultDeviceLabel(): string {
  const ua = navigator.userAgent.toLowerCase();
  if (ua.includes("iphone")) return "iphone";
  if (ua.includes("ipad")) return "ipad";
  if (ua.includes("android")) return "android";
  if (ua.includes("mac")) return "mac";
  if (ua.includes("win")) return "windows";
  return "terminal";
}

function formatClock(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

function formatDateShort(ms: number): string {
  if (!ms || ms <= 0) return "—";
  const d = new Date(ms);
  return d.toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

function formatAge(ms: number): string {
  const sec = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m`;
  return `${Math.floor(min / 60)}h`;
}

function escapeHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function parseDurationSecs(raw: string): number | undefined {
  const m = raw.match(/^(\d+)\s*(s|m|h|d)?$/);
  if (!m) return undefined;
  const val = Number(m[1]);
  if (!Number.isFinite(val) || val <= 0) return undefined;
  const unit = m[2] ?? "h";
  const mult = unit === "d" ? 86400 : unit === "h" ? 3600 : unit === "m" ? 60 : 1;
  return val * mult;
}

function formatTimerShort(secs: number): string {
  if (secs % 86400 === 0) return `${secs / 86400}d`;
  if (secs % 3600 === 0) return `${secs / 3600}h`;
  if (secs % 60 === 0) return `${secs / 60}m`;
  return `${secs}s`;
}

function isSafeImageDataUrl(url: string): boolean {
  return /^data:image\/(png|jpeg|jpg|webp|gif);base64,[A-Za-z0-9+/=]+$/.test(url);
}

async function compressImageFile(file: File): Promise<string> {
  const rawUrl = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ""));
    reader.onerror = () => reject(new Error("Failed to read image file"));
    reader.readAsDataURL(file);
  });

  if ((file.type === "image/gif" || file.size <= 220 * 1024) && isSafeImageDataUrl(rawUrl)) {
    return rawUrl;
  }

  const img = await new Promise<HTMLImageElement>((resolve, reject) => {
    const el = new Image();
    el.onload = () => resolve(el);
    el.onerror = () => reject(new Error("Invalid or unsupported image"));
    el.src = rawUrl;
  });

  const maxEdge = 1280;
  let w = img.naturalWidth || img.width;
  let h = img.naturalHeight || img.height;
  if (w > maxEdge || h > maxEdge) {
    const scale = maxEdge / Math.max(w, h);
    w = Math.max(1, Math.round(w * scale));
    h = Math.max(1, Math.round(h * scale));
  }

  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("Canvas 2D unavailable");
  ctx.drawImage(img, 0, 0, w, h);

  let out = canvas.toDataURL("image/jpeg", 0.78);
  if (out.length > 1.8 * 1024 * 1024) {
    out = canvas.toDataURL("image/jpeg", 0.55);
  }
  if (out.length > 1.9 * 1024 * 1024) {
    throw new Error("Compressed image still exceeds 1.9 MB");
  }
  return out;
}

function installWebViewErrorReporting() {
  let reporting = false;
  const forward = (
    level: "fatal" | "error" | "warn",
    source: string,
    message: string,
    stack?: string | null,
    context?: string | null
  ) => {
    if (reporting) return;
    const trimmed = message.trim();
    if (!trimmed) return;
    reporting = true;
    try {
      void dumpApi
        .reportClientError({
          level,
          source,
          message: trimmed.slice(0, 4000),
          stack: stack ? stack.slice(0, 12000) : null,
          context: context ? context.slice(0, 2000) : null,
        })
        .catch(() => {
          // Never throw from error reporter
        });
    } catch {
      // Ignore if Tauri IPC isn't available
    } finally {
      reporting = false;
    }
  };

  window.addEventListener("error", (ev) => {
    const err = ev.error instanceof Error ? ev.error : null;
    const msg = err?.message || ev.message || "Uncaught WebView error";
    const stack = err?.stack || null;
    const ctx = [
      ev.filename ? `file=${ev.filename}:${ev.lineno}:${ev.colno}` : null,
      `ua=${navigator.userAgent}`,
    ]
      .filter(Boolean)
      .join(" ");
    forward("error", "webview_error", msg, stack, ctx);
  });

  window.addEventListener("unhandledrejection", (ev) => {
    const reason = ev.reason;
    const err = reason instanceof Error ? reason : null;
    const msg = err?.message || (typeof reason === "string" ? reason : String(reason ?? "Unhandled rejection"));
    const stack = err?.stack || null;
    forward("error", "webview_rejection", msg, stack, `ua=${navigator.userAgent}`);
  });

  const origConsoleError = console.error.bind(console);
  console.error = (...args: unknown[]) => {
    origConsoleError(...args);
    try {
      const parts = args.map((a) => {
        if (a instanceof Error) return a.stack || a.message;
        if (typeof a === "string") return a;
        try {
          return JSON.stringify(a);
        } catch {
          return String(a);
        }
      });
      const joined = parts.join(" ").trim();
      if (joined && !joined.includes("report_client_error")) {
        const firstErr = args.find((a): a is Error => a instanceof Error);
        forward("error", "webview_console", joined, firstErr?.stack ?? null, null);
      }
    } catch {
      // Ignore formatting errors
    }
  };

  return forward;
}

const reportWebViewError = installWebViewErrorReporting();

const appRoot = document.getElementById("app");
if (appRoot) {
  const app = new DumpApp(appRoot);
  void app.init().catch((err) => {
    const e = err instanceof Error ? err : null;
    reportWebViewError(
      "fatal",
      "webview_init",
      e?.message || String(err),
      e?.stack ?? null,
      `ua=${navigator.userAgent}`
    );
  });
}
