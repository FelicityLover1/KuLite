use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    pub device: DeviceInfo,
    pub auth: AuthInfo,
    #[serde(default, rename = "lastUserid")]
    pub last_userid: u64,
    pub vip: VipState,
    pub settings: AppSettings,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceInfo {
    pub guid: String,
    pub mid: String,
    pub dev: String,
    pub mac: String,
    pub dfid: String,
    #[serde(rename = "mobileDfid")]
    pub mobile_dfid: String,
    #[serde(rename = "webDfid")]
    pub web_dfid: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthInfo {
    pub userid: u64,
    pub token: String,
    pub t1: String,
    pub nickname: String,
    pub pic: String,
    pub vip_type: i64,
    pub vip_token: String,
    #[serde(rename = "loggedInAt")]
    pub logged_in_at: u64,
    #[serde(rename = "tokenRefreshedAt")]
    pub token_refreshed_at: u64,
    #[serde(rename = "sessionExpired")]
    pub session_expired: bool,
}

impl AuthInfo {
    pub fn is_logged_in(&self) -> bool {
        self.userid > 0 && !self.token.is_empty()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VipLayerItem {
    pub label: String,
    #[serde(rename = "expireTime")]
    pub expire_time: String,
    #[serde(rename = "productType")]
    pub product_type: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VipDetailSummary {
    #[serde(rename = "isVip")]
    pub is_vip: bool,
    #[serde(rename = "productName")]
    pub product_name: String,
    #[serde(rename = "expireTime")]
    pub expire_time: String,
    pub items: Vec<VipLayerItem>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VipState {
    #[serde(rename = "lastClaimDay")]
    pub last_claim_day: String,
    #[serde(rename = "lastClaimStatus")]
    pub last_claim_status: String,
    #[serde(rename = "lastClaimMessage")]
    pub last_claim_message: String,
    #[serde(rename = "lastUpgradeDay")]
    pub last_upgrade_day: String,
    #[serde(rename = "lastUpgradeMessage")]
    pub last_upgrade_message: String,
    pub detail: Option<VipDetailSummary>,
    #[serde(rename = "userInfoVipDates")]
    pub user_info_vip_dates: Vec<VipLayerItem>,
    #[serde(rename = "updatedAt")]
    pub updated_at: u64,
}

fn default_quality() -> String {
    "128".to_string()
}
fn default_max_cache_mb() -> u64 {
    500
}
fn default_true() -> bool {
    true
}
fn default_theme() -> String {
    "sky".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    #[serde(default = "default_quality")]
    pub quality: String,
    #[serde(rename = "maxCacheMB", default = "default_max_cache_mb")]
    pub max_cache_mb: u64,
    #[serde(rename = "autoCachePlaylists")]
    pub auto_cache_playlists: Vec<String>,
    #[serde(rename = "precacheNext")]
    pub precache_next: bool,
    #[serde(rename = "lowDataMode")]
    pub low_data_mode: bool,
    #[serde(rename = "autoClaimVip", default = "default_true")]
    pub auto_claim_vip: bool,
    #[serde(rename = "autoUpgradeVip", default = "default_true")]
    pub auto_upgrade_vip: bool,
    #[serde(rename = "autoResume", default = "default_true")]
    pub auto_resume: bool,
    #[serde(rename = "minimizeToTray", default = "default_true")]
    pub minimize_to_tray: bool,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(rename = "cacheDir")]
    pub cache_dir: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            quality: default_quality(),
            max_cache_mb: default_max_cache_mb(),
            auto_cache_playlists: Vec::new(),
            precache_next: false,
            low_data_mode: true,
            auto_claim_vip: true,
            auto_upgrade_vip: true,
            auto_resume: true,
            minimize_to_tray: true,
            theme: default_theme(),
            cache_dir: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackInfo {
    pub hash: String,
    pub name: String,
    pub artist: String,
    pub album: String,
    pub album_id: String,
    pub album_audio_id: i64,
    pub mixsongid: i64,
    pub fileid: i64,
    pub duration: u32,
    pub cover: String,
    pub size128: u64,
    pub privilege: i64,
    #[serde(default, rename = "addTime")]
    pub add_time: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaylistInfo {
    pub key: String,
    pub listid: i64,
    pub gid: String,
    pub name: String,
    pub count: u32,
    pub pic: String,
    #[serde(rename = "isLike")]
    pub is_like: bool,
    #[serde(rename = "isOwn")]
    pub is_own: bool,
    pub creator: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaylistsMetaFile {
    pub playlists: Option<Vec<PlaylistInfo>>,
    #[serde(rename = "playlistsAt")]
    pub playlists_at: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaylistTracksCache {
    pub tracks: Vec<TrackInfo>,
    pub total: usize,
    #[serde(rename = "loadedPages")]
    pub loaded_pages: u32,
    pub pagesize: u32,
    #[serde(rename = "updatedAt")]
    pub updated_at: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheEntry {
    pub key: String,
    pub hash: String,
    pub quality: String,
    pub filename: String,
    pub ext: String,
    pub mime: String,
    pub size: u64,
    pub name: String,
    pub artist: String,
    pub album: String,
    pub duration: u32,
    #[serde(rename = "playlistKeys")]
    pub playlist_keys: Vec<String>,
    #[serde(rename = "createdAt")]
    pub created_at: u64,
    #[serde(rename = "lastAccessed")]
    pub last_accessed: u64,
    pub hits: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheIndexFile {
    #[serde(rename = "savedTrafficBytes")]
    pub saved_traffic_bytes: u64,
    pub entries: HashMap<String, CacheEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryItem {
    pub hash: String,
    pub name: String,
    pub artist: String,
    pub album: String,
    pub album_id: String,
    pub album_audio_id: i64,
    pub mixsongid: i64,
    pub duration: u32,
    pub cover: String,
    #[serde(rename = "sourceType")]
    pub source_type: String,
    #[serde(rename = "sourceKey")]
    pub source_key: String,
    #[serde(rename = "sourceName")]
    pub source_name: String,
    #[serde(rename = "playedAt")]
    pub played_at: u64,
    #[serde(rename = "playCount")]
    pub play_count: u32,
}

impl HistoryItem {
    pub fn to_track(&self) -> TrackInfo {
        TrackInfo {
            hash: self.hash.clone(),
            name: self.name.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            album_id: self.album_id.clone(),
            album_audio_id: self.album_audio_id,
            mixsongid: self.mixsongid,
            fileid: 0,
            duration: self.duration,
            cover: self.cover.clone(),
            size128: 0,
            privilege: 0,
            add_time: self.played_at,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaylistRef {
    pub key: String,
    pub gid: String,
    pub listid: i64,
    pub name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaybackSnapshot {
    #[serde(rename = "sourceType")]
    pub source_type: String,
    #[serde(rename = "sourceKey")]
    pub source_key: String,
    #[serde(rename = "playlistMeta")]
    pub playlist_meta: Option<PlaylistRef>,
    #[serde(rename = "radioChannel")]
    pub radio_channel: String,
    #[serde(rename = "radioPool")]
    pub radio_pool: i32,
    pub track: Option<TrackInfo>,
    pub queue: Vec<TrackInfo>,
    pub index: usize,
    #[serde(rename = "currentTime")]
    pub current_time: f64,
    pub volume: f64,
    pub mode: String,
    #[serde(rename = "wasPlaying")]
    pub was_playing: bool,
    #[serde(rename = "savedAt")]
    pub saved_at: u64,
}
