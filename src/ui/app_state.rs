use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::ipc::DaemonSnapshot;
use crate::kugou::KugouClient;
use crate::models::*;
use crate::store::{unix_millis, DataStore};

pub const WM_APP_UI_EVENT: u32 = WM_APP + 120;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActiveView {
    Radio,
    Playlist,
    History,
    Search,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Default,
    Time,
    Name,
    Artist,
    Album,
    Duration,
    Status,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SortSpec {
    pub key: SortKey,
    pub asc: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            key: SortKey::Default,
            asc: true,
        }
    }
}

const LOCALE_ZH_CN: [u16; 6] = [b'z' as u16, b'h' as u16, b'-' as u16, b'C' as u16, b'N' as u16, 0];
const NORM_IGNORECASE_FLAG: u32 = 0x0000_0001;
const SORT_DIGITSASNUMBERS_FLAG: u32 = 0x0000_0008;
const LCMAP_SORTKEY_FLAG: u32 = 0x0000_0400;

#[link(name = "kernel32")]
extern "system" {
    fn CompareStringEx(
        locale_name: *const u16,
        dw_cmp_flags: u32,
        lp_string1: *const u16,
        cch_count1: i32,
        lp_string2: *const u16,
        cch_count2: i32,
        lp_version_information: *const core::ffi::c_void,
        lp_reserved: *const core::ffi::c_void,
        lparam: isize,
    ) -> i32;

    fn LCMapStringEx(
        locale_name: *const u16,
        dw_map_flags: u32,
        lp_src_str: *const u16,
        cch_src: i32,
        lp_dest_str: *mut u8,
        cch_dest: i32,
        lp_version_information: *const core::ffi::c_void,
        lp_reserved: *const core::ffi::c_void,
        sort_handle: isize,
    ) -> i32;
}

/// 预计算 Windows 原生 zh-CN 拼音 + 自然数字排序键（O(N) 一次生成，比 O(N log N) CompareStringEx 快 5~10 倍）
pub fn zh_sort_key(s: &str) -> Vec<u8> {
    if s.is_empty() {
        return Vec::new();
    }
    let mut stack = [0u16; 96];
    let mut len = 0usize;
    let mut overflow = false;
    for u in s.encode_utf16() {
        if len < stack.len() {
            stack[len] = u;
            len += 1;
        } else {
            overflow = true;
            break;
        }
    }
    let heap: Vec<u16>;
    let (ptr, clen) = if overflow {
        heap = s.encode_utf16().collect();
        (heap.as_ptr(), heap.len() as i32)
    } else {
        (stack.as_ptr(), len as i32)
    };
    let flags = LCMAP_SORTKEY_FLAG | NORM_IGNORECASE_FLAG | SORT_DIGITSASNUMBERS_FLAG;
    let needed = unsafe {
        LCMapStringEx(
            LOCALE_ZH_CN.as_ptr(),
            flags,
            ptr,
            clen,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    if needed <= 0 {
        return s.to_lowercase().into_bytes();
    }
    let mut out = vec![0u8; needed as usize];
    let written = unsafe {
        LCMapStringEx(
            LOCALE_ZH_CN.as_ptr(),
            flags,
            ptr,
            clen,
            out.as_mut_ptr(),
            needed,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    if written > 0 {
        out.truncate(written as usize);
        out
    } else {
        s.to_lowercase().into_bytes()
    }
}

/// Windows 原生 zh-CN 拼音 + 自然数字直接比较（适合小列表，零额外数组开销）
pub fn cmp_zh_natural(a: &str, b: &str) -> std::cmp::Ordering {
    let mut buf_a = [0u16; 96];
    let mut buf_b = [0u16; 96];
    let mut len_a = 0usize;
    let mut overflow_a = false;
    for u in a.encode_utf16() {
        if len_a < buf_a.len() {
            buf_a[len_a] = u;
            len_a += 1;
        } else {
            overflow_a = true;
            break;
        }
    }
    let mut len_b = 0usize;
    let mut overflow_b = false;
    for u in b.encode_utf16() {
        if len_b < buf_b.len() {
            buf_b[len_b] = u;
            len_b += 1;
        } else {
            overflow_b = true;
            break;
        }
    }
    let vec_a: Vec<u16>;
    let vec_b: Vec<u16>;
    let (pa, la) = if overflow_a {
        vec_a = a.encode_utf16().collect();
        (vec_a.as_ptr(), vec_a.len() as i32)
    } else {
        (buf_a.as_ptr(), len_a as i32)
    };
    let (pb, lb) = if overflow_b {
        vec_b = b.encode_utf16().collect();
        (vec_b.as_ptr(), vec_b.len() as i32)
    } else {
        (buf_b.as_ptr(), len_b as i32)
    };
    let res = unsafe {
        CompareStringEx(
            LOCALE_ZH_CN.as_ptr(),
            NORM_IGNORECASE_FLAG | SORT_DIGITSASNUMBERS_FLAG,
            pa,
            la,
            pb,
            lb,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    match res {
        1 => std::cmp::Ordering::Less,
        2 => std::cmp::Ordering::Equal,
        3 => std::cmp::Ordering::Greater,
        _ => a.to_lowercase().cmp(&b.to_lowercase()),
    }
}

#[inline]
fn apply_dir(ord: std::cmp::Ordering, asc: bool) -> std::cmp::Ordering {
    if asc { ord } else { ord.reverse() }
}

/// 列表内不区分大小写子串查找（ASCII 关键词走零分配快速路径）
#[inline]
fn contains_ci(hay: &str, needle_lower: &str, needle_ascii: bool) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_ascii {
        let hb = hay.as_bytes();
        let nb = needle_lower.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        return hb
            .windows(nb.len())
            .any(|w| w.iter().zip(nb.iter()).all(|(&a, &b)| a.to_ascii_lowercase() == b));
    }
    hay.to_lowercase().contains(needle_lower)
}

#[derive(Clone, Debug)]
pub struct LyricLine {
    pub sec: f64,
    pub text: String,
}

pub enum UiEvent {
    PlaylistsLoaded(Result<Vec<PlaylistInfo>, String>),
    PlaylistLoadProgress {
        key: String,
        loaded: usize,
        total: usize,
    },
    PlaylistTracksLoaded {
        key: String,
        tracks: Vec<TrackInfo>,
        total: usize,
        loaded_pages: u32,
        append: bool,
        already_saved: bool,
    },
    SearchDone {
        keyword: String,
        res: Result<Vec<TrackInfo>, String>,
    },
    LyricsLoaded {
        hash: String,
        lrc: String,
    },
    FavoriteDone(Result<(String, String), String>),
    CoverArtLoaded {
        hash: String,
        bytes: Vec<u8>,
    },
    AvatarLoaded {
        uid: u64,
        bytes: Vec<u8>,
    },
}

pub fn post_ui_event(hwnd_raw: usize, queue: &Arc<Mutex<VecDeque<UiEvent>>>, ev: UiEvent) {
    if let Ok(mut q) = queue.lock() {
        q.push_back(ev);
    }
    unsafe {
        let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_APP_UI_EVENT, WPARAM(0), LPARAM(0));
    }
}

/// 兼容标准 LRC ([mm:ss.xx] / [mm:ss.xxx] / [mm:ss:xx]) 及 [offset:±ms] 标签
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    let mut offset_sec = 0.0f64;

    for raw in lrc.trim_start_matches('\u{feff}').lines() {
        let mut rest = raw.trim();
        if rest.is_empty() {
            continue;
        }
        let mut times = Vec::new();
        while rest.starts_with('[') {
            if let Some(end) = rest.find(']') {
                let tag = &rest[1..end];
                if let Some(off_str) = tag
                    .strip_prefix("offset:")
                    .or_else(|| tag.strip_prefix("OFFSET:"))
                {
                    if let Ok(ms) = off_str.trim().parse::<f64>() {
                        offset_sec = ms / 1000.0;
                    }
                } else if let Some((mm, ss_raw)) = tag.split_once(':') {
                    if let Ok(m) = mm.trim().parse::<u32>() {
                        let sec_opt = if let Some((s_int, s_frac)) = ss_raw.split_once(':') {
                            let si = s_int.trim().parse::<f64>().ok();
                            let sf = format!("0.{}", s_frac.trim()).parse::<f64>().ok();
                            si.zip(sf).map(|(a, b)| a + b)
                        } else {
                            ss_raw.trim().parse::<f64>().ok()
                        };
                        if let Some(s) = sec_opt {
                            if s.is_finite() && s >= 0.0 {
                                times.push((m as f64) * 60.0 + s);
                            }
                        }
                    }
                }
                rest = &rest[end + 1..];
            } else {
                break;
            }
        }
        let text = rest.trim();
        if text.is_empty() {
            continue;
        }
        for sec in times {
            out.push(LyricLine {
                sec,
                text: text.to_string(),
            });
        }
    }
    if offset_sec != 0.0 {
        for l in &mut out {
            l.sec = (l.sec - offset_sec).max(0.0);
        }
    }
    out.sort_by(|a, b| a.sec.partial_cmp(&b.sec).unwrap_or(std::cmp::Ordering::Equal));
    out
}

pub fn fmt_relative_time(ts_ms: u64) -> String {
    if ts_ms == 0 {
        return String::new();
    }
    let now = unix_millis();
    let diff = now.saturating_sub(ts_ms) / 1000;
    if diff < 60 {
        "刚刚".into()
    } else if diff < 3600 {
        format!("{}分钟前", diff / 60)
    } else if diff < 86400 {
        format!("{}小时前", diff / 3600)
    } else {
        format!("{}天前", diff / 86400)
    }
}

pub fn channel_label(ch: &str) -> &'static str {
    match ch {
        "heart" => "专属红心电台",
        "small" => "小众宝藏",
        "peak" => "30s 副歌",
        "radio" => "风格电台",
        "daily" => "每日推荐",
        _ => "红心发现",
    }
}

pub struct PlayerModel {
    pub store: Arc<DataStore>,
    pub api: Arc<KugouClient>,
    pub events: Arc<Mutex<VecDeque<UiEvent>>>,

    pub active_view: ActiveView,
    pub playlists: Vec<PlaylistInfo>,
    pub current_playlist: Option<PlaylistInfo>,
    pub current_pl_tracks: Vec<TrackInfo>,
    pub current_pl_filtered: Vec<usize>,
    pub current_pl_total: usize,
    pub current_pl_pages: u32,
    pub pl_filter: String,
    pub playlist_loading_all: Arc<AtomicBool>,

    pub radio_channel: String,
    pub radio_pool: i32,
    pub radio_queue: Vec<TrackInfo>,
    pub radio_filtered: Vec<usize>,
    pub radio_loading: bool,

    pub history_items: Vec<HistoryItem>,
    pub history_filtered: Vec<usize>,
    pub history_filter: String,

    pub search_tracks: Vec<TrackInfo>,
    pub search_filtered: Vec<usize>,
    pub search_keyword: String,
    pub cached_entries_view: Vec<CacheEntry>,
    pub cached_hashes: HashSet<String>,
    pub liked_hashes: HashSet<String>,
    pub cached_filtered: Vec<usize>,
    pub cached_filter: String,
    pub cache_total_bytes: u64,
    pub cache_max_bytes: u64,
    pub cache_saved_bytes: u64,
    pub cache_count: usize,
    pub cache_unit_gb: bool,

    pub sort_radio: SortSpec,
    pub sort_playlist: SortSpec,
    pub sort_history: SortSpec,
    pub sort_search: SortSpec,
    pub sort_cached: SortSpec,

    // 由后台 Daemon 通过 IPC 同步的播放态镜像
    pub source_type: String,
    pub source_key: String,
    pub playlist_meta: Option<PlaylistRef>,
    pub current_track: Option<TrackInfo>,
    pub play_mode: String, // "loop" | "one" | "shuffle"
    pub status_badge: String,
    pub status_color_kind: u8,
    pub loading_hash: String,
    pub is_playing: bool,
    pub volume: f64,
    pub last_pos_sec: f64,
    pub last_dur_sec: f64,
    pub last_painted_sec: u32,
    pub last_painted_dur: u32,
    pub daemon_private_mb: f64,
    pub initial_sync_done: bool,

    pub started_at_ms: u64,
    pub startup_trimmed: bool,

    pub lyrics_open: bool,
    pub lyrics_loading: bool,
    pub lyrics_hash: String,
    pub lyrics_lines: Vec<LyricLine>,
    pub active_lyric_idx: Option<usize>,

    pub toast_text: String,
    pub toast_expire_ms: u64,
    pub pre_mute_vol: f64,
    pub locate_flash_hash: String,
    pub locate_flash_until_ms: u64,
    pub logs_visible: bool,

    pub cover_lru: VecDeque<(String, Vec<u8>)>,
    pub cover_fetching_hash: String,
    pub avatar_loaded_url: String,
}

impl PlayerModel {
    pub fn new(store: Arc<DataStore>, api: Arc<KugouClient>) -> Self {
        let history_items = store.load_history();
        let history_filtered = (0..history_items.len()).collect();
        let playlists = store.load_playlists_meta().playlists.unwrap_or_default();
        let mut liked_hashes = HashSet::new();
        if let Some(like_pl) = playlists.iter().find(|p| p.is_like).or_else(|| playlists.first()) {
            if let Some(cached_pl) = store.load_playlist_tracks(&like_pl.key) {
                for t in &cached_pl.tracks {
                    if !t.hash.is_empty() {
                        liked_hashes.insert(t.hash.to_uppercase());
                    }
                }
            }
        }
        let max_mb = store.state_snapshot().settings.max_cache_mb;
        let cache_unit_gb = max_mb >= 1024 && max_mb % 1024 == 0;
        let now_ms = unix_millis();
        Self {
            store,
            api,
            events: Arc::new(Mutex::new(VecDeque::new())),
            active_view: ActiveView::Radio,
            playlists,
            current_playlist: None,
            current_pl_tracks: Vec::new(),
            current_pl_filtered: Vec::new(),
            current_pl_total: 0,
            current_pl_pages: 1,
            pl_filter: String::new(),
            playlist_loading_all: Arc::new(AtomicBool::new(false)),
            radio_channel: "normal".into(),
            radio_pool: 0,
            radio_queue: Vec::new(),
            radio_filtered: Vec::new(),
            radio_loading: false,
            history_items,
            history_filtered,
            history_filter: String::new(),
            search_tracks: Vec::new(),
            search_filtered: Vec::new(),
            search_keyword: String::new(),
            cached_entries_view: Vec::new(),
            cached_hashes: HashSet::new(),
            liked_hashes,
            cached_filtered: Vec::new(),
            cached_filter: String::new(),
            cache_total_bytes: 0,
            cache_max_bytes: max_mb.max(20) * 1024 * 1024,
            cache_saved_bytes: 0,
            cache_count: 0,
            cache_unit_gb,
            sort_radio: SortSpec::default(),
            sort_playlist: SortSpec::default(),
            sort_history: SortSpec {
                key: SortKey::Time,
                asc: false,
            },
            sort_search: SortSpec::default(),
            sort_cached: SortSpec {
                key: SortKey::Time,
                asc: false,
            },
            source_type: String::new(),
            source_key: String::new(),
            playlist_meta: None,
            current_track: None,
            play_mode: "loop".into(),
            status_badge: String::new(),
            status_color_kind: 0,
            loading_hash: String::new(),
            is_playing: false,
            volume: 0.8,
            last_pos_sec: 0.0,
            last_dur_sec: 0.0,
            last_painted_sec: u32::MAX,
            last_painted_dur: u32::MAX,
            daemon_private_mb: 0.0,
            initial_sync_done: false,
            started_at_ms: now_ms,
            startup_trimmed: false,
            lyrics_open: false,
            lyrics_loading: false,
            lyrics_hash: String::new(),
            lyrics_lines: Vec::new(),
            active_lyric_idx: None,
            toast_text: String::new(),
            toast_expire_ms: 0,
            pre_mute_vol: 0.8,
            locate_flash_hash: String::new(),
            locate_flash_until_ms: 0,
            logs_visible: false,
            cover_lru: VecDeque::with_capacity(6),
            cover_fetching_hash: String::new(),
            avatar_loaded_url: String::new(),
        }
    }

    /// 合并后台 Daemon 发来的权威快照，返回当前歌曲是否变化
    pub fn apply_daemon_snapshot(&mut self, snap: DaemonSnapshot) -> bool {
        let prev_hash = self
            .current_track
            .as_ref()
            .map(|t| t.hash.to_uppercase())
            .unwrap_or_default();
        let next_hash = snap
            .current_track
            .as_ref()
            .map(|t| t.hash.to_uppercase())
            .unwrap_or_default();
        let track_changed = prev_hash != next_hash;

        self.current_track = snap.current_track;
        self.source_type = snap.source_type;
        self.source_key = snap.source_key;
        self.playlist_meta = snap.playlist_meta;
        if matches!(snap.play_mode.as_str(), "loop" | "one" | "shuffle") {
            self.play_mode = snap.play_mode;
        }
        self.is_playing = snap.playing;
        self.last_pos_sec = snap.pos_sec;
        self.last_dur_sec = snap.dur_sec;
        self.volume = snap.volume.clamp(0.0, 1.0);
        if self.volume > 0.005 {
            self.pre_mute_vol = self.volume;
        }
        self.status_badge = snap.status_badge;
        self.status_color_kind = snap.status_color_kind;
        self.loading_hash = snap.loading_hash;
        self.radio_channel = snap.radio_channel;
        self.radio_pool = snap.radio_pool;
        self.radio_loading = snap.radio_loading;
        self.radio_queue = snap.radio_queue;
        self.rebuild_radio_filter();

        self.cached_hashes = snap.cached_hashes.into_iter().collect();
        self.cache_total_bytes = snap.cache_total_bytes;
        self.cache_max_bytes = snap.cache_max_bytes;
        self.cache_saved_bytes = snap.cache_saved_bytes;
        self.cache_count = snap.cache_count;
        self.daemon_private_mb = snap.daemon_private_mb;

        if track_changed {
            self.last_painted_sec = u32::MAX;
            self.last_painted_dur = u32::MAX;
        }
        track_changed
    }

    pub fn cache_dir(&self) -> PathBuf {
        let dir = self.store.state_snapshot().settings.cache_dir;
        if dir.is_empty() {
            self.store.data_dir.join("cache")
        } else {
            PathBuf::from(dir)
        }
    }

    pub fn find_cached_file_path(&self, hash: &str, preferred_quality: &str) -> Option<PathBuf> {
        let idx_path = self.cache_dir().join("index.json");
        let idx: CacheIndexFile = fs::read_to_string(idx_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())?;
        let h = hash.trim().to_ascii_uppercase();
        let order = if preferred_quality == "320" {
            ["320", "128"]
        } else {
            ["128", "320"]
        };
        for q in order {
            let key = format!("{h}_{q}");
            if let Some(e) = idx.entries.get(&key) {
                let p = self.cache_dir().join(&e.filename);
                if p.exists() {
                    return Some(p);
                }
            }
        }
        None
    }

    pub fn get_cached_lyrics(&self, hash: &str) -> Option<String> {
        let p = self
            .cache_dir()
            .join("lyrics")
            .join(format!("{}.lrc", hash.trim().to_ascii_uppercase()));
        fs::read_to_string(p).ok()
    }

    pub fn save_cached_lyrics_to(cache_dir: &PathBuf, hash: &str, lrc: &str) {
        if lrc.is_empty() {
            return;
        }
        let dir = cache_dir.join("lyrics");
        let _ = fs::create_dir_all(&dir);
        let p = dir.join(format!("{}.lrc", hash.trim().to_ascii_uppercase()));
        let _ = fs::write(p, lrc.as_bytes());
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast_text = msg.into();
        self.toast_expire_ms = unix_millis() + 3600;
    }

    #[inline]
    pub fn is_hash_cached(&self, hash: &str) -> bool {
        if self.cached_hashes.is_empty() || hash.is_empty() {
            return false;
        }
        if self.cached_hashes.contains(hash) {
            return true;
        }
        self.cached_hashes.contains(&hash.to_uppercase())
    }

    pub fn sync_liked_hashes_from_tracks(&mut self, tracks: &[TrackInfo]) {
        self.liked_hashes.clear();
        for t in tracks {
            if !t.hash.is_empty() {
                self.liked_hashes.insert(t.hash.to_uppercase());
            }
        }
    }

    pub fn mark_hash_liked(&mut self, hash: &str) {
        if !hash.is_empty() {
            self.liked_hashes.insert(hash.to_uppercase());
        }
    }

    #[inline]
    pub fn is_track_liked(&self, hash: &str) -> bool {
        if hash.is_empty() {
            return false;
        }
        if self.liked_hashes.contains(hash) || self.liked_hashes.contains(&hash.to_uppercase()) {
            return true;
        }
        if let Some(lp) = self.like_playlist() {
            if self.source_type == "playlist" && self.source_key == lp.key {
                return true;
            }
        }
        false
    }

    pub fn like_playlist(&self) -> Option<&PlaylistInfo> {
        self.playlists
            .iter()
            .find(|p| p.is_like)
            .or_else(|| self.playlists.first())
    }

    pub fn active_sort(&self) -> SortSpec {
        match self.active_view {
            ActiveView::Radio => self.sort_radio,
            ActiveView::Playlist => self.sort_playlist,
            ActiveView::History => self.sort_history,
            ActiveView::Search => self.sort_search,
            ActiveView::Settings => self.sort_cached,
        }
    }

    pub fn toggle_sort_for_active_view(&mut self, key: SortKey) -> String {
        let view = self.active_view;
        let has_pl_add_time =
            view == ActiveView::Playlist && self.current_pl_tracks.iter().any(|t| t.add_time > 0);
        let slot = match view {
            ActiveView::Radio => &mut self.sort_radio,
            ActiveView::Playlist => &mut self.sort_playlist,
            ActiveView::History => &mut self.sort_history,
            ActiveView::Search => &mut self.sort_search,
            ActiveView::Settings => &mut self.sort_cached,
        };
        if key == SortKey::Default {
            *slot = SortSpec {
                key: SortKey::Default,
                asc: true,
            };
        } else if slot.key == key {
            slot.asc = !slot.asc;
        } else {
            let default_asc = match key {
                SortKey::Name | SortKey::Artist | SortKey::Album => true,
                SortKey::Time if view == ActiveView::Playlist && !has_pl_add_time => true,
                _ => false,
            };
            *slot = SortSpec {
                key,
                asc: default_asc,
            };
        }
        let spec = *slot;
        self.rebuild_active_view_filter();
        let arrow = if spec.asc { "升序 ▲" } else { "降序 ▼" };
        match spec.key {
            SortKey::Default => "已恢复默认顺序".into(),
            SortKey::Time => match view {
                ActiveView::History => format!("已按播放时间{arrow}"),
                ActiveView::Settings => format!("已按缓存时间{arrow}"),
                ActiveView::Playlist => format!("已按歌单添加时间{arrow}"),
                _ => format!("已按时间(时长){arrow}"),
            },
            SortKey::Name => format!("已按歌名{arrow}"),
            SortKey::Artist => format!("已按歌手名{arrow}"),
            SortKey::Album => format!("已按专辑/来源{arrow}"),
            SortKey::Duration => format!("已按时长{arrow}"),
            SortKey::Status => {
                if view == ActiveView::Settings {
                    format!("已按文件大小{arrow}")
                } else {
                    format!("已按缓存状态{arrow}")
                }
            }
        }
    }

    pub fn rebuild_active_view_filter(&mut self) {
        match self.active_view {
            ActiveView::Radio => self.rebuild_radio_filter(),
            ActiveView::Playlist => self.rebuild_playlist_filter(),
            ActiveView::History => self.rebuild_history_filter(),
            ActiveView::Search => self.rebuild_search_filter(),
            ActiveView::Settings => self.rebuild_cached_filter(),
        }
    }

    fn sort_track_indices(
        indices: &mut [usize],
        tracks: &[TrackInfo],
        cached_hashes: &HashSet<String>,
        spec: SortSpec,
        is_playlist: bool,
    ) {
        if spec.key == SortKey::Default || indices.len() <= 1 {
            return;
        }
        if indices.len() > 32
            && matches!(spec.key, SortKey::Name | SortKey::Artist | SortKey::Album)
        {
            let mut keyed: Vec<(usize, Vec<u8>, Vec<u8>)> = indices
                .iter()
                .map(|&idx| {
                    let t = &tracks[idx];
                    match spec.key {
                        SortKey::Name => (idx, zh_sort_key(&t.name), Vec::new()),
                        SortKey::Artist => (idx, zh_sort_key(&t.artist), zh_sort_key(&t.name)),
                        SortKey::Album => (idx, zh_sort_key(&t.album), zh_sort_key(&t.name)),
                        _ => (idx, Vec::new(), Vec::new()),
                    }
                })
                .collect();
            keyed.sort_by(|a, b| {
                let ord = apply_dir(a.1.cmp(&b.1).then_with(|| a.2.cmp(&b.2)), spec.asc);
                ord.then_with(|| a.0.cmp(&b.0))
            });
            for (dst, (idx, _, _)) in indices.iter_mut().zip(keyed) {
                *dst = idx;
            }
            return;
        }

        let has_add_time = is_playlist && tracks.iter().any(|t| t.add_time > 0);
        indices.sort_by(|&ia, &ib| {
            let a = &tracks[ia];
            let b = &tracks[ib];
            let ord = match spec.key {
                SortKey::Default => ia.cmp(&ib),
                SortKey::Time => {
                    if is_playlist {
                        if has_add_time {
                            apply_dir(a.add_time.cmp(&b.add_time), spec.asc)
                        } else if spec.asc {
                            ib.cmp(&ia)
                        } else {
                            ia.cmp(&ib)
                        }
                    } else if a.add_time != b.add_time && (a.add_time > 0 || b.add_time > 0) {
                        apply_dir(a.add_time.cmp(&b.add_time), spec.asc)
                    } else {
                        apply_dir(a.duration.cmp(&b.duration), spec.asc)
                    }
                }
                SortKey::Name => apply_dir(cmp_zh_natural(&a.name, &b.name), spec.asc),
                SortKey::Artist => apply_dir(
                    cmp_zh_natural(&a.artist, &b.artist)
                        .then_with(|| cmp_zh_natural(&a.name, &b.name)),
                    spec.asc,
                ),
                SortKey::Album => apply_dir(
                    cmp_zh_natural(&a.album, &b.album)
                        .then_with(|| cmp_zh_natural(&a.name, &b.name)),
                    spec.asc,
                ),
                SortKey::Duration => apply_dir(a.duration.cmp(&b.duration), spec.asc),
                SortKey::Status => {
                    let ca = u8::from(
                        cached_hashes.contains(&a.hash)
                            || cached_hashes.contains(&a.hash.to_uppercase()),
                    );
                    let cb = u8::from(
                        cached_hashes.contains(&b.hash)
                            || cached_hashes.contains(&b.hash.to_uppercase()),
                    );
                    apply_dir(ca.cmp(&cb), spec.asc)
                }
            };
            ord.then_with(|| ia.cmp(&ib))
        });
    }

    pub fn rebuild_radio_filter(&mut self) {
        self.radio_filtered = (0..self.radio_queue.len()).collect();
        Self::sort_track_indices(
            &mut self.radio_filtered,
            &self.radio_queue,
            &self.cached_hashes,
            self.sort_radio,
            false,
        );
    }

    pub fn rebuild_search_filter(&mut self) {
        self.search_filtered = (0..self.search_tracks.len()).collect();
        Self::sort_track_indices(
            &mut self.search_filtered,
            &self.search_tracks,
            &self.cached_hashes,
            self.sort_search,
            false,
        );
    }

    pub fn rebuild_playlist_filter(&mut self) {
        let kw = self.pl_filter.trim().to_lowercase();
        let kw_ascii = kw.is_ascii();
        if kw.is_empty() {
            self.current_pl_filtered = (0..self.current_pl_tracks.len()).collect();
        } else {
            self.current_pl_filtered = self
                .current_pl_tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    contains_ci(&t.name, &kw, kw_ascii)
                        || contains_ci(&t.artist, &kw, kw_ascii)
                        || contains_ci(&t.album, &kw, kw_ascii)
                })
                .map(|(i, _)| i)
                .collect();
        }
        Self::sort_track_indices(
            &mut self.current_pl_filtered,
            &self.current_pl_tracks,
            &self.cached_hashes,
            self.sort_playlist,
            true,
        );
    }

    pub fn rebuild_history_filter(&mut self) {
        let kw = self.history_filter.trim().to_lowercase();
        let kw_ascii = kw.is_ascii();
        if kw.is_empty() {
            self.history_filtered = (0..self.history_items.len()).collect();
        } else {
            self.history_filtered = self
                .history_items
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    contains_ci(&t.name, &kw, kw_ascii)
                        || contains_ci(&t.artist, &kw, kw_ascii)
                        || contains_ci(&t.album, &kw, kw_ascii)
                })
                .map(|(i, _)| i)
                .collect();
        }
        let spec = self.sort_history;
        if spec.key != SortKey::Default && self.history_filtered.len() > 1 {
            let items = &self.history_items;
            let cached_hashes = &self.cached_hashes;
            if self.history_filtered.len() > 32
                && matches!(spec.key, SortKey::Name | SortKey::Artist | SortKey::Album)
            {
                let mut keyed: Vec<(usize, Vec<u8>, Vec<u8>)> = self
                    .history_filtered
                    .iter()
                    .map(|&idx| {
                        let it = &items[idx];
                        match spec.key {
                            SortKey::Name => (idx, zh_sort_key(&it.name), Vec::new()),
                            SortKey::Artist => (idx, zh_sort_key(&it.artist), zh_sort_key(&it.name)),
                            SortKey::Album => (idx, zh_sort_key(&it.source_name), Vec::new()),
                            _ => (idx, Vec::new(), Vec::new()),
                        }
                    })
                    .collect();
                keyed.sort_by(|a, b| {
                    let ord = apply_dir(a.1.cmp(&b.1).then_with(|| a.2.cmp(&b.2)), spec.asc);
                    ord.then_with(|| a.0.cmp(&b.0))
                });
                self.history_filtered = keyed.into_iter().map(|x| x.0).collect();
                return;
            }
            self.history_filtered.sort_by(|&ia, &ib| {
                let a = &items[ia];
                let b = &items[ib];
                let ord = match spec.key {
                    SortKey::Default => ia.cmp(&ib),
                    SortKey::Time => apply_dir(a.played_at.cmp(&b.played_at), spec.asc),
                    SortKey::Name => apply_dir(cmp_zh_natural(&a.name, &b.name), spec.asc),
                    SortKey::Artist => apply_dir(
                        cmp_zh_natural(&a.artist, &b.artist)
                            .then_with(|| cmp_zh_natural(&a.name, &b.name)),
                        spec.asc,
                    ),
                    SortKey::Album => {
                        apply_dir(cmp_zh_natural(&a.source_name, &b.source_name), spec.asc)
                    }
                    SortKey::Duration => apply_dir(a.duration.cmp(&b.duration), spec.asc),
                    SortKey::Status => {
                        let ca = u8::from(
                            cached_hashes.contains(&a.hash)
                                || cached_hashes.contains(&a.hash.to_uppercase()),
                        );
                        let cb = u8::from(
                            cached_hashes.contains(&b.hash)
                                || cached_hashes.contains(&b.hash.to_uppercase()),
                        );
                        apply_dir(ca.cmp(&cb), spec.asc)
                    }
                };
                ord.then_with(|| ia.cmp(&ib))
            });
        }
    }

    pub fn rebuild_cached_filter(&mut self) {
        let kw = self.cached_filter.trim().to_lowercase();
        let kw_ascii = kw.is_ascii();
        if kw.is_empty() {
            self.cached_filtered = (0..self.cached_entries_view.len()).collect();
        } else {
            self.cached_filtered = self
                .cached_entries_view
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    contains_ci(&e.filename, &kw, kw_ascii)
                        || contains_ci(&e.name, &kw, kw_ascii)
                        || contains_ci(&e.artist, &kw, kw_ascii)
                })
                .map(|(i, _)| i)
                .collect();
        }
        let spec = self.sort_cached;
        if spec.key != SortKey::Default && self.cached_filtered.len() > 1 {
            let entries = &self.cached_entries_view;
            if self.cached_filtered.len() > 32
                && matches!(spec.key, SortKey::Name | SortKey::Artist)
            {
                let mut keyed: Vec<(usize, Vec<u8>, Vec<u8>)> = self
                    .cached_filtered
                    .iter()
                    .map(|&idx| {
                        let e = &entries[idx];
                        let n = if e.name.is_empty() {
                            &e.filename
                        } else {
                            &e.name
                        };
                        match spec.key {
                            SortKey::Name => (idx, zh_sort_key(n), Vec::new()),
                            SortKey::Artist => (idx, zh_sort_key(&e.artist), zh_sort_key(n)),
                            _ => (idx, Vec::new(), Vec::new()),
                        }
                    })
                    .collect();
                keyed.sort_by(|a, b| {
                    let ord = apply_dir(a.1.cmp(&b.1).then_with(|| a.2.cmp(&b.2)), spec.asc);
                    ord.then_with(|| a.0.cmp(&b.0))
                });
                self.cached_filtered = keyed.into_iter().map(|x| x.0).collect();
                return;
            }
            self.cached_filtered.sort_by(|&ia, &ib| {
                let a = &entries[ia];
                let b = &entries[ib];
                let ta = a.last_accessed.max(a.created_at);
                let tb = b.last_accessed.max(b.created_at);
                let na = if a.name.is_empty() { &a.filename } else { &a.name };
                let nb = if b.name.is_empty() { &b.filename } else { &b.name };
                let ord = match spec.key {
                    SortKey::Default => ia.cmp(&ib),
                    SortKey::Time => apply_dir(ta.cmp(&tb), spec.asc),
                    SortKey::Name => apply_dir(cmp_zh_natural(na, nb), spec.asc),
                    SortKey::Artist => apply_dir(
                        cmp_zh_natural(&a.artist, &b.artist).then_with(|| cmp_zh_natural(na, nb)),
                        spec.asc,
                    ),
                    SortKey::Album => apply_dir(a.hits.cmp(&b.hits), spec.asc),
                    SortKey::Duration => apply_dir(a.duration.cmp(&b.duration), spec.asc),
                    SortKey::Status => apply_dir(a.size.cmp(&b.size), spec.asc),
                };
                ord.then_with(|| ia.cmp(&ib))
            });
        }
    }

    fn upgrade_cover_url(raw: &str) -> String {
        let s = raw.trim();
        if s.is_empty() {
            return String::new();
        }
        let s = s
            .replace("{size}", "240")
            .replace("{SIZE}", "240")
            .replace("/150/", "/240/");
        if let Some(rest) = s.strip_prefix("http://") {
            format!("https://{rest}")
        } else {
            s
        }
    }

    pub fn remember_cover_bytes(&mut self, hash: &str, bytes: Vec<u8>) {
        if hash.is_empty() || bytes.is_empty() || bytes.len() > 512 * 1024 {
            return;
        }
        let key = hash.to_ascii_uppercase();
        if let Some(pos) = self.cover_lru.iter().position(|(k, _)| k == &key) {
            self.cover_lru.remove(pos);
        }
        self.cover_lru.push_back((key, bytes));
        while self.cover_lru.len() > 6 {
            self.cover_lru.pop_front();
        }
    }

    /// 轻量持久化当前曲目封面（单文件 ~15KB），重启 UI 首帧立即可画，零网络闪屏
    pub fn load_disk_cover_bytes(&self, hash: &str) -> Option<Vec<u8>> {
        let key = hash.trim().to_ascii_uppercase();
        if key.is_empty() {
            return None;
        }
        let dir = self.cache_dir();
        let saved_hash = fs::read_to_string(dir.join("last_cover.hash")).ok()?;
        if saved_hash.trim().to_ascii_uppercase() != key {
            return None;
        }
        let bytes = fs::read(dir.join("last_cover.img")).ok()?;
        if bytes.len() > 128 && bytes.len() <= 512 * 1024 {
            Some(bytes)
        } else {
            None
        }
    }

    pub fn save_disk_cover_bytes(&self, hash: &str, bytes: &[u8]) {
        let key = hash.trim().to_ascii_uppercase();
        if key.is_empty() || bytes.len() <= 128 || bytes.len() > 512 * 1024 {
            return;
        }
        let dir = self.cache_dir();
        let _ = fs::create_dir_all(&dir);
        let _ = fs::write(dir.join("last_cover.img"), bytes);
        let _ = fs::write(dir.join("last_cover.hash"), key.as_bytes());
    }

    /// 轻量持久化当前账号头像（单文件 ~10KB），重启 UI 首帧立即可画，零网络闪屏
    pub fn load_disk_avatar_bytes(&self, uid: u64) -> Option<Vec<u8>> {
        if uid == 0 {
            return None;
        }
        let p = self
            .store
            .data_dir
            .join("accounts")
            .join(uid.to_string())
            .join("avatar.img");
        let bytes = fs::read(p).ok()?;
        if bytes.len() > 128 && bytes.len() <= 512 * 1024 {
            Some(bytes)
        } else {
            None
        }
    }

    pub fn save_disk_avatar_bytes(&self, uid: u64, bytes: &[u8]) {
        if uid == 0 || bytes.len() <= 128 || bytes.len() > 512 * 1024 {
            return;
        }
        let dir = self.store.data_dir.join("accounts").join(uid.to_string());
        let _ = fs::create_dir_all(&dir);
        let _ = fs::write(dir.join("avatar.img"), bytes);
    }

    pub fn fetch_cover_art_bg(&mut self, hwnd: HWND, track: &TrackInfo) {
        let key = track.hash.trim().to_ascii_uppercase();
        if key.is_empty() {
            return;
        }
        if let Some((_, cached_bytes)) = self.cover_lru.iter().find(|(k, _)| k == &key) {
            post_ui_event(
                hwnd.0 as usize,
                &self.events,
                UiEvent::CoverArtLoaded {
                    hash: key,
                    bytes: cached_bytes.clone(),
                },
            );
            return;
        }
        let url = Self::upgrade_cover_url(&track.cover);
        if url.is_empty() || self.cover_fetching_hash == key {
            return;
        }
        self.cover_fetching_hash = key.clone();
        let events = Arc::clone(&self.events);
        let hwnd_raw = hwnd.0 as usize;
        std::thread::spawn(move || {
            if let Ok(bytes) = crate::http::get_bytes(&url, 10_000) {
                if bytes.len() > 128 && bytes.len() <= 512 * 1024 {
                    post_ui_event(
                        hwnd_raw,
                        &events,
                        UiEvent::CoverArtLoaded { hash: key, bytes },
                    );
                }
            }
        });
    }

    pub fn fetch_avatar_bg(&mut self, hwnd: HWND, uid: u64, pic_url: &str) {
        let url = Self::upgrade_cover_url(pic_url);
        if uid == 0 || url.is_empty() || self.avatar_loaded_url == url {
            return;
        }
        self.avatar_loaded_url = url.clone();
        let events = Arc::clone(&self.events);
        let hwnd_raw = hwnd.0 as usize;
        std::thread::spawn(move || {
            if let Ok(bytes) = crate::http::get_bytes(&url, 10_000) {
                if bytes.len() > 128 && bytes.len() <= 512 * 1024 {
                    post_ui_event(hwnd_raw, &events, UiEvent::AvatarLoaded { uid, bytes });
                }
            }
        });
    }

    pub fn fetch_lyrics_bg(&mut self, hwnd: HWND, track: TrackInfo) {
        if self.lyrics_hash.eq_ignore_ascii_case(&track.hash)
            && (!self.lyrics_lines.is_empty() || self.lyrics_loading)
        {
            return;
        }
        self.lyrics_hash = track.hash.clone();
        self.lyrics_lines.clear();
        self.active_lyric_idx = None;

        if let Some(cached) = self.get_cached_lyrics(&track.hash) {
            self.lyrics_loading = false;
            self.lyrics_lines = parse_lrc(&cached);
            return;
        }

        self.lyrics_loading = true;
        let api = Arc::clone(&self.api);
        let cache_dir = self.cache_dir();
        let events = Arc::clone(&self.events);
        let hwnd_raw = hwnd.0 as usize;
        std::thread::spawn(move || {
            let lrc = api.get_lyrics(&track).unwrap_or_default();
            if !lrc.is_empty() {
                Self::save_cached_lyrics_to(&cache_dir, &track.hash, &lrc);
            }
            post_ui_event(
                hwnd_raw,
                &events,
                UiEvent::LyricsLoaded {
                    hash: track.hash,
                    lrc,
                },
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_lrc_formats_and_offset() {
        let raw = "\u{feff}[ti:Test]\n[offset:500]\n[00:10.50]Line A\n[00:20:25][00:05.00]Line B\n";
        let lines = parse_lrc(raw);
        assert_eq!(lines.len(), 3);
        assert!((lines[0].sec - 4.5).abs() < 1e-3);
        assert_eq!(lines[0].text, "Line B");
        assert!((lines[1].sec - 10.0).abs() < 1e-3);
        assert_eq!(lines[1].text, "Line A");
        assert!((lines[2].sec - 19.75).abs() < 1e-3);
        assert_eq!(lines[2].text, "Line B");
    }

    #[test]
    fn test_zh_sort_key_order() {
        let mut names = vec!["周杰伦", "阿桑", "Track 10", "Track 2", "陈粒"];
        names.sort_by_key(|s| zh_sort_key(s));
        let pos_2 = names.iter().position(|&s| s == "Track 2").unwrap();
        let pos_10 = names.iter().position(|&s| s == "Track 10").unwrap();
        let pos_a = names.iter().position(|&s| s == "阿桑").unwrap();
        let pos_c = names.iter().position(|&s| s == "陈粒").unwrap();
        let pos_z = names.iter().position(|&s| s == "周杰伦").unwrap();
        assert!(pos_2 < pos_10);
        assert!(pos_a < pos_c && pos_c < pos_z);
    }
}
