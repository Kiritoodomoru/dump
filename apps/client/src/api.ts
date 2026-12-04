import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  ChatPayload,
  ClientSnapshot,
  CodeType,
  CreateCodeResponse,
  LiveDeviceTelemetry,
  LocationPrecision,
  MyLocation,
  PeerSummary,
  UpdateAvailableInfo,
  UpdateProgressEvent,
  WhoisInfo,
} from "./types";

export const dumpApi = {
  getSnapshot: () => invoke<ClientSnapshot>("get_snapshot"),

  redeemOnboarding: (
    serverUrl: string,
    code: string,
    callsign: string,
    deviceLabel: string
  ) =>
    invoke<ClientSnapshot>("redeem_onboarding", {
      serverUrl,
      code,
      callsign,
      deviceLabel,
    }),

  redeemLink: (serverUrl: string, code: string, deviceLabel: string) =>
    invoke<ClientSnapshot>("redeem_link", {
      serverUrl,
      code,
      deviceLabel,
    }),

  logout: () => invoke<void>("logout"),

  createRedeemCode: (codeType: CodeType, ttlSecs?: number) =>
    invoke<CreateCodeResponse>("create_redeem_code", {
      codeType,
      ttlSecs: ttlSecs ?? null,
    }),

  redeemPairCode: (code: string) =>
    invoke<PeerSummary>("redeem_pair_code", { code }),

  sendChatMessage: (peerUserId: string, body: string) =>
    invoke<ChatPayload>("send_chat_message", { peerUserId, body }),

  publishLocation: (
    lat: number,
    lon: number,
    accuracyM: number,
    headingDeg?: number | null,
    speedMps?: number | null
  ) =>
    invoke<MyLocation>("publish_location", {
      lat,
      lon,
      accuracyM,
      headingDeg: headingDeg ?? null,
      speedMps: speedMps ?? null,
    }),

  setLocationPrecision: (mode: LocationPrecision, peerUserId?: string | null) =>
    invoke<LocationPrecision>("set_location_precision", {
      mode,
      peerUserId: peerUserId ?? null,
    }),

  revokePeer: (peerUserId: string) =>
    invoke<void>("revoke_peer", { peerUserId }),

  revokeDevice: (deviceId: string) =>
    invoke<void>("revoke_device", { deviceId }),

  getWhois: (peerUserId: string) =>
    invoke<WhoisInfo>("get_whois", { peerUserId }),

  onState: (cb: (snap: ClientSnapshot) => void): Promise<UnlistenFn> =>
    listen<ClientSnapshot>("dump://state", (ev) => cb(ev.payload)),

  onChat: (cb: (chat: ChatPayload) => void): Promise<UnlistenFn> =>
    listen<ChatPayload>("dump://chat", (ev) => cb(ev.payload)),

  onLocation: (cb: (loc: LiveDeviceTelemetry) => void): Promise<UnlistenFn> =>
    listen<LiveDeviceTelemetry>("dump://location", (ev) => cb(ev.payload)),

  onError: (cb: (err: { code: string; message: string }) => void): Promise<UnlistenFn> =>
    listen<{ code: string; message: string }>("dump://error", (ev) => cb(ev.payload)),

  getAppVersion: () => invoke<string>("get_app_version"),

  checkForUpdate: () => invoke<UpdateAvailableInfo | null>("check_for_update"),

  installUpdate: () => invoke<string | null>("install_update"),

  onUpdateProgress: (cb: (ev: UpdateProgressEvent) => void): Promise<UnlistenFn> =>
    listen<UpdateProgressEvent>("dump://update-progress", (ev) => cb(ev.payload)),
};
