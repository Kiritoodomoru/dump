export type Platform = "macos" | "windows" | "ios" | "android" | "linux" | "unknown";
export type CodeType = "ROOT" | "INV" | "PAIR" | "LINK" | "GRP";
export type LocationPrecision = "live" | "fuzzy" | "ghost";

export interface DeviceInfo {
  device_id: string;
  user_id: string;
  label: string;
  platform: Platform;
  ed25519_pubkey: string;
  x25519_pubkey: string;
  online: boolean;
  last_seen_ms: number;
}

export interface PeerSummary {
  user_id: string;
  callsign: string;
  devices: DeviceInfo[];
  share_mode_from_me: LocationPrecision;
  linked_at_ms: number;
  invited_by_callsign?: string | null;
  invited_count?: number;
  joined_at_ms?: number;
}

export interface GroupMember {
  user_id: string;
  callsign: string;
  devices: DeviceInfo[];
}

export interface GroupSummary {
  group_id: string;
  name: string;
  created_by: string;
  created_at_ms: number;
  members: GroupMember[];
}

export type ChatControl =
  | { action: "delete_all" }
  | { action: "set_timer"; ttl_secs: number | null };

export interface ChatPayload {
  msg_id: string;
  conversation_peer_id: string;
  sender_user_id: string;
  sender_device_id: string;
  sender_callsign: string;
  sender_device_label: string;
  body: string;
  sent_at_ms: number;
  image_data_url?: string | null;
  expires_at_ms?: number | null;
  control?: ChatControl | null;
}

export interface GroupChatPayload {
  msg_id: string;
  group_id: string;
  sender_user_id: string;
  sender_device_id: string;
  sender_callsign: string;
  sender_device_label: string;
  body: string;
  sent_at_ms: number;
  image_data_url?: string | null;
  expires_at_ms?: number | null;
  control?: ChatControl | null;
}

export interface MyLocation {
  lat: number;
  lon: number;
  accuracy_m: number;
  heading_deg: number | null;
  speed_mps: number | null;
  ts_ms: number;
  simulated?: boolean;
}

export interface HomeLocation {
  lat: number;
  lon: number;
  detected_at_ms: number;
}

export interface LiveDeviceTelemetry {
  user_id: string;
  device_id: string;
  callsign: string;
  device_label: string;
  lat: number;
  lon: number;
  accuracy_m: number;
  heading_deg: number | null;
  speed_mps: number | null;
  precision: LocationPrecision;
  ts_ms: number;
  distance_m: number | null;
  distance_label: string | null;
  bearing_deg: number | null;
  cardinal: string | null;
  arrow: string | null;
  color?: string | null;
  simulated?: boolean;
  home?: HomeLocation | null;
  avatar_data_url?: string | null;
}

export interface PingEvent {
  user_id: string;
  callsign: string;
  device_label: string;
  lat: number;
  lon: number;
  color: string | null;
  simulated?: boolean;
  active?: boolean;
  ts_ms: number;
}

export interface DeviceLocationFix {
  lat: number;
  lon: number;
  accuracy_m: number;
  heading_deg: number | null;
  speed_mps: number | null;
  provider: string;
}

export interface SessionSummary {
  server_url: string;
  user_id: string;
  device_id: string;
  callsign: string;
  device_label: string;
  platform: Platform;
  fingerprint: string;
  invited_by_callsign?: string | null;
  invited_count?: number;
  joined_at_ms?: number;
}

export interface ClientSnapshot {
  session: SessionSummary | null;
  connected: boolean;
  precision: LocationPrecision;
  peers: PeerSummary[];
  groups: GroupSummary[];
  own_devices: DeviceInfo[];
  messages: Record<string, ChatPayload[]>;
  group_messages: Record<string, GroupChatPayload[]>;
  chat_timers?: Record<string, number>;
  my_color?: string | null;
  theme?: string | null;
  my_ping_active?: boolean;
  locations: Record<string, LiveDeviceTelemetry>;
  my_location: MyLocation | null;
  my_home?: HomeLocation | null;
  my_avatar?: string | null;
}

export interface CreateCodeResponse {
  code: string;
  code_type: CodeType;
  expires_at_ms: number;
}

export interface WhoisDeviceEntry {
  device_id: string;
  label: string;
  platform: Platform;
  online: boolean;
  fingerprint: string;
  last_seen_ms: number;
  telemetry: LiveDeviceTelemetry | null;
}

export interface WhoisInfo {
  user_id: string;
  callsign: string;
  linked_at_ms: number;
  share_mode_from_me: LocationPrecision;
  devices: WhoisDeviceEntry[];
}

export interface SystemLogLine {
  id: string;
  ts_ms: number;
  kind: "info" | "ok" | "warn" | "err" | "code";
  text: string;
}

export interface UpdateAvailableInfo {
  current_version: string;
  version: string;
  notes: string;
  platform: string;
}

export interface UpdateProgressEvent {
  downloaded: number;
  total: number | null;
  percent: number | null;
  stage: string;
}

export type CallKind = "audio" | "video";

export type CallSignalKind =
  | "offer"
  | "answer"
  | "ice_candidate"
  | "renegotiate_offer"
  | "renegotiate_answer"
  | "hangup"
  | "reject"
  | "busy"
  | "answered_elsewhere"
  | "media_state"
  | "remote_request"
  | "remote_accept"
  | "remote_deny"
  | "remote_revoke"
  | "remote_input";

export interface OutgoingCallSignal {
  peer_user_id: string;
  target_device_id?: string | null;
  sync_own_devices?: boolean;
  call_id: string;
  kind: CallSignalKind;
  call_kind?: CallKind | null;
  sdp?: string | null;
  candidate?: string | null;
  sdp_mid?: string | null;
  sdp_mline_index?: number | null;
  audio_muted?: boolean | null;
  video_enabled?: boolean | null;
  screen_sharing?: boolean | null;
  remote_payload?: string | null;
  reason?: string | null;
}

export interface IncomingCallSignalEvent {
  call_id: string;
  from_user_id: string;
  from_device_id: string;
  from_callsign: string;
  from_device_label: string;
  from_own_account: boolean;
  kind: CallSignalKind;
  call_kind: CallKind | null;
  sdp: string | null;
  candidate: string | null;
  sdp_mid: string | null;
  sdp_mline_index: number | null;
  audio_muted: boolean | null;
  video_enabled: boolean | null;
  screen_sharing: boolean | null;
  remote_payload: string | null;
  reason: string | null;
  ts_ms: number;
}

export interface ScreenFrameEvent {
  data_url: string;
  width: number;
  height: number;
}

export interface RemoteInputEvent {
  kind: "move" | "down" | "up" | "click" | "dblclick" | "scroll" | "swipe" | "key" | "text" | "nav";
  nx?: number;
  ny?: number;
  end_nx?: number;
  end_ny?: number;
  button?: "left" | "right" | "middle";
  dx?: number;
  dy?: number;
  duration_ms?: number;
  key?: string;
  code?: string;
  action?: "down" | "up" | "press" | "back" | "home" | "recents";
  ctrl?: boolean;
  alt?: boolean;
  shift?: boolean;
  meta?: boolean;
  text?: string;
}
