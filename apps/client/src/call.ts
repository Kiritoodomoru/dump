import { dumpApi } from "./api";
import type { CallKind, IncomingCallSignalEvent, PeerSummary } from "./types";

declare global {
  interface Window {
    DumpAndroidCall?: {
      startCallMode: (speakerOn: boolean) => void;
      setSpeakerphone: (enabled: boolean) => void;
      endCallMode: () => void;
    };
    DumpAndroidHaptics?: {
      trigger: (kind: string) => void;
    };
  }
}

export type CallPhase = "idle" | "outgoing" | "incoming" | "connecting" | "active" | "ended";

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

// Inline crisp SVG icons for call controls
const ICON_PHONE = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M22 16.92v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.5 19.5 0 0 1-6-6 19.79 19.79 0 0 1-3.07-8.67A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91a16 16 0 0 0 6 6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7A2 2 0 0 1 22 16.92z"/></svg>`;
const ICON_HANGUP = `<svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M10.68 13.31a16 16 0 0 0 3.41 2.6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7 2 2 0 0 1 1.72 2v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.42 19.42 0 0 1-6-6 19.79 19.79 0 0 1-3.07-8.67A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91"/><line x1="23" y1="1" x2="1" y2="23"/></svg>`;
const ICON_MIC = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 1a3 3 0 0 0-3 3v8a3 3 0 0 0 6 0V4a3 3 0 0 0-3-3z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" y1="19" x2="12" y2="23"/><line x1="8" y1="23" x2="16" y2="23"/></svg>`;
const ICON_MIC_OFF = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="1" y1="1" x2="23" y2="23"/><path d="M9 9v3a3 3 0 0 0 5.12 2.12M15 9.34V4a3 3 0 0 0-5.94-.6"/><path d="M17 16.95A7 7 0 0 1 5 12v-2m14 0v2a7 7 0 0 1-.11 1.23"/><line x1="12" y1="19" x2="12" y2="23"/><line x1="8" y1="23" x2="16" y2="23"/></svg>`;
const ICON_CAM = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="23 7 16 12 23 17 23 7"/><rect x="1" y="5" width="15" height="14" rx="2" ry="2"/></svg>`;
const ICON_CAM_OFF = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M16 16v1a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h2m5.66 0H14a2 2 0 0 1 2 2v3.34l1 1L23 7v10"/><line x1="1" y1="1" x2="23" y2="23"/></svg>`;
const ICON_FLIP = `<svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/><path d="M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16"/><path d="M16 16h5v5"/></svg>`;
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

  // Media & WebRTC state
  private pc: RTCPeerConnection | null = null;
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

  // Timers & audio
  private connectedAtMs: number | null = null;
  private durationInterval: number | null = null;
  private ringTimeout: number | null = null;
  private reconnectTimeout: number | null = null;
  private endDismissTimeout: number | null = null;
  private toneInterval: number | null = null;
  private audioCtx: AudioContext | null = null;

  constructor(callbacks: CallManagerCallbacks) {
    this.callbacks = callbacks;

    // Dedicated root container mounted directly on body so DumpApp.render() never wipes active <video>
    const existing = document.getElementById("dump-call-root") as HTMLDivElement | null;
    if (existing) {
      this.container = existing;
    } else {
      this.container = document.createElement("div");
      this.container.id = "dump-call-root";
      this.container.className = "call-root hidden";
      document.body.appendChild(this.container);
    }

    // Persistent remote audio element (unmuted, plays audio tracks cleanly even in voice calls)
    this.remoteAudioEl = document.createElement("audio");
    this.remoteAudioEl.autoplay = true;
    this.remoteAudioEl.setAttribute("playsinline", "true");
    this.remoteAudioEl.style.display = "none";
    document.body.appendChild(this.remoteAudioEl);

    // Persistent remote video element (muted so WebKit/Chromium autoplay never blocks video frames)
    this.remoteVideoEl = document.createElement("video");
    this.remoteVideoEl.className = "call-remote-video";
    this.remoteVideoEl.autoplay = true;
    this.remoteVideoEl.muted = true;
    this.remoteVideoEl.setAttribute("playsinline", "true");
    this.remoteVideoEl.playsInline = true;

    // Persistent local self-preview video element
    this.localVideoEl = document.createElement("video");
    this.localVideoEl.className = "call-local-video mirror";
    this.localVideoEl.autoplay = true;
    this.localVideoEl.muted = true;
    this.localVideoEl.setAttribute("playsinline", "true");
    this.localVideoEl.playsInline = true;

    window.addEventListener("beforeunload", () => {
      if (this.phase !== "idle" && this.phase !== "ended") {
        void this.hangup("closed");
      }
    });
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
    if (!peerSummary.devices.some((d) => d.online)) {
      this.callbacks.onLog("warn", `@${peerSummary.callsign} has no online devices right now.`);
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

    const stream = await this.acquireLocalMedia(kind === "video");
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
    // 1. Multi-device sync from our OWN account (e.g., answered or declined on our Phone/PC)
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

    // 2. New incoming call offer
    if (ev.kind === "offer") {
      if (this.isBusy()) {
        // Ignore duplicate offer for the same call
        if (this.callId === ev.call_id) return;
        // Already in another call -> tell caller we're busy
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

      this.clearDismissTimer();
      this.resetSessionState();

      this.callId = ev.call_id;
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

    // All subsequent signals must match the active call_id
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
        this.phase = "connecting";
        this.statusText = "CONNECTING [E2EE]...";
        this.render();

        try {
          await this.pc.setRemoteDescription({ type: "answer", sdp: ev.sdp });
          await this.flushPendingRemoteCandidates();
          await this.flushPendingLocalCandidates();
          // Tell peer our current media state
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
            // Ignore late/stale ICE candidates safely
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
            video_enabled: this.localVideoEnabled,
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
          if (this.remoteVideoEnabled) {
            this.callKind = "video";
          }
        }
        this.render();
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

  /** Accepts the current incoming call (optionally as audio-only even if offered video). */
  public async acceptIncoming(audioOnly = false): Promise<void> {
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

    const stream = await this.acquireLocalMedia(wantVideo);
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

      // Send SDP answer directly to the calling device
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
      });

      // Notify our own other linked devices (e.g. PC / Phone) so they stop ringing immediately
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

  /** Toggles local microphone mute on/off. */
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

  /** Toggles local camera on/off (and upgrades a voice call to video mid-call via renegotiation!). */
  public async toggleCamera(): Promise<void> {
    if (!this.localStream || !this.pc) return;
    window.DumpAndroidHaptics?.trigger("tick");

    const existingVideoTracks = this.localStream.getVideoTracks();
    if (existingVideoTracks.length > 0) {
      this.localVideoEnabled = !this.localVideoEnabled;
      for (const track of existingVideoTracks) {
        track.enabled = this.localVideoEnabled;
      }
      this.attachLocalVideo();
      void this.sendMediaState();
      this.render();
      return;
    }

    // Upgrading an active voice call to a video call!
    if (!this.remoteDeviceId) {
      this.callbacks.onLog("info", "Wait until the call connects to switch to video.");
      return;
    }
    try {
      const camStream = await this.acquireCameraOnly();
      if (!camStream) {
        this.callbacks.onLog("warn", "Could not access camera.");
        return;
      }
      const videoTrack = camStream.getVideoTracks()[0];
      if (!videoTrack) return;

      this.localStream.addTrack(videoTrack);
      this.pc.addTrack(videoTrack, this.localStream);
      this.localVideoEnabled = true;
      this.callKind = "video";
      this.speakerOn = true;
      window.DumpAndroidCall?.setSpeakerphone(true);
      this.attachLocalVideo();
      this.render();

      if (this.peer && this.remoteDeviceId && this.callId) {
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
        });
      }
    } catch (e) {
      this.callbacks.onLog("warn", `Could not enable camera: ${String(e)}`);
    }
  }

  /** Switches between Front and Back camera (essential on mobile phones). */
  public async flipCamera(): Promise<void> {
    if (!this.localStream || !this.pc || !this.localVideoEnabled) return;
    window.DumpAndroidHaptics?.trigger("tick");

    const nextFacing: "user" | "environment" =
      this.facingMode === "user" ? "environment" : "user";
    const videoSender = this.pc.getSenders().find((s) => s.track?.kind === "video");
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
        this.pc.addTrack(newTrack, this.localStream);
      }
      this.attachLocalVideo();
      this.render();
    } catch (e) {
      this.callbacks.onLog("warn", `Camera flip failed: ${String(e)}`);
    }
  }

  /** Toggles Speakerphone vs Earpiece on Android phones. */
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
        video_enabled: this.localVideoEnabled,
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
        // Replace any stale audio track with the latest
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

    // Ensure remote media playback is started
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
        video_enabled: this.localVideoEnabled,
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
      // Ignore transient ICE send errors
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

    // Video call: try HD first, gracefully degrade constraints, finally fall back to audio-only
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
        // Try next looser constraint
      }
    }
    // Last resort: audio-only so user can still talk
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
    if (this.localStream && this.localVideoEnabled && this.localStream.getVideoTracks().length > 0) {
      this.localVideoEl.srcObject = this.localStream;
      this.localVideoEl.classList.toggle("mirror", this.facingMode === "user");
      void this.localVideoEl.play().catch(() => {});
    } else {
      this.localVideoEl.srcObject = null;
    }
  }

  // --- Web Audio Ringtone / Dialtone Synthesizer ---

  private getAudioCtx(): AudioContext | null {
    try {
      const Ctx = window.AudioContext || (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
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

  private startRingbackTone(): void {
    this.stopTones();
    const burst = () => {
      if (this.phase !== "outgoing") return;
      this.playTonePair(440, 480, 0.9, 0.03);
    };
    burst();
    this.toneInterval = window.setInterval(burst, 3200);
  }

  private startIncomingRingtone(): void {
    this.stopTones();
    const chime = () => {
      if (this.phase !== "incoming") return;
      this.playTonePair(659.25, 987.77, 0.28, 0.055);
      window.DumpAndroidHaptics?.trigger("click");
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
    if (this.toneInterval !== null) {
      window.clearInterval(this.toneInterval);
      this.toneInterval = null;
    }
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

    if (this.pc) {
      this.pc.onicecandidate = null;
      this.pc.ontrack = null;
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
    this.localMuted = false;
    this.remoteMuted = false;
    this.connectedAtMs = null;

    window.DumpAndroidCall?.endCallMode();
  }

  private resetSessionState(): void {
    this.callId = null;
    this.remoteDeviceId = null;
    this.remoteDeviceLabel = null;
    this.pendingOfferSdp = null;
    this.pendingLocalCandidates = [];
    this.pendingRemoteCandidates = [];
    this.localMuted = false;
    this.localVideoEnabled = false;
    this.remoteMuted = false;
    this.remoteVideoEnabled = false;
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

  // --- UI Rendering (Preserves Active <video> Elements Without Interruption) ---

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

    // Minimized floating PiP pill during active/connecting/outgoing call
    if (this.minimized && (this.phase === "active" || this.phase === "connecting" || this.phase === "outgoing")) {
      this.container.className = "call-root minimized";
      this.container.innerHTML = `
        <div class="call-mini-pill">
          <div class="call-mini-left" data-call-act="expand" title="Return to call">
            ${this.buildAvatarHtml(peer, "mini")}
            <div class="call-mini-meta">
              <div class="call-mini-name">@${escapeHtml(peer.callsign)}</div>
              <div class="call-mini-sub">
                <span class="call-live-dot"></span>
                <span data-call-timer>${escapeHtml(timerStr || this.statusText)}</span>
              </div>
            </div>
          </div>
          <div class="call-mini-actions">
            <button type="button" class="call-mini-btn ${this.localMuted ? "toggled" : ""}" data-call-act="mute" title="${this.localMuted ? "Unmute" : "Mute"}">${this.localMuted ? ICON_MIC_OFF : ICON_MIC}</button>
            <button type="button" class="call-mini-btn" data-call-act="expand" title="Expand">${ICON_EXPAND}</button>
            <button type="button" class="call-mini-btn danger" data-call-act="hangup" title="End Call">${ICON_HANGUP}</button>
          </div>
        </div>
      `;
      this.bindActionButtons();
      return;
    }

    // Incoming Call Banner / Modal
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

    // Ended flash card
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

    // Outgoing / Connecting / Active full-screen or centered stage
    const showRemoteVideo =
      this.phase === "active" && this.hasRemoteVideoTrack && this.remoteVideoEnabled;
    const showLocalVideo =
      this.localVideoEnabled &&
      Boolean(this.localStream && this.localStream.getVideoTracks().length > 0);
    const videoStageMode = showRemoteVideo || showLocalVideo || this.callKind === "video";

    this.container.className = `call-root stage ${videoStageMode ? "video-mode" : "audio-mode"}`;
    this.container.innerHTML = `
      <div class="call-stage-wrap">
        <div class="call-stage-top">
          <div class="call-stage-peer">
            <strong>@${escapeHtml(peer.callsign)}</strong>
            ${this.remoteDeviceLabel ? `<span class="call-dev-tag">(${escapeHtml(this.remoteDeviceLabel)})</span>` : ""}
            <span class="call-status-pill">${escapeHtml(this.statusText)}</span>
            ${this.phase === "active" ? `<span class="call-timer-pill" data-call-timer>${escapeHtml(timerStr || "00:00")}</span>` : ""}
          </div>
          <div class="call-stage-top-right">
            ${showRemoteVideo ? `<button type="button" class="call-top-btn" data-call-act="fit" title="Toggle video fit">${this.fitContain ? "FILL" : "FIT"}</button>` : ""}
            <button type="button" class="call-top-btn" data-call-act="minimize" title="Minimize call">${ICON_MINIMIZE}</button>
          </div>
        </div>

        <div class="call-stage-media">
          <div class="call-remote-slot ${showRemoteVideo ? "" : "hidden"}" id="call-remote-slot"></div>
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

        <div class="call-controls-bar">
          <button type="button" class="call-ctrl-btn ${this.localMuted ? "toggled" : ""}" data-call-act="mute" title="${this.localMuted ? "Unmute microphone" : "Mute microphone"}">
            ${this.localMuted ? ICON_MIC_OFF : ICON_MIC}
            <span>${this.localMuted ? "UNMUTE" : "MUTE"}</span>
          </button>
          <button type="button" class="call-ctrl-btn ${this.localVideoEnabled ? "active" : ""}" data-call-act="camera" title="${this.localVideoEnabled ? "Turn camera off" : "Turn camera on"}">
            ${this.localVideoEnabled ? ICON_CAM : ICON_CAM_OFF}
            <span>${this.localVideoEnabled ? "CAM ON" : "CAMERA"}</span>
          </button>
          ${
            showLocalVideo
              ? `<button type="button" class="call-ctrl-btn" data-call-act="flip" title="Switch front/back camera">
                  ${ICON_FLIP}
                  <span>FLIP</span>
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
      </div>
    `;

    // Re-attach the persistent <video> DOM nodes into their slots (zero media interruption!)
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
  }
}
