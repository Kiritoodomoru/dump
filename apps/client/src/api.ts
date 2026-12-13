import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  ChatPayload,
  ClientSnapshot,
  CodeType,
  CreateCodeResponse,
  DeviceLocationFix,
  GroupChatPayload,
  GroupSummary,
  IncomingCallSignalEvent,
  LiveDeviceTelemetry,
  LocationPrecision,
  MyLocation,
  OutgoingCallSignal,
  PeerSummary,
  PingEvent,
  RemoteInputEvent,
  ScreenFrameEvent,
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

  createRedeemCode: (codeType: CodeType, ttlSecs?: number, groupId?: string) =>
    invoke<CreateCodeResponse>("create_redeem_code", {
      codeType,
      ttlSecs: ttlSecs ?? null,
      groupId: groupId ?? null,
    }),

  createGroup: (name: string, memberUserIds: string[]) =>
    invoke<GroupSummary>("create_group", { name, memberUserIds }),

  addGroupMember: (groupId: string, userId: string) =>
    invoke<GroupSummary>("add_group_member", { groupId, userId }),

  redeemGroupCode: (code: string) =>
    invoke<GroupSummary>("redeem_group_code", { code }),

  leaveGroup: (groupId: string) =>
    invoke<void>("leave_group", { groupId }),

  sendGroupMessage: (groupId: string, body: string, imageDataUrl?: string | null) =>
    invoke<GroupChatPayload>("send_group_message", {
      groupId,
      body,
      imageDataUrl: imageDataUrl ?? null,
    }),

  redeemPairCode: (code: string) =>
    invoke<PeerSummary>("redeem_pair_code", { code }),

  sendChatMessage: (peerUserId: string, body: string, imageDataUrl?: string | null) =>
    invoke<ChatPayload>("send_chat_message", {
      peerUserId,
      body,
      imageDataUrl: imageDataUrl ?? null,
    }),

  deleteChatCompletely: (kind: "peer" | "group", channelId: string) =>
    invoke<void>("delete_chat_completely", { kind, channelId }),

  setChatTimer: (kind: "peer" | "group", channelId: string, ttlSecs: number | null) =>
    invoke<void>("set_chat_timer", { kind, channelId, ttlSecs }),

  publishLocation: (
    lat: number,
    lon: number,
    accuracyM: number,
    headingDeg?: number | null,
    speedMps?: number | null,
    simulated = false
  ) =>
    invoke<MyLocation>("publish_location", {
      lat,
      lon,
      accuracyM,
      headingDeg: headingDeg ?? null,
      speedMps: speedMps ?? null,
      simulated,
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

  onGroupChat: (cb: (chat: GroupChatPayload) => void): Promise<UnlistenFn> =>
    listen<GroupChatPayload>("dump://group-chat", (ev) => cb(ev.payload)),

  onLocation: (cb: (loc: LiveDeviceTelemetry) => void): Promise<UnlistenFn> =>
    listen<LiveDeviceTelemetry>("dump://location", (ev) => cb(ev.payload)),

  onError: (cb: (err: { code: string; message: string }) => void): Promise<UnlistenFn> =>
    listen<{ code: string; message: string }>("dump://error", (ev) => cb(ev.payload)),

  onSystemNotice: (
    cb: (notice: { kind: "info" | "ok" | "warn" | "err" | "code"; text: string }) => void
  ): Promise<UnlistenFn> =>
    listen<{ kind: "info" | "ok" | "warn" | "err" | "code"; text: string }>(
      "dump://system",
      (ev) => cb(ev.payload)
    ),

  getAppVersion: () => invoke<string>("get_app_version"),

  checkForUpdate: () => invoke<UpdateAvailableInfo | null>("check_for_update"),

  installUpdate: () => invoke<string | null>("install_update"),

  triggerAccountUpdate: (version: string) =>
    invoke<void>("trigger_account_update", { version }),

  reverseGeocode: (lat: number, lon: number) =>
    invoke<string>("reverse_geocode", { lat, lon }),

  sendPing: (active?: boolean) =>
    invoke<PingEvent>("send_ping", { active: active ?? null }),

  getDeviceLocation: () => invoke<DeviceLocationFix>("get_device_location"),

  setMyColor: (color: string) => invoke<void>("set_my_color", { color }),

  setMyAvatar: (avatarDataUrl: string | null) =>
    invoke<string | null>("set_my_avatar", { avatarDataUrl }),

  setTheme: (theme: string) => invoke<string>("set_theme", { theme }),

  setAppIconTheme: (theme: string) => invoke<void>("set_app_icon_theme", { theme }),

  sendCallSignal: (signal: OutgoingCallSignal) =>
    invoke<void>("send_call_signal", { signal }),

  takePendingIncomingCall: () =>
    invoke<IncomingCallSignalEvent[]>("take_pending_incoming_call"),

  stopCallRingtone: () => invoke<void>("stop_call_ringtone"),

  onCallSignal: (cb: (ev: IncomingCallSignalEvent) => void): Promise<UnlistenFn> =>
    listen<IncomingCallSignalEvent>("dump://call-signal", (ev) => cb(ev.payload)),

  startNativeScreenShare: () => invoke<void>("start_native_screen_share"),

  stopNativeScreenShare: () => invoke<void>("stop_native_screen_share"),

  onScreenFrame: (cb: (frame: ScreenFrameEvent) => void): Promise<UnlistenFn> =>
    listen<ScreenFrameEvent>("dump://screen-frame", (ev) => cb(ev.payload)),

  checkRemoteControlPermission: (prompt: boolean) =>
    invoke<boolean>("check_remote_control_permission", { prompt }),

  setRemoteControlConsent: (allowed: boolean, peerLabel?: string | null) =>
    invoke<void>("set_remote_control_consent", { allowed, peerLabel: peerLabel ?? null }),

  onRemoteEmergencyStop: (cb: (reason: string) => void): Promise<UnlistenFn> =>
    listen<string>("dump://remote-emergency-stop", (ev) => cb(ev.payload)),

  injectRemoteInput: (event: RemoteInputEvent) =>
    invoke<void>("inject_remote_input", { event }),

  onPing: (cb: (ev: PingEvent) => void): Promise<UnlistenFn> =>
    listen<PingEvent>("dump://ping", (ev) => cb(ev.payload)),

  onUpdateProgress: (cb: (ev: UpdateProgressEvent) => void): Promise<UnlistenFn> =>
    listen<UpdateProgressEvent>("dump://update-progress", (ev) => cb(ev.payload)),

  onUpdateCheckRequested: (
    cb: (info: { version: string; notes: string }) => void
  ): Promise<UnlistenFn> =>
    listen<{ version: string; notes: string }>("dump://update-check-requested", (ev) =>
      cb(ev.payload)
    ),

  onUpdateTriggered: (
    cb: (info: { version: string; triggered_by_device_label: string }) => void
  ): Promise<UnlistenFn> =>
    listen<{ version: string; triggered_by_device_label: string }>(
      "dump://update-triggered",
      (ev) => cb(ev.payload)
    ),

  reportClientError: (payload: {
    level: "fatal" | "error" | "warn";
    source: string;
    message: string;
    stack?: string | null;
    context?: string | null;
  }) =>
    invoke<void>("report_client_error", {
      level: payload.level,
      source: payload.source,
      message: payload.message,
      stack: payload.stack ?? null,
      context: payload.context ?? null,
    }),
};
