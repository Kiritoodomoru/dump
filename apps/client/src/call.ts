import type { UnlistenFn } from "@tauri-apps/api/event";
import { dumpApi } from "./api";
import type {
  CallKind,
  IncomingCallSignalEvent,
  PeerSummary,
  RemoteInputEvent,
} from "./types";

declare global {
  interface Window {
    DumpAndroidCall?: {
      startCallMode: (speakerOn: boolean) => void;
      setSpeakerphone: (enabled: boolean) => void;
      endCallMode: () => void;
      cancelIncomingCallNotification?: () => void;
      consumePendingCallAction?: () => string | null;
    };
    DumpAndroidScreen?: {
      startScreenShare: () => void;
      stopScreenShare: () => void;
    };
    DumpAndroidRemote?: {
      isControlEnabled: () => boolean;
      setConsent: (allowed: boolean, peerLabel?: string) => void;
      openAccessibilitySettings: () => void;
      injectRemoteInput: (json: string) => boolean;
    };
    DumpAndroidHaptics?: {
      trigger: (kind: string) => void;
    };
    __dumpAndroidScreenResult?: (ok: boolean, error: string) => void;
    __dumpAndroidScreenFrame?: (b64: string, width: number, height: number) => void;
    __dumpAndroidScreenStopped?: () => void;
    __dumpAndroidRemoteEmergencyStop?: () => void;
    __dumpAndroidCallAction?: (action: string, callId: string) => void;
    __dumpAndroidAppResumed?: () => void;
    __dumpAndroidOpenChannel?: (kind: string, id: string) => void;
  }
}

export type CallPhase = "idle" | "outgoing" | "incoming" | "connecting" | "active" | "ended";
export type RemoteRole = "none" | "requesting" | "host" | "controller";

export interface CallPeerInfo {
  userId: string;
  callsign: string;
  avatarUrl: string | null;
  color: string;
  deviceLabel?: string;
}

export interface CallManagerCallbacks {
  getPeerInfo: (userId: string, fallbackCallsign?: string) => CallPeerInfo;
  getPeerById: (userId: string) => PeerSummary | undefined;
  isConnected: () => boolean;
  onLog: (kind: "info" | "ok" | "warn" | "err", text: string) => void;
}

const RTC_CONFIG: RTCConfiguration = {
  iceServers: [
    { urls: ["stun:stun.l.google.com:19302", "stun:stun1.l.google.com:19302"] },
    { urls: ["stun:stun2.l.google.com:19302", "stun:stun3.l.google.com:19302"] },
    { urls: ["stun:stun.cloudflare.com:3478"] },
  ],
  iceCandidatePoolSize: 4,
};

function generateCallId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function formatDuration(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const rem = s % 60;
  if (h > 0) {
    return `${String(h).padStart(2, "0")}:${String(m).padStart(2, "0")}:${String(rem).padStart(2, "0")}`;
  }
  return `${String(m).padStart(2, "0")}:${String(rem).padStart(2, "0")}`;
}

function initialsOf(callsign: string): string {
  const clean = callsign.replace(/^@/, "").trim();
  return clean.slice(0, 2).toUpperCase() || "??";
}

function isAndroidPlatform(): boolean {
  return Boolean(window.DumpAndroidCall) || /Android/i.test(navigator.userAgent);
}

function detectLocalPlatform(): "android" | "macos" | "windows" | "desktop" {
  if (isAndroidPlatform()) return "android";
  const ua = navigator.userAgent || "";
  if (/Macintosh|Mac OS X/i.test(ua)) return "macos";
  if (/Windows/i.test(ua)) return "windows";
  return "desktop";
}

// Inline crisp SVG icons for call, screen share, and remote controls
const ICON_PHONE = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M22 16.92v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.5 19.5 0 0 1-6-6 19.79 19.79 0 0 1-3.07-8.67A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91a16 16 0 0 0 6 6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7A2 2 0 0 1 22 16.92z"/></svg>`;
const ICON_HANGUP = `<svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M10.68 13.31a16 16 0 0 0 3.41 2.6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7 2 2 0 0 1 1.72 2v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.42 19.42 0 0 1-6-6 19.79 19.79 0 0 1-3.07-8.67A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91"/><line x1="23" y1="1" x2="1" y2="23"/></svg>`;
const ICON_MIC = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 1a3 3 0 0 0-3 3v8a3 3 0 0 0 6 0V4a3 3 0 0 0-3-3z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" y1="19" x2="12" y2="23"/><line x1="8" y1="23" x2="16" y2="23"/></svg>`;
const ICON_MIC_OFF = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="1" y1="1" x2="23" y2="23"/><path d="M9 9v3a3 3 0 0 0 5.12 2.12M15 9.34V4a3 3 0 0 0-5.94-.6"/><path d="M17 16.95A7 7 0 0 1 5 12v-2m14 0v2a7 7 0 0 1-.11 1.23"/><line x1="12" y1="19" x2="12" y2="23"/><line x1="8" y1="23" x2="16" y2="23"/></svg>`;
const ICON_CAM = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="23 7 16 12 23 17 23 7"/><rect x="1" y="5" width="15" height="14" rx="2" ry="2"/></svg>`;
const ICON_CAM_OFF = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M16 16v1a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h2m5.66 0H14a2 2 0 0 1 2 2v3.34l1 1L23 7v10"/><line x1="1" y1="1" x2="23" y2="23"/></svg>`;
const ICON_FLIP = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/><path d="M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16"/><path d="M16 16h5v5"/></svg>`;
const ICON_SCREEN = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="3" width="20" height="14" rx="2" ry="2"/><line x1="8" y1="21" x2="16" y2="21"/><line x1="12" y1="17" x2="12" y2="21"/></svg>`;
const ICON_REMOTE = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 4l7.07 17 2.51-7.39L21 11.07z"/></svg>`;
const ICON_SPEAKER = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/></svg>`;
const ICON_EARPIECE = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><line x1="23" y1="9" x2="17" y2="15"/><line x1="17" y1="9" x2="23" y2="15"/></svg>`;
const ICON_MINIMIZE = `<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="4 14 10 14 10 20"/><polyline points="20 10 14 10 14 4"/><line x1="14" y1="10" x2="21" y2="3"/><line x1="3" y1="21" x2="10" y2="14"/></svg>`;
const ICON_EXPAND = `<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 3 21 3 21 9"/><polyline points="9 21 3 21 3 15"/><line x1="21" y1="3" x2="14" y2="10"/><line x1="3" y1="21" x2="10" y2="14"/></svg>`;

export class CallManager {
  private callbacks: CallManagerCallbacks;
  private container: HTMLDivElement;

  // Persistent media elements (never destroyed on UI re-render)
  private remoteAudioEl: HTMLAudioElement;
  private remoteVideoEl: HTMLVideoElement;
  private localVideoEl: HTMLVideoElement;

  // Call session state
  private phase: CallPhase = "idle";
  private callId: string | null = null;
  private callKind: CallKind = "audio";
  private isCaller = false;
  private peer: CallPeerInfo | null = null;
  private remoteDeviceId: string | null = null;
  private remoteDeviceLabel: string | null = null;
  private pendingOfferSdp: string | null = null;
  private incomingOfferReceivedAtMs = 0;

  // Media & WebRTC state
  private pc: RTCPeerConnection | null = null;
  private remoteDataChannel: RTCDataChannel | null = null;
  private localStream: MediaStream | null = null;
  private remoteAudioStream = new MediaStream();
  private remoteVideoStream = new MediaStream();
  private pendingLocalCandidates: RTCIceCandidateInit[] = [];
  private pendingRemoteCandidates: RTCIceCandidateInit[] = [];
  private localMuted = false;
  private localVideoEnabled = false;
  private remoteMuted = false;
  private remoteVideoEnabled = false;
  private hasRemoteVideoTrack = false;
  private facingMode: "user" | "environment" = "user";
  private speakerOn = true;
  private minimized = false;
  private fitContain = false;
  private statusText = "";
  private endedMessage = "";
  private iceRestartAttempted = false;

  // Screen sharing state
  private localScreenSharing = false;
  private screenShareStarting = false;
  private remoteScreenSharing = false;
  private cameraWasOnBeforeShare = false;
  private screenStream: MediaStream | null = null;
  private screenCanvas: HTMLCanvasElement | null = null;
  private screenCanvasCtx: CanvasRenderingContext2D | null = null;
  private screenFrameUnlisten: UnlistenFn | null = null;
  private screenNativeMode: "none" | "browser" | "macos" | "android" = "none";
  private screenFrameBusy = false;

  // Consensual Remote Control state
  private remoteRole: RemoteRole = "none";
  private incomingRemoteRequest = false;
  private remoteHostPlatform: string = "desktop";
  private remoteRightClickMode = false;
  private showRemoteTextPad = false;
  private lastPointerMoveSentMs = 0;
  private pointerDownPos: { nx: number; ny: number; ts: number } | null = null;
  private pointerDownActive = false;

  // Timers & audio
  private connectedAtMs: number | null = null;
  private durationInterval: number | null = null;
  private ringTimeout: number | null = null;
  private reconnectTimeout: number | null = null;
  private endDismissTimeout: number | null = null;
  private toneInterval: number | null = null;
  private audioCtx: AudioContext | null = null;

  // Bound global keyboard listener for Remote Control & Host Emergency Escape
  private boundKeyDown: (ev: KeyboardEvent) => void;
  private boundKeyUp: (ev: KeyboardEvent) => void;

  constructor(callbacks: CallManagerCallbacks) {
    this.callbacks = callbacks;

    const existing = document.getElementById("dump-call-root") as HTMLDivElement | null;
    if (existing) {
      this.container = existing;
    } else {
      this.container = document.createElement("div");
      this.container.id = "dump-call-root";
      this.container.className = "call-root hidden";
      document.body.appendChild(this.container);
    }

    this.remoteAudioEl = document.createElement("audio");
    this.remoteAudioEl.autoplay = true;
    this.remoteAudioEl.setAttribute("playsinline", "true");
    this.remoteAudioEl.style.display = "none";
    document.body.appendChild(this.remoteAudioEl);

    this.remoteVideoEl = document.createElement("video");
    this.remoteVideoEl.className = "call-remote-video";
    this.remoteVideoEl.autoplay = true;
    this.remoteVideoEl.muted = true;
    this.remoteVideoEl.setAttribute("playsinline", "true");
    this.remoteVideoEl.playsInline = true;

    this.localVideoEl = document.createElement("video");
    this.localVideoEl.className = "call-local-video mirror";
    this.localVideoEl.autoplay = true;
    this.localVideoEl.muted = true;
    this.localVideoEl.setAttribute("playsinline", "true");
    this.localVideoEl.playsInline = true;

    this.boundKeyDown = (ev: KeyboardEvent) => this.handleGlobalKey(ev, "down");
    this.boundKeyUp = (ev: KeyboardEvent) => this.handleGlobalKey(ev, "up");
    window.addEventListener("keydown", this.boundKeyDown);
    window.addEventListener("keyup", this.boundKeyUp);

    window.addEventListener("beforeunload", () => {
      if (this.phase !== "idle" && this.phase !== "ended") {
        void this.hangup("closed");
      }
    });

    // Global OS-level emergency stop (macOS/Windows physical ESC anywhere or floating STOP button)
    void dumpApi
      .onRemoteEmergencyStop(() => {
        if (this.remoteRole === "host") {
          this.callbacks.onLog("warn", "Emergency STOP (ESC): Remote control revoked immediately.");
          void this.stopRemoteControl();
        }
      })
      .catch(() => {});

    // Android persistent notification STOP REMOTE button
    window.__dumpAndroidRemoteEmergencyStop = () => {
      if (this.remoteRole === "host") {
        this.callbacks.onLog("warn", "Emergency STOP: Remote control revoked immediately.");
        void this.stopRemoteControl();
      }
    };
  }

  public isBusy(): boolean {
    return this.phase !== "idle" && this.phase !== "ended";
  }

  public getPhase(): CallPhase {
    return this.phase;
  }

  /** Starts an outgoing voice or video call to a linked peer. */
  public async startCall(peerUserId: string, kind: CallKind): Promise<void> {
    if (!this.callbacks.isConnected()) {
      this.callbacks.onLog("warn", "Relay is offline — cannot start call right now.");
      return;
    }
    if (this.isBusy()) {
      this.callbacks.onLog("warn", "You are already in a call. Hang up first.");
      return;
    }

    const peerSummary = this.callbacks.getPeerById(peerUserId);
    if (!peerSummary) {
      this.callbacks.onLog("warn", "Contact not found in your linked peers.");
      return;
    }
    if (peerSummary.devices.length === 0) {
      this.callbacks.onLog("warn", `@${peerSummary.callsign} has no linked devices.`);
      return;
    }

    this.clearDismissTimer();
    this.resetSessionState();

    this.callId = generateCallId();
    this.callKind = kind;
    this.isCaller = true;
    this.peer = this.callbacks.getPeerInfo(peerUserId, peerSummary.callsign);
    this.phase = "outgoing";
    this.statusText = kind === "video" ? "CALLING VIDEO..." : "CALLING...";
    this.speakerOn = kind === "video";
    this.minimized = false;
    this.facingMode = "user";

    this.render();

    const myCallId = this.callId;
    const stream = await this.acquireLocalMedia(kind === "video");
    if (this.callId !== myCallId || !this.isBusy()) {
      if (stream) {
        for (const t of stream.getTracks()) {
          try { t.stop(); } catch { /* ignore */ }
        }
      }
      return;
    }
    if (!stream) {
      this.finishCallUi("MICROPHONE ACCESS DENIED");
      return;
    }

    const hasVideo = stream.getVideoTracks().length > 0;
    this.localStream = stream;
    this.localMuted = false;
    this.localVideoEnabled = hasVideo;
    if (kind === "video" && !hasVideo) {
      this.callKind = "audio";
      this.callbacks.onLog("warn", "Camera unavailable — starting as voice call instead.");
    }

    this.attachLocalVideo();
    window.DumpAndroidCall?.startCallMode(this.speakerOn);

    try {
      const pc = this.createPeerConnection();
      // Caller creates the P2P encrypted DataChannel for low-latency consensual remote control
      const dc = pc.createDataChannel("dump-remote", { ordered: true });
      this.bindRemoteDataChannel(dc);

      for (const track of stream.getTracks()) {
        pc.addTrack(track, stream);
      }

      const offer = await pc.createOffer({
        offerToReceiveAudio: true,
        offerToReceiveVideo: true,
      });
      await pc.setLocalDescription(offer);

      await dumpApi.sendCallSignal({
        peer_user_id: peerUserId,
        target_device_id: null,
        sync_own_devices: false,
        call_id: this.callId,
        kind: "offer",
        call_kind: this.callKind,
        sdp: offer.sdp ?? "",
        audio_muted: false,
        video_enabled: this.localVideoEnabled,
        screen_sharing: false,
      });

      this.callbacks.onLog(
        "info",
        `Calling @${this.peer.callsign} (${this.callKind === "video" ? "Video" : "Voice"} E2EE)...`
      );
      this.startRingbackTone();
      this.ringTimeout = window.setTimeout(() => {
        if (this.phase === "outgoing") {
          void this.hangup("no_answer", "NO ANSWER");
        }
      }, 45_000);
      this.render();
    } catch (e) {
      this.callbacks.onLog("err", `Call failed: ${String(e)}`);
      this.cleanupResources();
      this.finishCallUi("CALL FAILED");
    }
  }

  /** Handles an incoming E2EE call signaling message from Rust engine (`dump://call-signal`). */
  public async handleSignal(ev: IncomingCallSignalEvent): Promise<void> {
    if (ev.from_own_account) {
      if (this.callId && ev.call_id === this.callId) {
        if (ev.kind === "answered_elsewhere") {
          this.callbacks.onLog(
            "info",
            `Call answered on your other device (${ev.from_device_label}).`
          );
          this.cleanupResources();
          this.finishCallUi(`ANSWERED ON ${ev.from_device_label.toUpperCase()}`);
        } else if (ev.kind === "reject" || ev.kind === "hangup") {
          this.cleanupResources();
          this.finishCallUi("DISMISSED");
        }
      }
      return;
    }

    if (ev.kind === "offer") {
      if (this.isBusy()) {
        if (this.callId === ev.call_id) return;
        // If a previous incoming call expired while Android WebView was frozen in background,
        // clear the stale ringing state instead of falsely replying "busy" to a new call.
        if (
          this.phase === "incoming" &&
          this.incomingOfferReceivedAtMs > 0 &&
          Date.now() - this.incomingOfferReceivedAtMs > 55_000
        ) {
          this.cleanupResources();
          this.phase = "idle";
        } else {
          void dumpApi
            .sendCallSignal({
              peer_user_id: ev.from_user_id,
              target_device_id: ev.from_device_id,
              sync_own_devices: false,
              call_id: ev.call_id,
              kind: "busy",
              reason: "busy",
            })
            .catch(() => {});
          return;
        }
      }

      this.clearDismissTimer();
      this.resetSessionState();

      this.callId = ev.call_id;
      this.incomingOfferReceivedAtMs = Date.now();
      this.callKind = ev.call_kind === "video" ? "video" : "audio";
      this.isCaller = false;
      this.peer = this.callbacks.getPeerInfo(ev.from_user_id, ev.from_callsign);
      this.peer.deviceLabel = ev.from_device_label;
      this.remoteDeviceId = ev.from_device_id;
      this.remoteDeviceLabel = ev.from_device_label;
      this.pendingOfferSdp = ev.sdp ?? null;
      this.remoteMuted = Boolean(ev.audio_muted);
      this.remoteVideoEnabled =
        ev.video_enabled !== null ? Boolean(ev.video_enabled) : this.callKind === "video";
      this.remoteScreenSharing = Boolean(ev.screen_sharing);
      this.phase = "incoming";
      this.statusText =
        this.callKind === "video" ? "INCOMING VIDEO CALL [E2EE]" : "INCOMING VOICE CALL [E2EE]";
      this.minimized = false;

      this.callbacks.onLog(
        "warn",
        `Incoming ${this.callKind} call from @${this.peer.callsign} (${ev.from_device_label}).`
      );
      this.startIncomingRingtone();
      this.ringTimeout = window.setTimeout(() => {
        if (this.phase === "incoming" && this.callId === ev.call_id) {
          this.callbacks.onLog("info", `Missed ${this.callKind} call from @${ev.from_callsign}.`);
          this.cleanupResources();
          this.finishCallUi("MISSED CALL");
        }
      }, 48_000);
      this.render();
      return;
    }

    if (!this.callId || ev.call_id !== this.callId) {
      return;
    }

    switch (ev.kind) {
      case "answer": {
        if (this.phase !== "outgoing" || !this.pc || !ev.sdp) return;
        this.stopTones();
        this.clearRingTimeout();

        this.remoteDeviceId = ev.from_device_id;
        this.remoteDeviceLabel = ev.from_device_label;
        if (this.peer) this.peer.deviceLabel = ev.from_device_label;
        if (ev.audio_muted !== null) this.remoteMuted = Boolean(ev.audio_muted);
        if (ev.video_enabled !== null) this.remoteVideoEnabled = Boolean(ev.video_enabled);
        if (ev.screen_sharing !== null) this.remoteScreenSharing = Boolean(ev.screen_sharing);
        this.phase = "connecting";
        this.statusText = "CONNECTING [E2EE]...";
        this.render();

        try {
          await this.pc.setRemoteDescription({ type: "answer", sdp: ev.sdp });
          await this.flushPendingRemoteCandidates();
          await this.flushPendingLocalCandidates();
          void this.sendMediaState();
        } catch (e) {
          this.callbacks.onLog("err", `WebRTC answer error: ${String(e)}`);
          void this.hangup("error", "CONNECTION ERROR");
        }
        break;
      }

      case "ice_candidate": {
        if (!ev.candidate) return;
        const init: RTCIceCandidateInit = {
          candidate: ev.candidate,
          sdpMid: ev.sdp_mid ?? undefined,
          sdpMLineIndex: ev.sdp_mline_index ?? undefined,
        };
        if (this.pc && this.pc.remoteDescription) {
          try {
            await this.pc.addIceCandidate(init);
          } catch {
            // Ignore late/stale ICE candidates
          }
        } else {
          this.pendingRemoteCandidates.push(init);
        }
        break;
      }

      case "renegotiate_offer": {
        if (!this.pc || !ev.sdp || !this.peer || !this.remoteDeviceId) return;
        try {
          if (ev.call_kind === "video") {
            this.callKind = "video";
          }
          if (ev.video_enabled !== null) {
            this.remoteVideoEnabled = Boolean(ev.video_enabled);
          }
          if (ev.screen_sharing !== null) {
            this.remoteScreenSharing = Boolean(ev.screen_sharing);
            if (this.remoteScreenSharing) this.fitContain = true;
          }
          await this.pc.setRemoteDescription({ type: "offer", sdp: ev.sdp });
          const answer = await this.pc.createAnswer();
          await this.pc.setLocalDescription(answer);
          await dumpApi.sendCallSignal({
            peer_user_id: this.peer.userId,
            target_device_id: this.remoteDeviceId,
            sync_own_devices: false,
            call_id: this.callId,
            kind: "renegotiate_answer",
            call_kind: this.callKind,
            sdp: answer.sdp ?? "",
            audio_muted: this.localMuted,
            video_enabled: this.localVideoEnabled || this.localScreenSharing,
            screen_sharing: this.localScreenSharing,
          });
          await this.flushPendingRemoteCandidates();
          this.render();
        } catch (e) {
          this.callbacks.onLog("warn", `Renegotiation failed: ${String(e)}`);
        }
        break;
      }

      case "renegotiate_answer": {
        if (!this.pc || !ev.sdp) return;
        try {
          await this.pc.setRemoteDescription({ type: "answer", sdp: ev.sdp });
          await this.flushPendingRemoteCandidates();
          this.render();
        } catch (e) {
          this.callbacks.onLog("warn", `Renegotiate answer error: ${String(e)}`);
        }
        break;
      }

      case "media_state": {
        if (ev.audio_muted !== null) this.remoteMuted = Boolean(ev.audio_muted);
        if (ev.video_enabled !== null) {
          this.remoteVideoEnabled = Boolean(ev.video_enabled);
          if (this.remoteVideoEnabled) this.callKind = "video";
        }
        if (ev.screen_sharing !== null) {
          const wasSharing = this.remoteScreenSharing;
          this.remoteScreenSharing = Boolean(ev.screen_sharing);
          if (this.remoteScreenSharing && !wasSharing) {
            this.fitContain = true;
            this.callKind = "video";
            this.callbacks.onLog("info", `@${ev.from_callsign} started sharing their screen.`);
          } else if (!this.remoteScreenSharing && wasSharing) {
            this.callbacks.onLog("info", `@${ev.from_callsign} stopped sharing their screen.`);
            if (this.remoteRole === "controller" || this.remoteRole === "requesting") {
              this.remoteRole = "none";
              this.showRemoteTextPad = false;
            }
          }
        }
        this.render();
        break;
      }

      // --- Consensual Remote Control Signaling ---

      case "remote_request": {
        if (this.phase !== "active") return;
        this.incomingRemoteRequest = true;
        this.minimized = false;
        this.playShortTone(780, 0.14);
        window.DumpAndroidHaptics?.trigger("click");
        this.callbacks.onLog(
          "warn",
          `@${ev.from_callsign} is requesting permission to remotely control your device.`
        );
        this.render();
        break;
      }

      case "remote_accept": {
        if (this.remoteRole !== "requesting" && this.remoteRole !== "controller") return;
        this.remoteRole = "controller";
        this.remoteHostPlatform = ev.reason || "desktop";
        this.fitContain = true;
        this.minimized = false;
        this.playShortTone(880, 0.1);
        this.callbacks.onLog(
          "ok",
          `@${ev.from_callsign} granted remote control (${this.remoteHostPlatform}). Click or tap their screen to control.`
        );
        this.render();
        break;
      }

      case "remote_deny": {
        if (this.remoteRole === "requesting") {
          this.remoteRole = "none";
          const msg = ev.reason ? ` (${ev.reason})` : "";
          this.callbacks.onLog("warn", `@${ev.from_callsign} declined remote control${msg}.`);
          this.render();
        }
        break;
      }

      case "remote_revoke": {
        const had = this.remoteRole !== "none" || this.incomingRemoteRequest;
        this.clearHostRemoteConsent();
        this.remoteRole = "none";
        this.incomingRemoteRequest = false;
        this.showRemoteTextPad = false;
        if (had) {
          this.callbacks.onLog("info", `Remote control stopped by @${ev.from_callsign}.`);
          this.render();
        }
        break;
      }

      case "remote_input": {
        if (this.remoteRole === "host" && ev.remote_payload) {
          this.dispatchIncomingRemoteInput(ev.remote_payload);
        }
        break;
      }

      case "reject": {
        const who = this.peer ? `@${this.peer.callsign}` : "Peer";
        this.callbacks.onLog("info", `${who} declined the call.`);
        this.cleanupResources();
        this.finishCallUi("CALL DECLINED");
        break;
      }

      case "busy": {
        const who = this.peer ? `@${this.peer.callsign}` : "Peer";
        this.callbacks.onLog("warn", `${who} is busy on another call.`);
        this.cleanupResources();
        this.finishCallUi("USER BUSY");
        break;
      }

      case "hangup": {
        const dur = this.connectedAtMs
          ? formatDuration((Date.now() - this.connectedAtMs) / 1000)
          : null;
        const who = this.peer ? `@${this.peer.callsign}` : "Peer";
        if (ev.reason === "no_answer" && !dur) {
          this.callbacks.onLog("info", `Missed call from ${who}.`);
          this.cleanupResources();
          this.finishCallUi("MISSED CALL");
        } else {
          this.callbacks.onLog("info", dur ? `Call with ${who} ended (${dur}).` : `${who} ended the call.`);
          this.cleanupResources();
          this.finishCallUi(dur ? `CALL ENDED · ${dur}` : "CALL ENDED");
        }
        break;
      }

      default:
        break;
    }
  }

  /**
   * Drains any buffered incoming call offer + ICE candidates received while Android was in the
   * background / closed, and optionally auto-answers if the user tapped ANSWER on the notification.
   */
  public async hydratePendingIncomingCall(autoAnswerCallId?: string | null): Promise<void> {
    try {
      const signals = await dumpApi.takePendingIncomingCall();
      for (const sig of signals) {
        await this.handleSignal(sig);
      }
    } catch {
      // ignore
    }
    if (autoAnswerCallId !== undefined && autoAnswerCallId !== null) {
      if (
        this.phase === "incoming" &&
        this.callId &&
        (autoAnswerCallId === "" || this.callId === autoAnswerCallId)
      ) {
        await this.acceptIncoming(false);
      }
    }
  }

  /** Handles an Android notification tap (ANSWER or OPEN) for an incoming call. */
  public async handleAndroidNotificationAction(action: string, callId: string): Promise<void> {
    window.DumpAndroidCall?.cancelIncomingCallNotification?.();
    await this.hydratePendingIncomingCall(action === "answer" ? callId : null);
  }

  /** Accepts the current incoming call (optionally as audio-only even if offered video). */
  public async acceptIncoming(audioOnly = false): Promise<void> {
    window.DumpAndroidCall?.cancelIncomingCallNotification?.();
    if (this.phase !== "incoming" || !this.callId || !this.peer || !this.pendingOfferSdp) {
      return;
    }
    this.stopTones();
    this.clearRingTimeout();

    const wantVideo = !audioOnly && this.callKind === "video";
    this.phase = "connecting";
    this.statusText = "CONNECTING [E2EE]...";
    this.speakerOn = this.callKind === "video";
    this.facingMode = "user";
    this.render();

    const myCallId = this.callId;
    const stream = await this.acquireLocalMedia(wantVideo);
    if (this.callId !== myCallId || !this.isBusy()) {
      if (stream) {
        for (const t of stream.getTracks()) {
          try { t.stop(); } catch { /* ignore */ }
        }
      }
      return;
    }
    if (!stream) {
      this.callbacks.onLog("err", "Microphone permission denied — could not answer call.");
      await this.declineIncoming();
      return;
    }

    const hasVideo = stream.getVideoTracks().length > 0;
    this.localStream = stream;
    this.localMuted = false;
    this.localVideoEnabled = hasVideo;
    if (wantVideo && !hasVideo) {
      this.callbacks.onLog("warn", "Camera unavailable — answering with voice only.");
    }
    this.attachLocalVideo();
    window.DumpAndroidCall?.startCallMode(this.speakerOn);

    try {
      const pc = this.createPeerConnection();
      for (const track of stream.getTracks()) {
        pc.addTrack(track, stream);
      }

      await pc.setRemoteDescription({ type: "offer", sdp: this.pendingOfferSdp });
      this.pendingOfferSdp = null;

      const answer = await pc.createAnswer();
      await pc.setLocalDescription(answer);

      await dumpApi.sendCallSignal({
        peer_user_id: this.peer.userId,
        target_device_id: this.remoteDeviceId,
        sync_own_devices: false,
        call_id: this.callId,
        kind: "answer",
        call_kind: this.callKind,
        sdp: answer.sdp ?? "",
        audio_muted: this.localMuted,
        video_enabled: this.localVideoEnabled,
        screen_sharing: false,
      });

      void dumpApi
        .sendCallSignal({
          peer_user_id: this.peer.userId,
          target_device_id: null,
          sync_own_devices: true,
          call_id: this.callId,
          kind: "answered_elsewhere",
        })
        .catch(() => {});

      await this.flushPendingRemoteCandidates();
      await this.flushPendingLocalCandidates();
      this.render();
    } catch (e) {
      this.callbacks.onLog("err", `Failed to answer call: ${String(e)}`);
      await this.hangup("error", "ANSWER FAILED");
    }
  }

  /** Declines an incoming call and stops ringing on own other devices. */
  public async declineIncoming(): Promise<void> {
    window.DumpAndroidCall?.cancelIncomingCallNotification?.();
    if (!this.callId || !this.peer) {
      this.cleanupResources();
      this.phase = "idle";
      this.render();
      return;
    }
    const callId = this.callId;
    const peerUserId = this.peer.userId;
    const targetDeviceId = this.remoteDeviceId;

    this.cleanupResources();
    this.finishCallUi("DECLINED");

    void dumpApi
      .sendCallSignal({
        peer_user_id: peerUserId,
        target_device_id: targetDeviceId,
        sync_own_devices: true,
        call_id: callId,
        kind: "reject",
        reason: "declined",
      })
      .catch(() => {});
  }

  /** Hangs up or cancels the active/outgoing call. */
  public async hangup(reason = "hangup", displayLabel?: string): Promise<void> {
    window.DumpAndroidCall?.cancelIncomingCallNotification?.();
    if (this.phase === "idle" || this.phase === "ended") return;
    if (this.phase === "incoming") {
      await this.declineIncoming();
      return;
    }

    const callId = this.callId;
    const peerUserId = this.peer?.userId ?? null;
    const targetDeviceId = this.remoteDeviceId;
    const peerCallsign = this.peer?.callsign ?? "peer";
    const dur = this.connectedAtMs
      ? formatDuration((Date.now() - this.connectedAtMs) / 1000)
      : null;

    this.cleanupResources();
    this.playShortTone(320, 0.08);
    this.callbacks.onLog(
      "info",
      dur ? `Call with @${peerCallsign} ended (${dur}).` : `Cancelled call to @${peerCallsign}.`
    );
    this.finishCallUi(displayLabel ?? (dur ? `CALL ENDED · ${dur}` : "CALL CANCELLED"));

    if (callId && peerUserId) {
      void dumpApi
        .sendCallSignal({
          peer_user_id: peerUserId,
          target_device_id: targetDeviceId,
          sync_own_devices: true,
          call_id: callId,
          kind: "hangup",
          reason,
        })
        .catch(() => {});
    }
  }

  // --- Mute, Camera, Flip, Speaker ---

  public toggleMute(): void {
    if (!this.localStream) return;
    this.localMuted = !this.localMuted;
    for (const track of this.localStream.getAudioTracks()) {
      track.enabled = !this.localMuted;
    }
    window.DumpAndroidHaptics?.trigger("tick");
    void this.sendMediaState();
    this.render();
  }

  private getVideoSender(): RTCRtpSender | null {
    if (!this.pc) return null;
    const byTrack = this.pc.getSenders().find((s) => s.track?.kind === "video");
    if (byTrack) return byTrack;
    const byTransceiver = this.pc
      .getTransceivers()
      .find((t) => t.receiver.track?.kind === "video");
    return byTransceiver?.sender ?? null;
  }

  /** Stops and releases all local camera hardware tracks so the camera LED turns OFF immediately. */
  private async stopLocalCameraTracks(): Promise<void> {
    if (this.localStream) {
      for (const track of this.localStream.getVideoTracks()) {
        try {
          track.stop();
        } catch {
          // Ignore
        }
        this.localStream.removeTrack(track);
      }
    }
    if (!this.localScreenSharing) {
      const videoSender = this.getVideoSender();
      if (videoSender) {
        await videoSender.replaceTrack(null).catch(() => {});
      }
      this.localVideoEl.srcObject = null;
    }
    this.localVideoEnabled = false;
  }

  public async toggleCamera(): Promise<void> {
    if (!this.localStream || !this.pc) return;
    window.DumpAndroidHaptics?.trigger("tick");

    // If currently screen sharing, stop screen share first before toggling camera
    if (this.localScreenSharing) {
      await this.stopScreenShare(false);
    }

    // Turning camera OFF -> fully stop hardware track so camera LED turns off!
    if (this.localVideoEnabled || this.localStream.getVideoTracks().length > 0) {
      await this.stopLocalCameraTracks();
      void this.sendMediaState();
      this.render();
      return;
    }

    if (!this.remoteDeviceId) {
      this.callbacks.onLog("info", "Wait until the call connects to switch to video.");
      return;
    }

    const myCallId = this.callId;
    try {
      const camStream = await this.acquireCameraOnly();
      if (this.callId !== myCallId || !this.isBusy()) {
        if (camStream) {
          for (const t of camStream.getTracks()) {
            try { t.stop(); } catch { /* ignore */ }
          }
        }
        return;
      }
      if (!camStream) {
        this.callbacks.onLog("warn", "Could not access camera.");
        return;
      }
      const videoTrack = camStream.getVideoTracks()[0];
      if (!videoTrack) return;

      this.localStream.addTrack(videoTrack);
      await this.attachOrRenegotiateVideoTrack(videoTrack, this.localStream);
      this.localVideoEnabled = true;
      this.callKind = "video";
      this.speakerOn = true;
      window.DumpAndroidCall?.setSpeakerphone(true);
      this.attachLocalVideo();
      void this.sendMediaState();
      this.render();
    } catch (e) {
      this.callbacks.onLog("warn", `Could not enable camera: ${String(e)}`);
    }
  }

  public async flipCamera(): Promise<void> {
    if (!this.localStream || !this.pc || !this.localVideoEnabled || this.localScreenSharing) return;
    window.DumpAndroidHaptics?.trigger("tick");

    const nextFacing: "user" | "environment" =
      this.facingMode === "user" ? "environment" : "user";
    const videoSender = this.getVideoSender();
    const oldTracks = this.localStream.getVideoTracks();
    for (const t of oldTracks) {
      t.stop();
      this.localStream.removeTrack(t);
    }

    this.facingMode = nextFacing;
    try {
      const camStream = await this.acquireCameraOnly();
      const newTrack = camStream?.getVideoTracks()[0];
      if (!newTrack) {
        this.localVideoEnabled = false;
        this.render();
        return;
      }
      this.localStream.addTrack(newTrack);
      if (videoSender) {
        await videoSender.replaceTrack(newTrack);
      } else {
        await this.attachOrRenegotiateVideoTrack(newTrack, this.localStream);
      }
      this.attachLocalVideo();
      this.render();
    } catch (e) {
      this.callbacks.onLog("warn", `Camera flip failed: ${String(e)}`);
    }
  }

  public toggleSpeaker(): void {
    this.speakerOn = !this.speakerOn;
    window.DumpAndroidHaptics?.trigger("tick");
    window.DumpAndroidCall?.setSpeakerphone(this.speakerOn);
    this.render();
  }

  public toggleMinimize(): void {
    this.minimized = !this.minimized;
    this.render();
  }

  // --- Screen Sharing (Windows getDisplayMedia, macOS ScreenCaptureKit, Android MediaProjection) ---

  public async toggleScreenShare(): Promise<void> {
    if (this.phase !== "active" || !this.pc || !this.remoteDeviceId) {
      this.callbacks.onLog("info", "Wait until the call connects to share your screen.");
      return;
    }
    window.DumpAndroidHaptics?.trigger("tick");
    if (this.localScreenSharing) {
      await this.stopScreenShare(true);
    } else {
      await this.startScreenShare();
    }
  }

  private async startScreenShare(): Promise<boolean> {
    if (!this.pc || !this.localStream || !this.remoteDeviceId) return false;
    if (this.localScreenSharing || this.screenShareStarting) return true;
    this.screenShareStarting = true;

    try {
      this.cameraWasOnBeforeShare = this.localVideoEnabled;
      let stream: MediaStream | null = null;

      if (window.DumpAndroidScreen) {
        stream = await this.acquireAndroidScreenStream();
      } else if (detectLocalPlatform() === "macos") {
        // On macOS, use native ScreenCaptureKit directly so capture matches CGMainDisplayID()
        // for remote control coordinates and avoids WKWebView getDisplayMedia quirks.
        stream = await this.acquireMacosNativeScreenStream();
      } else {
        // Standard getDisplayMedia (works natively on Windows WebView2)
        stream = await this.acquireBrowserDisplayStream();
      }

      if (!stream) {
        return false;
      }

      const screenTrack = stream.getVideoTracks()[0];
      if (!screenTrack) {
        this.teardownScreenCapture();
        return false;
      }

      this.screenStream = stream;
      this.localScreenSharing = true;
      this.callKind = "video";

      // Fully stop local camera hardware while sharing screen so camera LED turns off
      await this.stopLocalCameraTracks();

      screenTrack.onended = () => {
        if (this.localScreenSharing) {
          void this.stopScreenShare(true);
        }
      };

      try {
        await this.attachOrRenegotiateVideoTrack(screenTrack, stream);
        this.localVideoEl.srcObject = stream;
        this.localVideoEl.classList.remove("mirror");
        void this.localVideoEl.play().catch(() => {});
        void this.sendMediaState();
        this.callbacks.onLog("ok", "Screen sharing started.");
        this.render();
        return true;
      } catch (e) {
        this.callbacks.onLog("err", `Screen share error: ${String(e)}`);
        this.teardownScreenCapture();
        this.localScreenSharing = false;
        this.render();
        return false;
      }
    } finally {
      this.screenShareStarting = false;
    }
  }

  private async stopScreenShare(restoreCamera: boolean): Promise<void> {
    if (!this.localScreenSharing) return;

    // Immediately revoke remote control if we were hosting!
    if (this.remoteRole === "host") {
      await this.stopRemoteControl();
    }

    this.localScreenSharing = false;
    this.teardownScreenCapture();

    if (restoreCamera && this.cameraWasOnBeforeShare && this.pc && this.localStream) {
      const camStream = await this.acquireCameraOnly();
      const camTrack = camStream?.getVideoTracks()[0] ?? null;
      if (camTrack && this.phase === "active") {
        this.localStream.addTrack(camTrack);
        this.localVideoEnabled = true;
        await this.attachOrRenegotiateVideoTrack(camTrack, this.localStream).catch(() => {});
        this.attachLocalVideo();
      } else {
        if (camTrack) {
          try { camTrack.stop(); } catch { /* ignore */ }
        }
        await this.stopLocalCameraTracks();
      }
    } else {
      await this.stopLocalCameraTracks();
    }

    void this.sendMediaState();
    this.callbacks.onLog("info", "Screen sharing stopped.");
    this.render();
  }

  private async acquireBrowserDisplayStream(): Promise<MediaStream | null> {
    if (!navigator.mediaDevices || typeof navigator.mediaDevices.getDisplayMedia !== "function") {
      return null;
    }
    try {
      const stream = await navigator.mediaDevices.getDisplayMedia({
        video: {
          frameRate: { ideal: 24, max: 30 },
          width: { max: 1920 },
          height: { max: 1080 },
        },
        audio: false,
      });
      this.screenNativeMode = "browser";
      return stream;
    } catch (e) {
      if (detectLocalPlatform() !== "macos") {
        this.callbacks.onLog("warn", `Screen share cancelled or unavailable: ${String(e)}`);
      }
      return null;
    }
  }

  private ensureScreenCanvasStream(fps: number): MediaStream | null {
    if (!this.screenCanvas) {
      this.screenCanvas = document.createElement("canvas");
      this.screenCanvas.width = 1280;
      this.screenCanvas.height = 720;
      this.screenCanvasCtx = this.screenCanvas.getContext("2d");
    }
    if (this.screenCanvasCtx) {
      this.screenCanvasCtx.fillStyle = "#080e0a";
      this.screenCanvasCtx.fillRect(0, 0, this.screenCanvas.width, this.screenCanvas.height);
    }
    if (typeof this.screenCanvas.captureStream !== "function") {
      this.callbacks.onLog("err", "Canvas stream capture is not supported in this WebView.");
      return null;
    }
    return this.screenCanvas.captureStream(fps);
  }

  private drawScreenFrame(dataUrl: string, width: number, height: number): void {
    if (!this.screenCanvas || !this.screenCanvasCtx || this.screenFrameBusy) return;
    this.screenFrameBusy = true;
    const img = new Image();
    img.onload = () => {
      if (this.screenCanvas && this.screenCanvasCtx) {
        const w = width || img.naturalWidth || 1280;
        const h = height || img.naturalHeight || 720;
        if (this.screenCanvas.width !== w || this.screenCanvas.height !== h) {
          this.screenCanvas.width = w;
          this.screenCanvas.height = h;
        }
        this.screenCanvasCtx.drawImage(img, 0, 0, w, h);
      }
      this.screenFrameBusy = false;
    };
    img.onerror = () => {
      this.screenFrameBusy = false;
    };
    img.src = dataUrl;
  }

  private async acquireMacosNativeScreenStream(): Promise<MediaStream | null> {
    try {
      const canvasStream = this.ensureScreenCanvasStream(15);
      if (!canvasStream) return null;

      this.screenFrameUnlisten = await dumpApi.onScreenFrame((frame) => {
        this.drawScreenFrame(frame.data_url, frame.width, frame.height);
      });
      await dumpApi.startNativeScreenShare();
      this.screenNativeMode = "macos";
      return canvasStream;
    } catch (e) {
      this.teardownScreenCapture();
      this.callbacks.onLog("err", String(e));
      return null;
    }
  }

  private async acquireAndroidScreenStream(): Promise<MediaStream | null> {
    if (!window.DumpAndroidScreen) return null;
    const canvasStream = this.ensureScreenCanvasStream(12);
    if (!canvasStream) return null;

    return await new Promise<MediaStream | null>((resolve) => {
      let settled = false;
      const done = (res: MediaStream | null) => {
        if (settled) return;
        settled = true;
        window.__dumpAndroidScreenResult = undefined;
        resolve(res);
      };

      window.__dumpAndroidScreenResult = (ok: boolean, err: string) => {
        if (!ok) {
          this.callbacks.onLog("warn", err || "Screen share cancelled.");
          this.teardownScreenCapture();
          done(null);
          return;
        }
        this.screenNativeMode = "android";
        done(canvasStream);
      };

      window.__dumpAndroidScreenFrame = (b64: string, w: number, h: number) => {
        this.drawScreenFrame(`data:image/jpeg;base64,${b64}`, w, h);
      };

      window.__dumpAndroidScreenStopped = () => {
        if (this.localScreenSharing) {
          void this.stopScreenShare(true);
        }
      };

      window.DumpAndroidScreen?.startScreenShare();
    });
  }

  private teardownScreenCapture(): void {
    if (this.screenFrameUnlisten) {
      this.screenFrameUnlisten();
      this.screenFrameUnlisten = null;
    }
    if (this.screenNativeMode === "macos") {
      void dumpApi.stopNativeScreenShare().catch(() => {});
    } else if (this.screenNativeMode === "android") {
      window.DumpAndroidScreen?.stopScreenShare();
      window.__dumpAndroidScreenFrame = undefined;
      window.__dumpAndroidScreenStopped = undefined;
    }
    this.screenNativeMode = "none";
    this.screenFrameBusy = false;

    if (this.screenStream) {
      for (const t of this.screenStream.getTracks()) {
        t.onended = null;
        try {
          t.stop();
        } catch {
          // Ignore
        }
      }
      this.screenStream = null;
    }
  }

  private async attachOrRenegotiateVideoTrack(
    videoTrack: MediaStreamTrack,
    stream: MediaStream
  ): Promise<void> {
    if (!this.pc || !this.peer || !this.remoteDeviceId || !this.callId) return;
    const videoTransceiver = this.pc
      .getTransceivers()
      .find((t) => t.sender.track?.kind === "video" || t.receiver.track?.kind === "video");
    if (videoTransceiver) {
      await videoTransceiver.sender.replaceTrack(videoTrack);
      const needsRenegotiate =
        videoTransceiver.direction !== "sendrecv" && videoTransceiver.direction !== "sendonly";
      if (!needsRenegotiate) {
        return;
      }
      videoTransceiver.direction = "sendrecv";
    } else {
      this.pc.addTrack(videoTrack, stream);
    }
    const offer = await this.pc.createOffer();
    await this.pc.setLocalDescription(offer);
    await dumpApi.sendCallSignal({
      peer_user_id: this.peer.userId,
      target_device_id: this.remoteDeviceId,
      sync_own_devices: false,
      call_id: this.callId,
      kind: "renegotiate_offer",
      call_kind: "video",
      sdp: offer.sdp ?? "",
      audio_muted: this.localMuted,
      video_enabled: true,
      screen_sharing: this.localScreenSharing,
    });
  }

  // --- Consensual Remote Control ---

  public async requestRemoteControl(): Promise<void> {
    if (this.phase !== "active" || !this.callId || !this.peer || !this.remoteDeviceId) {
      this.callbacks.onLog("info", "Connect a call first before requesting remote control.");
      return;
    }
    if (this.remoteRole === "controller" || this.remoteRole === "host") {
      await this.stopRemoteControl();
      return;
    }
    if (this.remoteRole === "requesting") return;

    this.remoteRole = "requesting";
    this.callbacks.onLog(
      "info",
      `Requested remote control of @${this.peer.callsign}'s device — waiting for their consent...`
    );
    this.render();

    try {
      await dumpApi.sendCallSignal({
        peer_user_id: this.peer.userId,
        target_device_id: this.remoteDeviceId,
        sync_own_devices: false,
        call_id: this.callId,
        kind: "remote_request",
      });
    } catch (e) {
      this.remoteRole = "none";
      this.callbacks.onLog("err", `Remote request failed: ${String(e)}`);
      this.render();
    }
  }

  public async respondRemoteRequest(allow: boolean): Promise<void> {
    if (!this.callId || !this.peer || !this.remoteDeviceId) {
      this.incomingRemoteRequest = false;
      this.render();
      return;
    }

    if (!allow) {
      this.incomingRemoteRequest = false;
      this.clearHostRemoteConsent();
      this.render();
      void dumpApi
        .sendCallSignal({
          peer_user_id: this.peer.userId,
          target_device_id: this.remoteDeviceId,
          sync_own_devices: false,
          call_id: this.callId,
          kind: "remote_deny",
          reason: "declined",
        })
        .catch(() => {});
      this.callbacks.onLog("info", `Denied remote control request from @${this.peer.callsign}.`);
      return;
    }

    // Verify OS-level Accessibility / Remote Input permission BEFORE enabling consent!
    const platform = detectLocalPlatform();
    if (platform === "android") {
      const enabled = Boolean(window.DumpAndroidRemote?.isControlEnabled());
      if (!enabled) {
        window.DumpAndroidRemote?.openAccessibilitySettings();
        this.callbacks.onLog(
          "warn",
          "Enable \"Dump Remote Control\" in Android Accessibility Settings, then tap ALLOW CONTROL again."
        );
        return;
      }
      window.DumpAndroidRemote?.setConsent(true, this.peer.callsign);
    } else {
      try {
        const granted = await dumpApi.checkRemoteControlPermission(true);
        if (!granted) {
          this.callbacks.onLog(
            "warn",
            "Accessibility permission required. Enable Dump in macOS System Settings → Privacy & Security → Accessibility, then click ALLOW CONTROL again."
          );
          return;
        }
        await dumpApi.setRemoteControlConsent(true, this.peer.callsign);
      } catch (e) {
        this.callbacks.onLog("err", `Could not verify remote permission: ${String(e)}`);
        return;
      }
    }

    this.incomingRemoteRequest = false;
    this.remoteRole = "host";

    // Automatically start screen sharing if the host isn't sharing yet so controller can see the screen!
    if (!this.localScreenSharing) {
      void this.startScreenShare();
    }

    void dumpApi
      .sendCallSignal({
        peer_user_id: this.peer.userId,
        target_device_id: this.remoteDeviceId,
        sync_own_devices: false,
        call_id: this.callId,
        kind: "remote_accept",
        reason: platform,
      })
      .catch(() => {});

    this.callbacks.onLog(
      "warn",
      `Remote control GRANTED to @${this.peer.callsign}. Press ESC or click STOP CONTROL at any time to revoke.`
    );
    this.render();
  }

  public async stopRemoteControl(): Promise<void> {
    const had = this.remoteRole !== "none" || this.incomingRemoteRequest;
    this.clearHostRemoteConsent();
    this.remoteRole = "none";
    this.incomingRemoteRequest = false;
    this.showRemoteTextPad = false;
    this.render();

    if (had && this.callId && this.peer && this.remoteDeviceId) {
      this.callbacks.onLog("info", "Remote control stopped.");
      void dumpApi
        .sendCallSignal({
          peer_user_id: this.peer.userId,
          target_device_id: this.remoteDeviceId,
          sync_own_devices: false,
          call_id: this.callId,
          kind: "remote_revoke",
        })
        .catch(() => {});
    }
  }

  private clearHostRemoteConsent(): void {
    window.DumpAndroidRemote?.setConsent(false, "");
    void dumpApi.setRemoteControlConsent(false, null).catch(() => {});
  }

  private bindRemoteDataChannel(dc: RTCDataChannel): void {
    this.remoteDataChannel = dc;
    dc.onmessage = (ev) => {
      if (this.remoteRole === "host" && typeof ev.data === "string") {
        this.dispatchIncomingRemoteInput(ev.data);
      }
    };
    dc.onclose = () => {
      if (this.remoteDataChannel === dc) {
        this.remoteDataChannel = null;
      }
    };
  }

  private sendRemoteInput(ev: RemoteInputEvent): void {
    if (this.remoteRole !== "controller" || !this.callId || !this.peer || !this.remoteDeviceId) {
      return;
    }
    const payload = JSON.stringify(ev);
    if (this.remoteDataChannel && this.remoteDataChannel.readyState === "open") {
      try {
        this.remoteDataChannel.send(payload);
        return;
      } catch {
        // Fall through to signaling fallback
      }
    }
    void dumpApi
      .sendCallSignal({
        peer_user_id: this.peer.userId,
        target_device_id: this.remoteDeviceId,
        sync_own_devices: false,
        call_id: this.callId,
        kind: "remote_input",
        remote_payload: payload,
      })
      .catch(() => {});
  }

  private dispatchIncomingRemoteInput(rawJson: string): void {
    if (this.remoteRole !== "host") return;
    if (window.DumpAndroidRemote) {
      window.DumpAndroidRemote.injectRemoteInput(rawJson);
      return;
    }
    try {
      const parsed = JSON.parse(rawJson) as RemoteInputEvent;
      void dumpApi.injectRemoteInput(parsed).catch(() => {});
    } catch {
      // Ignore malformed payload
    }
  }

  private getNormalizedVideoCoords(
    clientX: number,
    clientY: number
  ): { nx: number; ny: number } | null {
    const rect = this.remoteVideoEl.getBoundingClientRect();
    const vw = this.remoteVideoEl.videoWidth || rect.width;
    const vh = this.remoteVideoEl.videoHeight || rect.height;
    if (!rect.width || !rect.height || !vw || !vh) return null;

    const elRatio = rect.width / rect.height;
    const vidRatio = vw / vh;
    let drawW = rect.width;
    let drawH = rect.height;
    let offX = 0;
    let offY = 0;

    if (this.fitContain) {
      if (vidRatio > elRatio) {
        drawH = rect.width / vidRatio;
        offY = (rect.height - drawH) / 2;
      } else {
        drawW = rect.height * vidRatio;
        offX = (rect.width - drawW) / 2;
      }
    } else {
      if (vidRatio > elRatio) {
        drawW = rect.height * vidRatio;
        offX = (rect.width - drawW) / 2;
      } else {
        drawH = rect.width / vidRatio;
        offY = (rect.height - drawH) / 2;
      }
    }

    const nx = (clientX - rect.left - offX) / drawW;
    const ny = (clientY - rect.top - offY) / drawH;
    if (nx < 0 || nx > 1 || ny < 0 || ny > 1) return null;
    return { nx, ny };
  }

  private handleGlobalKey(ev: KeyboardEvent, action: "down" | "up"): void {
    if (this.phase !== "active") return;

    // Emergency host escape: pressing ESC immediately revokes remote control!
    if (action === "down" && ev.key === "Escape" && this.remoteRole === "host") {
      ev.preventDefault();
      void this.stopRemoteControl();
      return;
    }

    if (this.remoteRole !== "controller" || this.minimized) return;

    // Don't hijack typing inside the remote text pad input itself
    const active = document.activeElement;
    if (active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement) {
      return;
    }

    // Ignore bare modifier keys on their own
    if (ev.key === "Shift" || ev.key === "Control" || ev.key === "Alt" || ev.key === "Meta") {
      return;
    }

    ev.preventDefault();
    ev.stopPropagation();
    this.sendRemoteInput({
      kind: "key",
      action,
      key: ev.key,
      code: ev.code,
      ctrl: ev.ctrlKey,
      alt: ev.altKey,
      shift: ev.shiftKey,
      meta: ev.metaKey,
    });
  }

  private async sendMediaState(): Promise<void> {
    if (!this.callId || !this.peer || !this.remoteDeviceId) return;
    try {
      await dumpApi.sendCallSignal({
        peer_user_id: this.peer.userId,
        target_device_id: this.remoteDeviceId,
        sync_own_devices: false,
        call_id: this.callId,
        kind: "media_state",
        audio_muted: this.localMuted,
        video_enabled: this.localVideoEnabled || this.localScreenSharing,
        screen_sharing: this.localScreenSharing,
      });
    } catch {
      // Ignore transient signaling errors
    }
  }

  private createPeerConnection(): RTCPeerConnection {
    const pc = new RTCPeerConnection(RTC_CONFIG);
    this.pc = pc;
    this.remoteAudioStream = new MediaStream();
    this.remoteVideoStream = new MediaStream();
    this.hasRemoteVideoTrack = false;

    pc.ondatachannel = (ev) => {
      if (ev.channel.label === "dump-remote") {
        this.bindRemoteDataChannel(ev.channel);
      }
    };

    pc.onicecandidate = (ev) => {
      if (!ev.candidate || !this.callId || !this.peer) return;
      const candInit: RTCIceCandidateInit = {
        candidate: ev.candidate.candidate,
        sdpMid: ev.candidate.sdpMid ?? undefined,
        sdpMLineIndex: ev.candidate.sdpMLineIndex ?? undefined,
      };
      if (this.remoteDeviceId) {
        void this.sendIceCandidate(candInit);
      } else {
        this.pendingLocalCandidates.push(candInit);
      }
    };

    pc.ontrack = (ev) => {
      const track = ev.track;
      if (track.kind === "audio") {
        for (const existing of this.remoteAudioStream.getAudioTracks()) {
          if (existing.id !== track.id) this.remoteAudioStream.removeTrack(existing);
        }
        this.remoteAudioStream.addTrack(track);
        this.remoteAudioEl.srcObject = this.remoteAudioStream;
        void this.remoteAudioEl.play().catch(() => {});
      } else if (track.kind === "video") {
        for (const existing of this.remoteVideoStream.getVideoTracks()) {
          if (existing.id !== track.id) this.remoteVideoStream.removeTrack(existing);
        }
        this.remoteVideoStream.addTrack(track);
        this.hasRemoteVideoTrack = true;
        this.remoteVideoEnabled = true;
        this.callKind = "video";
        this.remoteVideoEl.srcObject = this.remoteVideoStream;
        void this.remoteVideoEl.play().catch(() => {});
        track.onended = () => {
          this.remoteVideoStream.removeTrack(track);
          this.hasRemoteVideoTrack = this.remoteVideoStream.getVideoTracks().length > 0;
          this.render();
        };
        track.onunmute = () => {
          this.hasRemoteVideoTrack = true;
          void this.remoteVideoEl.play().catch(() => {});
          this.render();
        };
        this.render();
      }
    };

    pc.oniceconnectionstatechange = () => {
      const st = pc.iceConnectionState;
      if (st === "connected" || st === "completed") {
        this.onMediaConnected();
      } else if (st === "disconnected") {
        this.statusText = "RECONNECTING...";
        this.render();
        this.clearReconnectTimeout();
        this.reconnectTimeout = window.setTimeout(() => {
          if (this.pc === pc && pc.iceConnectionState === "disconnected") {
            if (this.isCaller && !this.iceRestartAttempted) {
              void this.attemptIceRestart();
            } else {
              void this.hangup("disconnected", "CONNECTION LOST");
            }
          }
        }, 5000);
      } else if (st === "failed") {
        if (this.isCaller && !this.iceRestartAttempted) {
          void this.attemptIceRestart();
        } else {
          void this.hangup("failed", "CONNECTION FAILED");
        }
      }
    };

    pc.onconnectionstatechange = () => {
      if (pc.connectionState === "connected") {
        this.onMediaConnected();
      } else if (pc.connectionState === "failed") {
        if (this.isCaller && !this.iceRestartAttempted) {
          void this.attemptIceRestart();
        } else {
          void this.hangup("failed", "CONNECTION FAILED");
        }
      }
    };

    return pc;
  }

  private onMediaConnected(): void {
    this.clearReconnectTimeout();
    this.clearRingTimeout();
    this.stopTones();
    const wasActive = this.phase === "active";
    this.phase = "active";
    this.statusText = "E2EE · P2P";
    this.iceRestartAttempted = false;

    if (!this.connectedAtMs) {
      this.connectedAtMs = Date.now();
      this.playShortTone(660, 0.08);
      this.startDurationClock();
    }

    void this.remoteAudioEl.play().catch(() => {});
    if (this.hasRemoteVideoTrack) {
      void this.remoteVideoEl.play().catch(() => {});
    }

    if (!wasActive) {
      this.render();
    } else {
      const stEl = this.container.querySelector(".call-status-pill");
      if (stEl) stEl.textContent = this.statusText;
    }
  }

  private async attemptIceRestart(): Promise<void> {
    if (!this.pc || !this.callId || !this.peer || !this.remoteDeviceId) return;
    this.iceRestartAttempted = true;
    this.statusText = "RECONNECTING ICE...";
    this.render();
    try {
      const offer = await this.pc.createOffer({ iceRestart: true });
      await this.pc.setLocalDescription(offer);
      await dumpApi.sendCallSignal({
        peer_user_id: this.peer.userId,
        target_device_id: this.remoteDeviceId,
        sync_own_devices: false,
        call_id: this.callId,
        kind: "renegotiate_offer",
        call_kind: this.callKind,
        sdp: offer.sdp ?? "",
        audio_muted: this.localMuted,
        video_enabled: this.localVideoEnabled || this.localScreenSharing,
        screen_sharing: this.localScreenSharing,
      });
    } catch {
      void this.hangup("failed", "CONNECTION FAILED");
    }
  }

  private async sendIceCandidate(cand: RTCIceCandidateInit): Promise<void> {
    if (!this.callId || !this.peer || !this.remoteDeviceId || !cand.candidate) return;
    try {
      await dumpApi.sendCallSignal({
        peer_user_id: this.peer.userId,
        target_device_id: this.remoteDeviceId,
        sync_own_devices: false,
        call_id: this.callId,
        kind: "ice_candidate",
        candidate: cand.candidate,
        sdp_mid: cand.sdpMid ?? null,
        sdp_mline_index: cand.sdpMLineIndex ?? null,
      });
    } catch {
      // Ignore transient errors
    }
  }

  private async flushPendingLocalCandidates(): Promise<void> {
    if (!this.remoteDeviceId) return;
    const queued = this.pendingLocalCandidates.splice(0);
    for (const c of queued) {
      await this.sendIceCandidate(c);
    }
  }

  private async flushPendingRemoteCandidates(): Promise<void> {
    if (!this.pc || !this.pc.remoteDescription) return;
    const queued = this.pendingRemoteCandidates.splice(0);
    for (const c of queued) {
      try {
        await this.pc.addIceCandidate(c);
      } catch {
        // Ignore stale candidates
      }
    }
  }

  private async acquireLocalMedia(withVideo: boolean): Promise<MediaStream | null> {
    if (!navigator.mediaDevices || typeof navigator.mediaDevices.getUserMedia !== "function") {
      this.callbacks.onLog("err", "Media devices API is not available on this device.");
      return null;
    }
    const audioOpts: MediaTrackConstraints = {
      echoCancellation: true,
      noiseSuppression: true,
      autoGainControl: true,
    };
    if (!withVideo) {
      try {
        return await navigator.mediaDevices.getUserMedia({ audio: audioOpts, video: false });
      } catch {
        try {
          return await navigator.mediaDevices.getUserMedia({ audio: true, video: false });
        } catch (e) {
          this.callbacks.onLog("err", `Microphone permission error: ${String(e)}`);
          return null;
        }
      }
    }

    const videoAttempts: (MediaTrackConstraints | boolean)[] = [
      {
        facingMode: this.facingMode,
        width: { ideal: 1280, max: 1280 },
        height: { ideal: 720, max: 720 },
        frameRate: { ideal: 30, max: 30 },
      },
      { facingMode: this.facingMode },
      true,
    ];
    for (const videoOpt of videoAttempts) {
      try {
        return await navigator.mediaDevices.getUserMedia({ audio: audioOpts, video: videoOpt });
      } catch {
        // Try next constraint
      }
    }
    try {
      return await navigator.mediaDevices.getUserMedia({ audio: audioOpts, video: false });
    } catch (e) {
      this.callbacks.onLog("err", `Camera/microphone error: ${String(e)}`);
      return null;
    }
  }

  private async acquireCameraOnly(): Promise<MediaStream | null> {
    if (!navigator.mediaDevices?.getUserMedia) return null;
    const attempts: (MediaTrackConstraints | boolean)[] = [
      {
        facingMode: this.facingMode,
        width: { ideal: 1280, max: 1280 },
        height: { ideal: 720, max: 720 },
        frameRate: { ideal: 30, max: 30 },
      },
      { facingMode: this.facingMode },
      true,
    ];
    for (const v of attempts) {
      try {
        return await navigator.mediaDevices.getUserMedia({ audio: false, video: v });
      } catch {
        // Try next
      }
    }
    return null;
  }

  private attachLocalVideo(): void {
    if (this.localScreenSharing && this.screenStream) {
      this.localVideoEl.srcObject = this.screenStream;
      this.localVideoEl.classList.remove("mirror");
      void this.localVideoEl.play().catch(() => {});
    } else if (
      this.localStream &&
      this.localVideoEnabled &&
      this.localStream.getVideoTracks().length > 0
    ) {
      this.localVideoEl.srcObject = this.localStream;
      this.localVideoEl.classList.toggle("mirror", this.facingMode === "user");
      void this.localVideoEl.play().catch(() => {});
    } else {
      this.localVideoEl.srcObject = null;
    }
  }

  // --- Web Audio Synthesizer ---

  private getAudioCtx(): AudioContext | null {
    try {
      const Ctx =
        window.AudioContext ||
        (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
      if (!Ctx) return null;
      if (!this.audioCtx) {
        this.audioCtx = new Ctx();
      }
      if (this.audioCtx.state === "suspended") {
        void this.audioCtx.resume().catch(() => {});
      }
      return this.audioCtx;
    } catch {
      return null;
    }
  }

  private playTonePair(freqA: number, freqB: number, durationSec: number, gainPeak: number): void {
    const ctx = this.getAudioCtx();
    if (!ctx) return;
    try {
      const now = ctx.currentTime;
      const gain = ctx.createGain();
      gain.gain.setValueAtTime(0.0001, now);
      gain.gain.exponentialRampToValueAtTime(gainPeak, now + 0.02);
      gain.gain.setValueAtTime(gainPeak, now + Math.max(0.03, durationSec - 0.04));
      gain.gain.exponentialRampToValueAtTime(0.0001, now + durationSec);
      gain.connect(ctx.destination);

      const oscA = ctx.createOscillator();
      oscA.type = "sine";
      oscA.frequency.setValueAtTime(freqA, now);
      oscA.connect(gain);
      oscA.start(now);
      oscA.stop(now + durationSec + 0.02);

      if (freqB > 0) {
        const oscB = ctx.createOscillator();
        oscB.type = "sine";
        oscB.frequency.setValueAtTime(freqB, now);
        oscB.connect(gain);
        oscB.start(now);
        oscB.stop(now + durationSec + 0.02);
      }
    } catch {
      // Ignore autoplay errors
    }
  }

  private playShortTone(freq: number, durationSec: number): void {
    this.playTonePair(freq, 0, durationSec, 0.05);
  }

  private clearToneInterval(): void {
    if (this.toneInterval !== null) {
      window.clearInterval(this.toneInterval);
      this.toneInterval = null;
    }
  }

  private startRingbackTone(): void {
    this.clearToneInterval();
    const burst = () => {
      if (this.phase !== "outgoing") return;
      this.playTonePair(440, 480, 0.9, 0.03);
    };
    burst();
    this.toneInterval = window.setInterval(burst, 3200);
  }

  private startIncomingRingtone(): void {
    this.clearToneInterval();
    // On Android, native DumpNotificationHelper already plays the looping system ringtone & vibration.
    if (window.DumpAndroidCall) {
      return;
    }
    const chime = () => {
      if (this.phase !== "incoming") return;
      this.playTonePair(659.25, 987.77, 0.28, 0.055);
      window.setTimeout(() => {
        if (this.phase === "incoming") {
          this.playTonePair(880, 1318.5, 0.35, 0.055);
        }
      }, 320);
    };
    chime();
    this.toneInterval = window.setInterval(chime, 2200);
  }

  private stopTones(): void {
    this.clearToneInterval();
    window.DumpAndroidCall?.cancelIncomingCallNotification?.();
    void dumpApi.stopCallRingtone().catch(() => {});
  }

  // --- Timers & Teardown ---

  private startDurationClock(): void {
    this.stopDurationClock();
    this.durationInterval = window.setInterval(() => {
      if (!this.connectedAtMs || this.phase !== "active") return;
      const text = formatDuration((Date.now() - this.connectedAtMs) / 1000);
      this.container.querySelectorAll<HTMLElement>("[data-call-timer]").forEach((el) => {
        el.textContent = text;
      });
    }, 1000);
  }

  private stopDurationClock(): void {
    if (this.durationInterval !== null) {
      window.clearInterval(this.durationInterval);
      this.durationInterval = null;
    }
  }

  private clearRingTimeout(): void {
    if (this.ringTimeout !== null) {
      window.clearTimeout(this.ringTimeout);
      this.ringTimeout = null;
    }
  }

  private clearReconnectTimeout(): void {
    if (this.reconnectTimeout !== null) {
      window.clearTimeout(this.reconnectTimeout);
      this.reconnectTimeout = null;
    }
  }

  private clearDismissTimer(): void {
    if (this.endDismissTimeout !== null) {
      window.clearTimeout(this.endDismissTimeout);
      this.endDismissTimeout = null;
    }
  }

  private cleanupResources(): void {
    this.stopTones();
    this.stopDurationClock();
    this.clearRingTimeout();
    this.clearReconnectTimeout();
    this.clearHostRemoteConsent();
    this.teardownScreenCapture();

    if (this.remoteDataChannel) {
      try {
        this.remoteDataChannel.close();
      } catch {
        // Ignore
      }
      this.remoteDataChannel = null;
    }

    if (this.pc) {
      for (const sender of this.pc.getSenders()) {
        if (sender.track) {
          try {
            sender.track.stop();
          } catch {
            // Ignore
          }
        }
      }
      this.pc.onicecandidate = null;
      this.pc.ontrack = null;
      this.pc.ondatachannel = null;
      this.pc.oniceconnectionstatechange = null;
      this.pc.onconnectionstatechange = null;
      try {
        this.pc.close();
      } catch {
        // Ignore
      }
      this.pc = null;
    }

    if (this.localStream) {
      for (const track of this.localStream.getTracks()) {
        try {
          track.stop();
        } catch {
          // Ignore
        }
      }
      this.localStream = null;
    }

    this.remoteAudioEl.srcObject = null;
    this.remoteVideoEl.srcObject = null;
    this.localVideoEl.srcObject = null;
    this.remoteAudioStream = new MediaStream();
    this.remoteVideoStream = new MediaStream();
    this.pendingLocalCandidates = [];
    this.pendingRemoteCandidates = [];
    this.pendingOfferSdp = null;
    this.hasRemoteVideoTrack = false;
    this.localVideoEnabled = false;
    this.remoteVideoEnabled = false;
    this.localScreenSharing = false;
    this.screenShareStarting = false;
    this.remoteScreenSharing = false;
    this.remoteRole = "none";
    this.incomingRemoteRequest = false;
    this.showRemoteTextPad = false;
    this.remoteRightClickMode = false;
    this.localMuted = false;
    this.remoteMuted = false;
    this.connectedAtMs = null;

    window.DumpAndroidCall?.endCallMode();
  }

  private resetSessionState(): void {
    this.callId = null;
    this.incomingOfferReceivedAtMs = 0;
    this.remoteDeviceId = null;
    this.remoteDeviceLabel = null;
    this.pendingOfferSdp = null;
    this.pendingLocalCandidates = [];
    this.pendingRemoteCandidates = [];
    this.localMuted = false;
    this.localVideoEnabled = false;
    this.remoteMuted = false;
    this.remoteVideoEnabled = false;
    this.localScreenSharing = false;
    this.remoteScreenSharing = false;
    this.cameraWasOnBeforeShare = false;
    this.remoteRole = "none";
    this.incomingRemoteRequest = false;
    this.remoteHostPlatform = "desktop";
    this.remoteRightClickMode = false;
    this.showRemoteTextPad = false;
    this.hasRemoteVideoTrack = false;
    this.connectedAtMs = null;
    this.iceRestartAttempted = false;
    this.fitContain = false;
  }

  private finishCallUi(message: string): void {
    this.phase = "ended";
    this.endedMessage = message;
    this.minimized = false;
    this.render();
    this.clearDismissTimer();
    this.endDismissTimeout = window.setTimeout(() => {
      if (this.phase === "ended") {
        this.phase = "idle";
        this.peer = null;
        this.resetSessionState();
        this.render();
      }
    }, 1800);
  }

  // --- UI Rendering ---

  private buildAvatarHtml(peer: CallPeerInfo, sizeClass = ""): string {
    const inner = peer.avatarUrl
      ? `<img class="call-avatar-img" src="${peer.avatarUrl}" alt="@${escapeHtml(peer.callsign)}" />`
      : `<span class="call-avatar-initials">${escapeHtml(initialsOf(peer.callsign))}</span>`;
    return `<div class="call-avatar ${sizeClass}" style="--call-accent:${escapeHtml(peer.color)}">${inner}</div>`;
  }

  private render(): void {
    if (this.phase === "idle" || !this.peer) {
      this.container.className = "call-root hidden";
      this.container.innerHTML = "";
      return;
    }

    const peer = this.peer;
    const isAndroid = isAndroidPlatform();
    const timerStr = this.connectedAtMs
      ? formatDuration((Date.now() - this.connectedAtMs) / 1000)
      : "";

    if (
      this.minimized &&
      !this.incomingRemoteRequest &&
      (this.phase === "active" || this.phase === "connecting" || this.phase === "outgoing")
    ) {
      this.container.className = "call-root minimized";
      this.container.innerHTML = `
        <div class="call-mini-pill ${this.remoteRole === "host" ? "remote-host-pill" : ""}">
          <div class="call-mini-left" data-call-act="expand" title="Return to call">
            ${this.buildAvatarHtml(peer, "mini")}
            <div class="call-mini-meta">
              <div class="call-mini-name">@${escapeHtml(peer.callsign)}${this.remoteRole === "host" ? " · REMOTE ON" : ""}</div>
              <div class="call-mini-sub">
                <span class="call-live-dot"></span>
                <span data-call-timer>${escapeHtml(timerStr || this.statusText)}</span>
              </div>
            </div>
          </div>
          <div class="call-mini-actions">
            ${
              this.remoteRole === "host"
                ? `<button type="button" class="call-mini-btn danger" data-call-act="remote-stop" title="Stop Remote Control">✕</button>`
                : ""
            }
            <button type="button" class="call-mini-btn ${this.localMuted ? "toggled" : ""}" data-call-act="mute" title="${this.localMuted ? "Unmute" : "Mute"}">${this.localMuted ? ICON_MIC_OFF : ICON_MIC}</button>
            <button type="button" class="call-mini-btn" data-call-act="expand" title="Expand">${ICON_EXPAND}</button>
            <button type="button" class="call-mini-btn danger" data-call-act="hangup" title="End Call">${ICON_HANGUP}</button>
          </div>
        </div>
      `;
      this.bindActionButtons();
      return;
    }

    if (this.phase === "incoming") {
      this.container.className = "call-root incoming";
      const isVid = this.callKind === "video";
      this.container.innerHTML = `
        <div class="call-card call-incoming-card">
          <div class="call-badge">${isVid ? "INCOMING VIDEO CALL" : "INCOMING VOICE CALL"} · E2EE</div>
          <div class="call-avatar-ring pulsing">
            ${this.buildAvatarHtml(peer, "lg")}
          </div>
          <div class="call-peer-name">@${escapeHtml(peer.callsign)}</div>
          <div class="call-peer-sub">${escapeHtml(this.remoteDeviceLabel ? `from (${this.remoteDeviceLabel})` : "Encrypted P2P")}</div>
          <div class="call-incoming-actions">
            <button type="button" class="call-ctrl-btn danger lg" data-call-act="decline">
              ${ICON_HANGUP}
              <span>DECLINE</span>
            </button>
            ${
              isVid
                ? `<button type="button" class="call-ctrl-btn secondary lg" data-call-act="accept-audio" title="Answer without camera">
                    ${ICON_PHONE}
                    <span>VOICE</span>
                  </button>`
                : ""
            }
            <button type="button" class="call-ctrl-btn accept lg" data-call-act="accept">
              ${isVid ? ICON_CAM : ICON_PHONE}
              <span>ACCEPT</span>
            </button>
          </div>
        </div>
      `;
      this.bindActionButtons();
      return;
    }

    if (this.phase === "ended") {
      this.container.className = "call-root ended";
      this.container.innerHTML = `
        <div class="call-card call-ended-card">
          ${this.buildAvatarHtml(peer, "md")}
          <div class="call-peer-name">@${escapeHtml(peer.callsign)}</div>
          <div class="call-ended-label">${escapeHtml(this.endedMessage)}</div>
        </div>
      `;
      return;
    }

    const showRemoteVideo =
      this.phase === "active" &&
      this.hasRemoteVideoTrack &&
      (this.remoteVideoEnabled || this.remoteScreenSharing);
    const showLocalVideo =
      this.localScreenSharing ||
      (this.localVideoEnabled &&
        Boolean(this.localStream && this.localStream.getVideoTracks().length > 0));
    const videoStageMode = showRemoteVideo || showLocalVideo || this.callKind === "video";
    const isControlling = this.remoteRole === "controller" && showRemoteVideo;

    const remoteBtnLabel =
      this.remoteRole === "controller"
        ? "STOP REM"
        : this.remoteRole === "host"
        ? "REVOKE"
        : this.remoteRole === "requesting"
        ? "ASKING..."
        : "REMOTE";

    const remoteBtnClass =
      this.remoteRole === "controller" || this.remoteRole === "host"
        ? "toggled"
        : this.remoteRole === "requesting"
        ? "active"
        : "";

    const hostBannerHtml =
      this.remoteRole === "host"
        ? `<div class="call-remote-host-banner">
            <span>🔴 @${escapeHtml(peer.callsign)} HAS REMOTE CONTROL OF YOUR DEVICE</span>
            <button type="button" data-call-act="remote-stop">STOP CONTROL (ESC)</button>
          </div>`
        : "";

    const consentModalHtml = this.incomingRemoteRequest
      ? `<div class="call-consent-backdrop">
          <div class="call-consent-card">
            <div class="call-consent-title">REMOTE CONTROL REQUEST</div>
            <div class="call-consent-body">
              <strong>@${escapeHtml(peer.callsign)}</strong> is asking for permission to remotely control your device (mouse/touch &amp; keyboard).
            </div>
            <div class="call-consent-note">
              Your screen will be shared and you can revoke control at any second with <strong>STOP CONTROL</strong> or <strong>ESC</strong>.
            </div>
            <div class="call-consent-actions">
              <button type="button" class="call-consent-btn deny" data-call-act="remote-deny">DENY</button>
              <button type="button" class="call-consent-btn allow" data-call-act="remote-allow">ALLOW CONTROL</button>
            </div>
          </div>
        </div>`
      : "";

    const controllerToolbarHtml =
      this.remoteRole === "controller"
        ? `<div class="call-remote-ctrl-bar">
            <span class="call-remote-ctrl-tag">⚡ CONTROLLING @${escapeHtml(peer.callsign)}</span>
            ${
              this.remoteHostPlatform === "android"
                ? `<button type="button" data-call-act="nav-back" title="Android Back">◀ BACK</button>
                   <button type="button" data-call-act="nav-home" title="Android Home">● HOME</button>
                   <button type="button" data-call-act="nav-recents" title="Android Recents">▢ APPS</button>`
                : isAndroid
                ? `<button type="button" class="${this.remoteRightClickMode ? "active" : ""}" data-call-act="toggle-rclick" title="Toggle right-click tap">R-CLICK</button>`
                : ""
            }
            <button type="button" class="${this.showRemoteTextPad ? "active" : ""}" data-call-act="toggle-textpad" title="Send typed text to remote device">⌨ TYPE</button>
            <button type="button" class="danger" data-call-act="remote-stop">STOP REMOTE</button>
          </div>
          ${
            this.showRemoteTextPad
              ? `<form class="call-remote-textpad" id="call-remote-textform">
                  <input type="text" id="call-remote-textinput" placeholder="Type text to send to @${escapeHtml(peer.callsign)}'s device..." autocomplete="off" />
                  <button type="submit">SEND</button>
                  <button type="button" data-call-act="send-enter">ENTER</button>
                  <button type="button" data-call-act="send-bksp">⌫</button>
                </form>`
              : ""
          }`
        : "";

    this.container.className = `call-root stage ${videoStageMode ? "video-mode" : "audio-mode"}`;
    this.container.innerHTML = `
      <div class="call-stage-wrap">
        <div class="call-stage-top">
          <div class="call-stage-peer">
            <strong>@${escapeHtml(peer.callsign)}</strong>
            ${this.remoteDeviceLabel ? `<span class="call-dev-tag">(${escapeHtml(this.remoteDeviceLabel)})</span>` : ""}
            <span class="call-status-pill">${escapeHtml(this.statusText)}</span>
            ${this.phase === "active" ? `<span class="call-timer-pill" data-call-timer>${escapeHtml(timerStr || "00:00")}</span>` : ""}
            ${this.remoteScreenSharing ? `<span class="call-screen-pill">🖥 SCREEN</span>` : ""}
            ${this.localScreenSharing ? `<span class="call-screen-pill self">SHARING SCREEN</span>` : ""}
          </div>
          <div class="call-stage-top-right">
            ${showRemoteVideo ? `<button type="button" class="call-top-btn" data-call-act="fit" title="Toggle video fit">${this.fitContain ? "FILL" : "FIT"}</button>` : ""}
            <button type="button" class="call-top-btn" data-call-act="minimize" title="Minimize call">${ICON_MINIMIZE}</button>
          </div>
        </div>

        ${hostBannerHtml}

        <div class="call-stage-media">
          <div class="call-remote-slot ${showRemoteVideo ? "" : "hidden"}" id="call-remote-slot"></div>
          ${
            isControlling
              ? `<div class="call-remote-capture-layer" id="call-remote-capture" title="Click, drag, scroll, or type to control @${escapeHtml(peer.callsign)}'s device"></div>`
              : ""
          }
          <div class="call-voice-center ${showRemoteVideo ? "hidden" : ""}">
            <div class="call-avatar-ring ${this.phase === "outgoing" || this.phase === "connecting" ? "pulsing" : "connected"}">
              ${this.buildAvatarHtml(peer, "xl")}
            </div>
            <div class="call-peer-name">@${escapeHtml(peer.callsign)}</div>
            <div class="call-peer-sub">
              ${
                this.phase === "active"
                  ? `<span data-call-timer>${escapeHtml(timerStr || "00:00")}</span> · ${this.remoteMuted ? "PEER MUTED" : "ENCRYPTED P2P"}`
                  : escapeHtml(this.statusText)
              }
            </div>
          </div>
          ${this.remoteMuted && showRemoteVideo ? `<div class="call-remote-muted-badge">🔇 @${escapeHtml(peer.callsign)} MUTED</div>` : ""}
          <div class="call-local-pip ${showLocalVideo ? "" : "hidden"}" id="call-local-slot"></div>
        </div>

        ${controllerToolbarHtml}

        <div class="call-controls-bar">
          <button type="button" class="call-ctrl-btn ${this.localMuted ? "toggled" : ""}" data-call-act="mute" title="${this.localMuted ? "Unmute microphone" : "Mute microphone"}">
            ${this.localMuted ? ICON_MIC_OFF : ICON_MIC}
            <span>${this.localMuted ? "UNMUTE" : "MUTE"}</span>
          </button>
          <button type="button" class="call-ctrl-btn ${this.localVideoEnabled && !this.localScreenSharing ? "active" : ""}" data-call-act="camera" title="${this.localVideoEnabled ? "Turn camera off" : "Turn camera on"}">
            ${this.localVideoEnabled && !this.localScreenSharing ? ICON_CAM : ICON_CAM_OFF}
            <span>${this.localVideoEnabled && !this.localScreenSharing ? "CAM ON" : "CAMERA"}</span>
          </button>
          ${
            showLocalVideo && !this.localScreenSharing
              ? `<button type="button" class="call-ctrl-btn" data-call-act="flip" title="Switch front/back camera">
                  ${ICON_FLIP}
                  <span>FLIP</span>
                </button>`
              : ""
          }
          ${
            this.phase === "active"
              ? `<button type="button" class="call-ctrl-btn ${this.localScreenSharing ? "active" : ""}" data-call-act="share" title="${this.localScreenSharing ? "Stop sharing screen" : "Share your screen"}">
                  ${ICON_SCREEN}
                  <span>${this.localScreenSharing ? "STOP SHR" : "SHARE"}</span>
                </button>
                <button type="button" class="call-ctrl-btn ${remoteBtnClass}" data-call-act="remote" title="Request or stop consensual remote device control">
                  ${ICON_REMOTE}
                  <span>${remoteBtnLabel}</span>
                </button>`
              : ""
          }
          ${
            isAndroid
              ? `<button type="button" class="call-ctrl-btn ${this.speakerOn ? "active" : ""}" data-call-act="speaker" title="${this.speakerOn ? "Switch to earpiece" : "Switch to speaker"}">
                  ${this.speakerOn ? ICON_SPEAKER : ICON_EARPIECE}
                  <span>${this.speakerOn ? "SPEAKER" : "EAR"}</span>
                </button>`
              : ""
          }
          <button type="button" class="call-ctrl-btn danger" data-call-act="hangup" title="End Call">
            ${ICON_HANGUP}
            <span>END</span>
          </button>
        </div>

        ${consentModalHtml}
      </div>
    `;

    const remoteSlot = this.container.querySelector("#call-remote-slot");
    if (remoteSlot) {
      this.remoteVideoEl.classList.toggle("contain", this.fitContain);
      remoteSlot.appendChild(this.remoteVideoEl);
      if (showRemoteVideo) {
        void this.remoteVideoEl.play().catch(() => {});
      }
    }
    const localSlot = this.container.querySelector("#call-local-slot");
    if (localSlot) {
      localSlot.appendChild(this.localVideoEl);
      if (showLocalVideo) {
        void this.localVideoEl.play().catch(() => {});
      }
    }

    this.bindActionButtons();
    if (isControlling) {
      this.bindRemoteCaptureLayer();
    }
  }

  private bindRemoteCaptureLayer(): void {
    const layer = this.container.querySelector("#call-remote-capture") as HTMLDivElement | null;
    if (!layer) return;

    const hostIsAndroid = this.remoteHostPlatform === "android";

    layer.addEventListener("contextmenu", (ev) => {
      ev.preventDefault();
      const coords = this.getNormalizedVideoCoords(ev.clientX, ev.clientY);
      if (coords) {
        this.sendRemoteInput({ kind: "click", nx: coords.nx, ny: coords.ny, button: "right" });
      }
    });

    layer.addEventListener("dblclick", (ev) => {
      ev.preventDefault();
      const coords = this.getNormalizedVideoCoords(ev.clientX, ev.clientY);
      if (coords) {
        this.sendRemoteInput({ kind: "dblclick", nx: coords.nx, ny: coords.ny, button: "left" });
      }
    });

    layer.addEventListener("pointerdown", (ev) => {
      if (ev.button === 2) return; // handled by contextmenu
      ev.preventDefault();
      const coords = this.getNormalizedVideoCoords(ev.clientX, ev.clientY);
      if (!coords) return;
      this.pointerDownPos = { nx: coords.nx, ny: coords.ny, ts: Date.now() };
      this.pointerDownActive = true;

      if (!hostIsAndroid && ev.pointerType === "mouse") {
        const button = ev.button === 1 ? "middle" : "left";
        this.sendRemoteInput({ kind: "down", nx: coords.nx, ny: coords.ny, button });
      }
    });

    layer.addEventListener("pointermove", (ev) => {
      const coords = this.getNormalizedVideoCoords(ev.clientX, ev.clientY);
      if (!coords) return;
      if (hostIsAndroid || ev.pointerType !== "mouse") return;
      const now = Date.now();
      if (now - this.lastPointerMoveSentMs < 33) return;
      this.lastPointerMoveSentMs = now;
      this.sendRemoteInput({ kind: "move", nx: coords.nx, ny: coords.ny });
    });

    layer.addEventListener("pointerup", (ev) => {
      if (ev.button === 2) return;
      if (!this.pointerDownActive) return;
      this.pointerDownActive = false;
      const start = this.pointerDownPos;
      this.pointerDownPos = null;
      const coords = this.getNormalizedVideoCoords(ev.clientX, ev.clientY);
      if (!coords || !start) return;

      const dist = Math.hypot(coords.nx - start.nx, coords.ny - start.ny);
      if (!hostIsAndroid && ev.pointerType === "mouse") {
        const button = ev.button === 1 ? "middle" : "left";
        this.sendRemoteInput({ kind: "up", nx: coords.nx, ny: coords.ny, button });
      } else if (dist > 0.025) {
        // Touch drag or drag onto Android -> smooth swipe gesture!
        const dur = Math.min(900, Math.max(120, Date.now() - start.ts));
        this.sendRemoteInput({
          kind: "swipe",
          nx: start.nx,
          ny: start.ny,
          end_nx: coords.nx,
          end_ny: coords.ny,
          duration_ms: dur,
        });
      } else {
        const button = this.remoteRightClickMode && !hostIsAndroid ? "right" : "left";
        this.sendRemoteInput({ kind: "click", nx: coords.nx, ny: coords.ny, button });
      }
    });

    layer.addEventListener(
      "wheel",
      (ev) => {
        ev.preventDefault();
        const coords = this.getNormalizedVideoCoords(ev.clientX, ev.clientY);
        if (!coords) return;
        this.sendRemoteInput({
          kind: "scroll",
          nx: coords.nx,
          ny: coords.ny,
          dx: ev.deltaX,
          dy: ev.deltaY,
        });
      },
      { passive: false }
    );
  }

  private bindActionButtons(): void {
    this.container.querySelectorAll<HTMLElement>("[data-call-act]").forEach((el) => {
      el.addEventListener("click", (ev) => {
        ev.stopPropagation();
        const act = el.dataset.callAct;
        switch (act) {
          case "accept":
            void this.acceptIncoming(false);
            break;
          case "accept-audio":
            void this.acceptIncoming(true);
            break;
          case "decline":
            void this.declineIncoming();
            break;
          case "hangup":
            void this.hangup("hangup");
            break;
          case "mute":
            this.toggleMute();
            break;
          case "camera":
            void this.toggleCamera();
            break;
          case "flip":
            void this.flipCamera();
            break;
          case "share":
            void this.toggleScreenShare();
            break;
          case "remote":
            void this.requestRemoteControl();
            break;
          case "remote-allow":
            void this.respondRemoteRequest(true);
            break;
          case "remote-deny":
            void this.respondRemoteRequest(false);
            break;
          case "remote-stop":
            void this.stopRemoteControl();
            break;
          case "nav-back":
            this.sendRemoteInput({ kind: "nav", action: "back" });
            break;
          case "nav-home":
            this.sendRemoteInput({ kind: "nav", action: "home" });
            break;
          case "nav-recents":
            this.sendRemoteInput({ kind: "nav", action: "recents" });
            break;
          case "toggle-rclick":
            this.remoteRightClickMode = !this.remoteRightClickMode;
            this.render();
            break;
          case "toggle-textpad":
            this.showRemoteTextPad = !this.showRemoteTextPad;
            this.render();
            if (this.showRemoteTextPad) {
              const inp = this.container.querySelector("#call-remote-textinput") as HTMLInputElement | null;
              inp?.focus();
            }
            break;
          case "send-enter":
            this.sendRemoteInput({ kind: "key", action: "press", key: "Enter" });
            break;
          case "send-bksp":
            this.sendRemoteInput({ kind: "key", action: "press", key: "Backspace" });
            break;
          case "speaker":
            this.toggleSpeaker();
            break;
          case "minimize":
          case "expand":
            this.toggleMinimize();
            break;
          case "fit":
            this.fitContain = !this.fitContain;
            this.remoteVideoEl.classList.toggle("contain", this.fitContain);
            this.render();
            break;
        }
      });
    });

    const textForm = this.container.querySelector("#call-remote-textform") as HTMLFormElement | null;
    if (textForm) {
      textForm.addEventListener("submit", (ev) => {
        ev.preventDefault();
        const inp = this.container.querySelector("#call-remote-textinput") as HTMLInputElement | null;
        const val = inp?.value ?? "";
        if (val) {
          this.sendRemoteInput({ kind: "text", text: val });
          if (inp) inp.value = "";
        }
      });
    }
  }
}
