use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Macos,
    Windows,
    Ios,
    Android,
    Linux,
    Unknown,
}

impl Platform {
    pub fn current() -> Self {
        #[cfg(target_os = "macos")]
        return Self::Macos;
        #[cfg(target_os = "windows")]
        return Self::Windows;
        #[cfg(target_os = "ios")]
        return Self::Ios;
        #[cfg(target_os = "android")]
        return Self::Android;
        #[cfg(target_os = "linux")]
        return Self::Linux;
        #[cfg(not(any(
            target_os = "macos",
            target_os = "windows",
            target_os = "ios",
            target_os = "android",
            target_os = "linux"
        )))]
        return Self::Unknown;
    }

    pub fn default_label(&self) -> &'static str {
        match self {
            Self::Macos => "mac",
            Self::Windows => "windows",
            Self::Ios => "iphone",
            Self::Android => "android",
            Self::Linux => "linux",
            Self::Unknown => "terminal",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum CodeType {
    /// Bootstrap admin code minted by the server operator to admit initial user(s).
    Root,
    /// Onboarding invite code: creates account + binds first device + auto-pairs with inviter.
    Inv,
    /// Peer-to-peer contact code: mutually links two existing accounts (no user search).
    Pair,
    /// Multi-device link code: attaches a new device (e.g. iphone, mac) to an existing account.
    Link,
    /// Group invite code: joins an existing account into a private E2EE group chat.
    Grp,
}

impl CodeType {
    pub fn prefix(&self) -> &'static str {
        match self {
            Self::Root => "ROOT",
            Self::Inv => "INV",
            Self::Pair => "PAIR",
            Self::Link => "LINK",
            Self::Grp => "GRP",
        }
    }

    pub fn from_code(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().to_ascii_uppercase();
        if trimmed.starts_with("ROOT-") {
            Some(Self::Root)
        } else if trimmed.starts_with("INV-") {
            Some(Self::Inv)
        } else if trimmed.starts_with("PAIR-") {
            Some(Self::Pair)
        } else if trimmed.starts_with("LINK-") {
            Some(Self::Link)
        } else if trimmed.starts_with("GRP-") {
            Some(Self::Grp)
        } else {
            None
        }
    }

    pub fn default_ttl_secs(&self) -> u64 {
        match self {
            Self::Root => 7 * 24 * 3600,
            Self::Inv => 24 * 3600,
            Self::Pair => 15 * 60,
            Self::Link => 5 * 60,
            Self::Grp => 24 * 3600,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LocationPrecision {
    #[default]
    Live,
    Fuzzy,
    Ghost,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub device_id: Uuid,
    pub user_id: Uuid,
    pub label: String,
    pub platform: Platform,
    pub ed25519_pubkey: String,
    pub x25519_pubkey: String,
    pub online: bool,
    pub last_seen_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerSummary {
    pub user_id: Uuid,
    pub callsign: String,
    pub devices: Vec<DeviceInfo>,
    pub share_mode_from_me: LocationPrecision,
    pub linked_at_ms: i64,
    #[serde(default)]
    pub invited_by_callsign: Option<String>,
    #[serde(default)]
    pub invited_count: u64,
    #[serde(default)]
    pub joined_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupMember {
    pub user_id: Uuid,
    pub callsign: String,
    pub devices: Vec<DeviceInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupSummary {
    pub group_id: Uuid,
    pub name: String,
    pub created_by: Uuid,
    pub created_at_ms: i64,
    pub members: Vec<GroupMember>,
}

// --- REST API DTOs ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedeemOnboardingRequest {
    pub code: String,
    pub callsign: String,
    pub device_label: String,
    pub platform: Platform,
    pub ed25519_pubkey: String,
    pub x25519_pubkey: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedeemLinkRequest {
    pub code: String,
    pub device_label: String,
    pub platform: Platform,
    pub ed25519_pubkey: String,
    pub x25519_pubkey: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthSessionResponse {
    pub user_id: Uuid,
    pub device_id: Uuid,
    pub callsign: String,
    pub device_label: String,
    pub auth_token: String,
    pub peers: Vec<PeerSummary>,
    pub own_devices: Vec<DeviceInfo>,
    #[serde(default)]
    pub groups: Vec<GroupSummary>,
    #[serde(default)]
    pub invited_by_callsign: Option<String>,
    #[serde(default)]
    pub invited_count: u64,
    #[serde(default)]
    pub joined_at_ms: i64,
    #[serde(default)]
    pub theme: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChallengeRequest {
    pub device_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChallengeResponse {
    pub challenge_id: Uuid,
    pub nonce: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyChallengeRequest {
    pub device_id: Uuid,
    pub challenge_id: Uuid,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateCodeRequest {
    pub code_type: CodeType,
    pub ttl_secs: Option<u64>,
    #[serde(default)]
    pub group_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateCodeResponse {
    pub code: String,
    pub code_type: CodeType,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedeemPairRequest {
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedeemPairResponse {
    pub peer: PeerSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateShareModeRequest {
    pub peer_user_id: Option<Uuid>,
    pub mode: LocationPrecision,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevokePeerRequest {
    pub peer_user_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevokeDeviceRequest {
    pub device_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateThemeRequest {
    pub theme: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateGroupRequest {
    pub name: String,
    #[serde(default)]
    pub member_user_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateGroupResponse {
    pub group: GroupSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddGroupMemberRequest {
    pub group_id: Uuid,
    pub user_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LeaveGroupRequest {
    pub group_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedeemGroupRequest {
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedeemGroupResponse {
    pub group: GroupSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

// --- Automatic Client Error & Crash Reporting ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientErrorReport {
    /// Severity level: "fatal", "error", or "warn".
    pub level: String,
    /// Origin of the error: e.g. "rust_panic", "rust_engine", "webview_error",
    /// "webview_rejection", "android_crash", "android_error".
    pub source: String,
    pub app_version: String,
    pub platform: String,
    #[serde(default)]
    pub os_info: Option<String>,
    pub message: String,
    #[serde(default)]
    pub stack: Option<String>,
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub client_ts_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientErrorReportResponse {
    pub ok: bool,
    pub id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredErrorReport {
    pub id: i64,
    pub user_id: Option<Uuid>,
    pub device_id: Option<Uuid>,
    pub callsign: Option<String>,
    pub device_label: Option<String>,
    pub platform: String,
    pub app_version: String,
    pub os_info: Option<String>,
    pub level: String,
    pub source: String,
    pub message: String,
    pub stack: Option<String>,
    pub context: Option<String>,
    pub client_ts_ms: i64,
    pub received_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListErrorLogsResponse {
    pub logs: Vec<StoredErrorReport>,
}

// --- E2EE Envelopes & Decrypted Payloads ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedEnvelope {
    pub recipient_device_id: Uuid,
    pub sender_x25519_pubkey: String,
    pub nonce: String,
    pub ciphertext: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CallKind {
    Audio,
    Video,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CallSignalKind {
    Offer,
    Answer,
    IceCandidate,
    RenegotiateOffer,
    RenegotiateAnswer,
    Hangup,
    Reject,
    Busy,
    AnsweredElsewhere,
    MediaState,
    RemoteRequest,
    RemoteAccept,
    RemoteDeny,
    RemoteRevoke,
    RemoteInput,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ChatControl {
    DeleteAll,
    SetTimer {
        ttl_secs: Option<u64>,
    },
    /// Flashes (or stops flashing) the sender's position on every friend's live map.
    Ping {
        lat: f64,
        lon: f64,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        simulated: bool,
        #[serde(default = "default_true")]
        active: bool,
    },
    /// Syncs the user's profile photo across all of their own linked devices.
    SyncAvatar {
        #[serde(default)]
        avatar_data_url: Option<String>,
        #[serde(default)]
        updated_at_ms: i64,
    },
    /// Real-time E2EE WebRTC call signaling (offer/answer/ICE/hangup/media state).
    CallSignal {
        call_id: Uuid,
        kind: CallSignalKind,
        #[serde(default)]
        call_kind: Option<CallKind>,
        #[serde(default)]
        sdp: Option<String>,
        #[serde(default)]
        candidate: Option<String>,
        #[serde(default)]
        sdp_mid: Option<String>,
        #[serde(default)]
        sdp_mline_index: Option<u32>,
        #[serde(default)]
        audio_muted: Option<bool>,
        #[serde(default)]
        video_enabled: Option<bool>,
        #[serde(default)]
        screen_sharing: Option<bool>,
        #[serde(default)]
        remote_payload: Option<String>,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default)]
        target_device_id: Option<Uuid>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatPayload {
    pub msg_id: Uuid,
    /// Conversation partner user_id (so synced copies on the sender's other devices route to the right chat).
    pub conversation_peer_id: Uuid,
    pub sender_user_id: Uuid,
    pub sender_device_id: Uuid,
    pub sender_callsign: String,
    pub sender_device_label: String,
    pub body: String,
    pub sent_at_ms: i64,
    #[serde(default)]
    pub image_data_url: Option<String>,
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub control: Option<ChatControl>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupChatPayload {
    pub msg_id: Uuid,
    pub group_id: Uuid,
    pub sender_user_id: Uuid,
    pub sender_device_id: Uuid,
    pub sender_callsign: String,
    pub sender_device_label: String,
    pub body: String,
    pub sent_at_ms: i64,
    #[serde(default)]
    pub image_data_url: Option<String>,
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub control: Option<ChatControl>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HomeLocation {
    pub lat: f64,
    pub lon: f64,
    pub detected_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocationPayload {
    pub sender_user_id: Uuid,
    pub sender_device_id: Uuid,
    pub sender_callsign: String,
    pub sender_device_label: String,
    pub lat: f64,
    pub lon: f64,
    pub accuracy_m: f32,
    pub heading_deg: Option<f32>,
    pub speed_mps: Option<f32>,
    pub precision: LocationPrecision,
    pub ts_ms: i64,
    /// Sender-chosen map colour (`#rrggbb`), shown on every friend's map.
    #[serde(default)]
    pub color: Option<String>,
    /// True when the sender is broadcasting a desktop simulated position rather than real GPS.
    #[serde(default)]
    pub simulated: bool,
    /// Automatically detected home position (spent >= 8 hours in a single day at this spot).
    #[serde(default)]
    pub home: Option<HomeLocation>,
    /// Compact compressed profile photo data URL (`data:image/...`), shown on map pins & cluster pills.
    #[serde(default)]
    pub avatar_data_url: Option<String>,
    /// Timestamp (ms) when `avatar_data_url` was last set or cleared, used to sync across own devices.
    #[serde(default)]
    pub avatar_updated_at_ms: i64,
}

// --- WebSocket Protocol ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct UpdateAnnouncement {
    #[serde(default)]
    pub desktop_version: Option<String>,
    #[serde(default)]
    pub desktop_notes: Option<String>,
    #[serde(default)]
    pub android_version: Option<String>,
    #[serde(default)]
    pub android_notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientWsMessage {
    SendChat {
        msg_id: Uuid,
        recipient_user_id: Uuid,
        envelopes: Vec<EncryptedEnvelope>,
    },
    SendGroupChat {
        msg_id: Uuid,
        group_id: Uuid,
        envelopes: Vec<EncryptedEnvelope>,
    },
    SendLocation {
        envelopes: Vec<EncryptedEnvelope>,
    },
    ClearLocation,
    TriggerAccountUpdate {
        version: String,
    },
    Ping {
        ts_ms: i64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerWsMessage {
    Ready {
        user_id: Uuid,
        device_id: Uuid,
        callsign: String,
        device_label: String,
        peers: Vec<PeerSummary>,
        own_devices: Vec<DeviceInfo>,
        #[serde(default)]
        groups: Vec<GroupSummary>,
        #[serde(default)]
        latest_update: Option<UpdateAnnouncement>,
        #[serde(default)]
        invited_by_callsign: Option<String>,
        #[serde(default)]
        invited_count: u64,
        #[serde(default)]
        joined_at_ms: i64,
        #[serde(default)]
        theme: Option<String>,
    },
    UpdateAvailable {
        update: UpdateAnnouncement,
    },
    UpdateTriggered {
        version: String,
        triggered_by_device_id: Uuid,
        triggered_by_device_label: String,
    },
    ChatEnvelope {
        msg_id: Uuid,
        sender_user_id: Uuid,
        sender_device_id: Uuid,
        envelope: EncryptedEnvelope,
        server_ts_ms: i64,
    },
    GroupChatEnvelope {
        msg_id: Uuid,
        group_id: Uuid,
        sender_user_id: Uuid,
        sender_device_id: Uuid,
        envelope: EncryptedEnvelope,
        server_ts_ms: i64,
    },
    LocationEnvelope {
        sender_user_id: Uuid,
        sender_device_id: Uuid,
        envelope: EncryptedEnvelope,
        server_ts_ms: i64,
    },
    LocationCleared {
        sender_user_id: Uuid,
        sender_device_id: Uuid,
    },
    PeerUpdated {
        peer: PeerSummary,
    },
    PeerRemoved {
        peer_user_id: Uuid,
    },
    GroupUpdated {
        group: GroupSummary,
    },
    GroupRemoved {
        group_id: Uuid,
    },
    OwnDevicesUpdated {
        devices: Vec<DeviceInfo>,
    },
    ThemeUpdated {
        theme: String,
    },
    Pong {
        ts_ms: i64,
    },
    Error {
        code: String,
        message: String,
    },
}
