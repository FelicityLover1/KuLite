//! 极致低内存后台播放与托盘常驻内核 (`KuLite.exe --daemon`)
//! - 启动即全局禁用 IMM32 / TSF 输入法（彻底杜绝搜狗等第三方输入法注入）
//! - 零 WinRT / 零 Media Foundation / 零 GDI+ / 零 ComCtl32 / 零常驻界面控件
//! - 独立承接音频解码播放、托盘管理、全局多媒体热键、智能预缓存、断点续播与午夜自动领 VIP
//! - UI 仅在用户需要操作时按需拉起，关窗缩入托盘即彻底退出 UI 进程释放 100% 界面内存

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::Ime::{ImmDisableIME, ImmDisableTextFrameService};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::audio::*;
use crate::cache::AudioCache;
use crate::http::close_idle_session;
use crate::ipc::*;
use crate::kugou::{KugouClient, RadioPullResult, SongUrlResult};
use crate::models::*;
use crate::store::{beijing_date_string, unix_millis, DataStore};
use crate::ui::theme::{palette_by_id, wide};
use crate::ui::tray::*;

const TIMER_DAEMON: usize = 200;
const WM_APP_DAEMON_BG: u32 = WM_APP + 150;

const HK_MEDIA_PLAY_PAUSE: i32 = 1;
const HK_MEDIA_NEXT: i32 = 2;
const HK_MEDIA_PREV: i32 = 3;
const HK_MEDIA_STOP: i32 = 4;

const VK_MEDIA_NEXT_TRACK: u32 = 0xB0;
const VK_MEDIA_PREV_TRACK: u32 = 0xB1;
const VK_MEDIA_STOP: u32 = 0xB2;
const VK_MEDIA_PLAY_PAUSE: u32 = 0xB3;

const DAEMON_WND_CLASS: &str = "KuLiteDaemonHostWindow";

enum DaemonBgEvent {
    SessionChecked {
        alive: bool,
        auto_claim_msg: Option<String>,
    },
    VipClaimed {
        msg: String,
    },
    VipRefreshed,
    RadioPulled {
        channel: String,
        replace: bool,
        auto_play: bool,
        res: RadioPullResult,
    },
    TrackDownloadProgress {
        gen: u64,
        pct: u8,
    },
    TrackReadyLocal {
        gen: u64,
        path: PathBuf,
        cache_key: String,
        start_sec: f64,
        auto_play: bool,
        dur_hint: f64,
        from_cache: bool,
        notice: Option<String>,
    },
    TrackReadyStream {
        gen: u64,
        url: String,
        start_sec: f64,
        auto_play: bool,
        dur_hint: f64,
        is_trial: bool,
        notice: Option<String>,
    },
    TrackLoadFailed {
        gen: u64,
        track_name: String,
        error: String,
    },
    ManualCacheDone {
        track_name: String,
        res: Result<String, String>,
    },
    PrecacheDone,
}

fn post_bg(hwnd_raw: usize, q: &Arc<Mutex<VecDeque<DaemonBgEvent>>>, ev: DaemonBgEvent) {
    if let Ok(mut g) = q.lock() {
        g.push_back(ev);
    }
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd_raw as *mut _),
                WM_APP_DAEMON_BG,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn spawn_slim<F>(name: &str, f: F)
where
    F: FnOnce() + Send + 'static,
{
    let _ = std::thread::Builder::new()
        .name(name.into())
        .stack_size(256 * 1024)
        .spawn(f);
}

fn channel_label(ch: &str) -> &'static str {
    match ch {
        "heart" => "专属红心电台",
        "small" => "小众宝藏",
        "peak" => "30s 副歌",
        "radio" => "风格电台",
        "daily" => "每日推荐",
        _ => "红心发现",
    }
}

struct DaemonApp {
    hwnd: HWND,
    store: Arc<DataStore>,
    api: Arc<KugouClient>,
    cache: Arc<AudioCache>,
    engine: Option<AudioEngine>,
    tray: Option<TrayManager>,
    ipc: Option<IpcServer>,
    bg_events: Arc<Mutex<VecDeque<DaemonBgEvent>>>,

    queue: Vec<TrackInfo>,
    queue_index: usize,
    play_back_stack: Vec<usize>,
    recent_shuffle: VecDeque<usize>,
    planned_next_shuffle: Option<usize>,
    rng_state: u64,

    source_type: String,
    source_key: String,
    playlist_meta: Option<PlaylistRef>,
    current_track: Option<TrackInfo>,
    play_mode: String, // "loop" | "one" | "shuffle"
    status_badge: String,
    status_color_kind: u8,

    radio_channel: String,
    radio_pool: i32,
    radio_queue: Vec<TrackInfo>,
    radio_mark_list: String,
    radio_played: HashSet<String>,
    radio_loading: bool,

    play_gen: Arc<AtomicU64>,
    active_cancel: Option<CancelFlag>,
    precache_cancel: Option<CancelFlag>,
    precached_next_for_hash: String,
    loading_hash: String,
    last_pos_sec: f64,
    last_dur_sec: f64,
    last_playing_state: bool,
    last_save_ms: u64,
    last_saved_sig: (String, u32, u32, String, bool),
    consecutive_failures: u32,
    last_fail_ms: u64,

    timer_interval_ms: u32,
    trim_due_ms: u64,
    last_vip_day_check: String,
    last_vip_check_ms: u64,
}

impl DaemonApp {
    fn new(hwnd: HWND, store: Arc<DataStore>, api: Arc<KugouClient>, cache: Arc<AudioCache>) -> Self {
        let now = unix_millis();
        Self {
            hwnd,
            store,
            api,
            cache,
            engine: None,
            tray: None,
            ipc: None,
            bg_events: Arc::new(Mutex::new(VecDeque::new())),
            queue: Vec::new(),
            queue_index: 0,
            play_back_stack: Vec::new(),
            recent_shuffle: VecDeque::new(),
            planned_next_shuffle: None,
            rng_state: now.wrapping_add(0x9E37_79B9_7F4A_7C15) | 1,
            source_type: String::new(),
            source_key: String::new(),
            playlist_meta: None,
            current_track: None,
            play_mode: "loop".into(),
            status_badge: String::new(),
            status_color_kind: 0,
            radio_channel: "normal".into(),
            radio_pool: 0,
            radio_queue: Vec::new(),
            radio_mark_list: String::new(),
            radio_played: HashSet::new(),
            radio_loading: false,
            play_gen: Arc::new(AtomicU64::new(0)),
            active_cancel: None,
            precache_cancel: None,
            precached_next_for_hash: String::new(),
            loading_hash: String::new(),
            last_pos_sec: 0.0,
            last_dur_sec: 0.0,
            last_playing_state: false,
            last_save_ms: 0,
            last_saved_sig: (String::new(), u32::MAX, u32::MAX, String::new(), false),
            consecutive_failures: 0,
            last_fail_ms: 0,
            timer_interval_ms: 0,
            trim_due_ms: now + 3500,
            last_vip_day_check: beijing_date_string(),
            last_vip_check_ms: now,
        }
    }

    fn is_ui_connected(&self) -> bool {
        self.ipc
            .as_ref()
            .map(|i| i.is_ui_connected())
            .unwrap_or(false)
    }

    fn schedule_bg_trim(&mut self, delay_ms: u64) {
        let target = unix_millis().saturating_add(delay_ms);
        if self.trim_due_ms == 0 || target < self.trim_due_ms {
            self.trim_due_ms = target;
        }
    }

    /// 按状态自适应调整定时器频率：UI 连接时 450ms，后台播放时 3000ms，后台暂停时 30000ms
    fn sync_timer_cadence(&mut self) {
        let want = if self.is_ui_connected() {
            450
        } else if self.last_playing_state || !self.loading_hash.is_empty() {
            3000
        } else {
            30_000
        };
        if want != self.timer_interval_ms {
            self.timer_interval_ms = want;
            unsafe {
                let _ = SetTimer(self.hwnd, TIMER_DAEMON, want, None);
            }
        }
    }

    fn send_ipc(&self, ev: &IpcEvent) {
        if let Some(ref ipc) = self.ipc {
            ipc.send_event(ev);
        }
    }

    fn send_toast(&self, msg: impl Into<String>) {
        if self.is_ui_connected() {
            self.send_ipc(&IpcEvent::Toast(msg.into()));
        }
    }

    fn build_snapshot(&self) -> DaemonSnapshot {
        let (pos, dur, playing) = self
            .engine
            .as_ref()
            .map(|e| e.position_and_duration())
            .unwrap_or((self.last_pos_sec, self.last_dur_sec, false));
        let vol = self.engine.as_ref().map(|e| e.volume()).unwrap_or(0.8);
        let (hashes_set, total_b, max_b) = self.cache.snapshot_hashes_and_totals();
        let (_, count) = self.cache.total_bytes_and_count();
        let saved_b = self.cache.saved_traffic_bytes();
        DaemonSnapshot {
            current_track: self.current_track.clone(),
            source_type: self.source_type.clone(),
            source_key: self.source_key.clone(),
            playlist_meta: self.playlist_meta.clone(),
            play_mode: self.play_mode.clone(),
            playing,
            pos_sec: if pos > 0.0 { pos } else { self.last_pos_sec },
            dur_sec: if dur > 0.0 { dur } else { self.last_dur_sec },
            volume: vol,
            status_badge: self.status_badge.clone(),
            status_color_kind: self.status_color_kind,
            loading_hash: self.loading_hash.clone(),
            radio_channel: self.radio_channel.clone(),
            radio_pool: self.radio_pool,
            radio_queue: self.radio_queue.clone(),
            radio_loading: self.radio_loading,
            cached_hashes: hashes_set.into_iter().collect(),
            cache_total_bytes: total_b,
            cache_max_bytes: max_b,
            cache_saved_bytes: saved_b,
            cache_count: count,
            daemon_private_mb: current_private_mb(),
        }
    }

    fn broadcast_snapshot(&self) {
        if self.is_ui_connected() {
            self.send_ipc(&IpcEvent::Snapshot(Box::new(self.build_snapshot())));
        }
    }

    fn broadcast_cache_updated(&self) {
        if !self.is_ui_connected() {
            return;
        }
        let (hashes_set, total_b, max_b) = self.cache.snapshot_hashes_and_totals();
        let (_, count) = self.cache.total_bytes_and_count();
        let saved_b = self.cache.saved_traffic_bytes();
        self.send_ipc(&IpcEvent::CacheUpdated {
            hashes: hashes_set.into_iter().collect(),
            total_bytes: total_b,
            max_bytes: max_b,
            saved_bytes: saved_b,
            count,
        });
    }

    fn sync_tray(&mut self) {
        let playing = self
            .engine
            .as_ref()
            .map(|e| e.is_playing())
            .unwrap_or(self.last_playing_state);
        let vol = self.engine.as_ref().map(|e| e.volume()).unwrap_or(0.8);
        let vol_pct = (vol * 100.0).round().clamp(0.0, 100.0) as u32;
        if let Some(ref mut tray) = self.tray {
            tray.sync_popup_state(playing, vol_pct, &self.play_mode);
            if let Some(ref trk) = self.current_track {
                tray.update_tooltip(&format!(
                    "KuLite · {} - {} (音量 {}%)",
                    trk.artist, trk.name, vol_pct
                ));
            }
        }
    }

    fn next_rand_usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = if x == 0 { 0x9E37_79B9_7F4A_7C15 } else { x };
        (x as usize) % bound
    }

    fn pick_next_shuffle_index(&mut self) -> usize {
        let len = self.queue.len();
        if len <= 1 {
            return 0;
        }
        if let Some(planned) = self.planned_next_shuffle.take() {
            if planned < len && planned != self.queue_index {
                return planned;
            }
        }
        let avoid_cap = (len / 2).min(32);
        let mut chosen = self.next_rand_usize(len);
        for _ in 0..12 {
            if chosen != self.queue_index && !self.recent_shuffle.contains(&chosen) {
                break;
            }
            chosen = self.next_rand_usize(len);
        }
        if chosen == self.queue_index {
            chosen = (chosen + 1) % len;
        }
        while self.recent_shuffle.len() >= avoid_cap.max(1) {
            self.recent_shuffle.pop_front();
        }
        self.recent_shuffle.push_back(chosen);
        chosen
    }

    fn peek_or_plan_next_index(&mut self) -> Option<usize> {
        let len = self.queue.len();
        if len <= 1 || self.play_mode == "one" {
            return None;
        }
        if self.source_type == "radio" {
            let nxt = self.queue_index + 1;
            return if nxt < len { Some(nxt) } else { None };
        }
        if self.play_mode == "shuffle" {
            if let Some(p) = self.planned_next_shuffle {
                if p < len && p != self.queue_index {
                    return Some(p);
                }
            }
            let nxt = self.pick_next_shuffle_index();
            self.planned_next_shuffle = Some(nxt);
            return Some(nxt);
        }
        Some((self.queue_index + 1) % len)
    }

    fn push_play_back(&mut self, idx: usize) {
        if self.play_back_stack.last().copied() != Some(idx) {
            if self.play_back_stack.len() >= 64 {
                self.play_back_stack.remove(0);
            }
            self.play_back_stack.push(idx);
        }
    }

    fn reset_queue_nav(&mut self) {
        self.play_back_stack.clear();
        self.recent_shuffle.clear();
        self.planned_next_shuffle = None;
    }

    fn cancel_precache(&mut self) {
        if let Some(c) = self.precache_cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
    }

    fn save_playback_inner(&mut self, force: bool) {
        let Some(ref track) = self.current_track else {
            return;
        };
        let (pos, _, playing) = self
            .engine
            .as_ref()
            .map(|e| e.position_and_duration())
            .unwrap_or((self.last_pos_sec, self.last_dur_sec, false));
        let vol = self.engine.as_ref().map(|e| e.volume()).unwrap_or(0.8);
        let cur_time = if pos > 0.0 { pos } else { self.last_pos_sec };
        let sig = (
            track.hash.clone(),
            cur_time as u32,
            (vol * 100.0).round() as u32,
            self.play_mode.clone(),
            playing,
        );
        if !force && sig == self.last_saved_sig {
            self.last_save_ms = unix_millis();
            return;
        }
        self.last_saved_sig = sig;

        let (saved_queue, saved_idx) = match self.source_type.as_str() {
            "playlist" | "history" | "cache" => (vec![track.clone()], 0usize),
            _ => {
                if self.queue.len() <= 40 {
                    (self.queue.clone(), self.queue_index)
                } else {
                    let start = self.queue_index.saturating_sub(10);
                    let end = (start + 40).min(self.queue.len());
                    (self.queue[start..end].to_vec(), self.queue_index - start)
                }
            }
        };
        let snap = PlaybackSnapshot {
            source_type: self.source_type.clone(),
            source_key: self.source_key.clone(),
            playlist_meta: self.playlist_meta.clone(),
            radio_channel: self.radio_channel.clone(),
            radio_pool: self.radio_pool,
            track: Some(track.clone()),
            queue: saved_queue,
            index: saved_idx,
            current_time: cur_time,
            volume: vol,
            mode: self.play_mode.clone(),
            was_playing: playing,
            saved_at: unix_millis(),
        };
        self.last_save_ms = unix_millis();
        self.store.save_playback(snap);
    }

    fn start_play_index(&mut self, index: usize, start_sec: f64, auto_play: bool) {
        let Some(track) = self.queue.get(index).cloned() else {
            return;
        };
        if !self.loading_hash.is_empty() && self.loading_hash.eq_ignore_ascii_case(&track.hash) {
            self.send_toast(format!("正在等待获取「{}」，请稍候...", track.name));
            return;
        }

        if let Some(prev_cancel) = self.active_cancel.take() {
            prev_cancel.store(true, Ordering::Relaxed);
        }
        self.cancel_precache();
        self.precached_next_for_hash.clear();
        self.planned_next_shuffle = None;

        let my_gen = self.play_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(Arc::clone(&cancel));

        self.queue_index = index;
        self.current_track = Some(track.clone());
        self.last_pos_sec = start_sec;
        self.last_dur_sec = track.duration as f64;

        if self.source_type == "radio" {
            self.radio_played.insert(track.hash.clone());
        }

        let src_name = match self.source_type.as_str() {
            "radio" => channel_label(&self.radio_channel).to_string(),
            "playlist" => self
                .playlist_meta
                .as_ref()
                .map(|m| m.name.clone())
                .unwrap_or_else(|| "歌单".into()),
            "search" => "搜索".into(),
            "cache" => "本地缓存".into(),
            "history" => "最近播放".into(),
            _ => String::new(),
        };
        let _ = self
            .store
            .record_history(&track, &self.source_type, &self.source_key, &src_name);
        if self.is_ui_connected() {
            self.send_ipc(&IpcEvent::HistoryUpdated);
        }

        let quality = self.store.state_snapshot().settings.quality;
        let dur_hint = track.duration as f64;

        // 1) 本地磁盘缓存秒播（0 流量、零网络）
        if let Some((entry, path)) = self.cache.find_cached(&track.hash, &quality) {
            self.loading_hash.clear();
            self.cache.set_active_key(Some(&entry.key));
            self.cache.mark_accessed(&entry.key, &self.source_key, true);
            self.status_badge = "本地缓存 · 0流量".into();
            self.status_color_kind = 1;
            self.store.log(
                "INFO",
                "stream",
                &format!("缓存命中 (0流量): {} ({})", entry.filename, self.source_key),
            );
            if let Some(ref mut eng) = self.engine {
                if let Err(e) = eng.open_local_file(&path, start_sec, auto_play, dur_hint) {
                    self.send_toast(format!("本地播放失败: {e}"));
                }
            }
            self.last_playing_state = auto_play;
            self.save_playback_inner(true);
            self.maybe_refill_radio(&track);
            self.sync_tray();
            self.sync_timer_cadence();
            self.broadcast_snapshot();
            if !self.is_ui_connected() {
                self.schedule_bg_trim(3500);
            }
            return;
        }

        // 2) 未缓存 -> 后台线程拉播链（开启自动缓存时先落盘再播）
        let should_cache = self.store.is_playlist_auto_cache(&self.source_key);
        self.loading_hash = track.hash.clone();
        self.status_badge = if should_cache {
            "等待获取歌曲（自动缓存）...".into()
        } else {
            "等待获取歌曲...".into()
        };
        self.status_color_kind = 2;
        self.sync_tray();
        self.sync_timer_cadence();
        self.broadcast_snapshot();

        let api = Arc::clone(&self.api);
        let cache = Arc::clone(&self.cache);
        let bg_events = Arc::clone(&self.bg_events);
        let source_key = self.source_key.clone();
        let hwnd_raw = self.hwnd.0 as usize;
        let play_gen_ref = Arc::clone(&self.play_gen);
        let track_bg = track.clone();

        spawn_slim("kulite-fetch", move || {
            let url_res: SongUrlResult = api.get_song_url(&track_bg, &quality, true);
            if cancel.load(Ordering::Relaxed) || play_gen_ref.load(Ordering::SeqCst) != my_gen {
                return;
            }
            if !url_res.ok || url_res.urls.is_empty() {
                post_bg(
                    hwnd_raw,
                    &bg_events,
                    DaemonBgEvent::TrackLoadFailed {
                        gen: my_gen,
                        track_name: track_bg.name.clone(),
                        error: url_res.error.unwrap_or_else(|| "无法获取播放地址".into()),
                    },
                );
                return;
            }

            if should_cache && !url_res.is_trial {
                let dl = cache.download_to_cache(
                    &track_bg,
                    &quality,
                    &url_res.urls,
                    &url_res.ext,
                    &source_key,
                    &cancel,
                    |pct| {
                        if play_gen_ref.load(Ordering::SeqCst) == my_gen {
                            post_bg(
                                hwnd_raw,
                                &bg_events,
                                DaemonBgEvent::TrackDownloadProgress { gen: my_gen, pct },
                            );
                        }
                    },
                );
                if cancel.load(Ordering::Relaxed) || play_gen_ref.load(Ordering::SeqCst) != my_gen {
                    return;
                }
                if let Ok((entry, path)) = dl {
                    post_bg(
                        hwnd_raw,
                        &bg_events,
                        DaemonBgEvent::TrackReadyLocal {
                            gen: my_gen,
                            path,
                            cache_key: entry.key,
                            start_sec,
                            auto_play,
                            dur_hint,
                            from_cache: false,
                            notice: url_res.notice,
                        },
                    );
                    return;
                }
            }

            post_bg(
                hwnd_raw,
                &bg_events,
                DaemonBgEvent::TrackReadyStream {
                    gen: my_gen,
                    url: url_res.urls[0].clone(),
                    start_sec,
                    auto_play,
                    dur_hint,
                    is_trial: url_res.is_trial,
                    notice: url_res.notice,
                },
            );
        });

        self.save_playback_inner(true);
        self.maybe_refill_radio(&track);
    }

    fn toggle_play_pause(&mut self) {
        if self.current_track.is_none() {
            self.start_or_toggle_radio();
            return;
        }
        if let Some(ref eng) = self.engine {
            if eng.is_playing() {
                eng.pause();
                self.last_playing_state = false;
                self.save_playback_inner(true);
            } else {
                eng.play();
                self.last_playing_state = true;
            }
        }
        self.sync_tray();
        self.sync_timer_cadence();
        self.broadcast_snapshot();
        if !self.last_playing_state && !self.is_ui_connected() {
            self.schedule_bg_trim(2000);
        }
    }

    fn play_next(&mut self, from_end: bool) {
        if self.queue.is_empty() {
            return;
        }
        if from_end && self.play_mode == "one" {
            if let Some(ref eng) = self.engine {
                eng.seek_secs(0.0);
                eng.play();
                self.last_playing_state = true;
            }
            self.broadcast_snapshot();
            return;
        }
        let prev_idx = self.queue_index;
        let next_idx = if self.source_type == "radio" {
            if self.queue_index + 1 < self.queue.len() {
                self.queue_index + 1
            } else {
                let fb = self.current_track.clone();
                self.pull_radio_bg("play", false, true, fb);
                return;
            }
        } else if self.play_mode == "shuffle" && self.queue.len() > 1 {
            self.pick_next_shuffle_index()
        } else {
            (self.queue_index + 1) % self.queue.len()
        };
        self.push_play_back(prev_idx);
        self.start_play_index(next_idx, 0.0, true);
    }

    fn play_prev(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let prev = if self.play_mode == "shuffle" {
            self.play_back_stack
                .pop()
                .filter(|&i| i < self.queue.len())
                .unwrap_or_else(|| {
                    if self.queue_index == 0 {
                        self.queue.len() - 1
                    } else {
                        self.queue_index - 1
                    }
                })
        } else if self.queue_index == 0 {
            self.queue.len() - 1
        } else {
            self.queue_index - 1
        };
        self.start_play_index(prev, 0.0, true);
    }

    fn set_volume(&mut self, vol: f64) {
        let clamped = vol.clamp(0.0, 1.0);
        if let Some(ref mut eng) = self.engine {
            eng.set_volume(clamped);
        }
        self.save_playback_inner(false);
        self.sync_tray();
        self.broadcast_snapshot();
    }

    fn cycle_play_mode(&mut self) {
        self.play_mode = match self.play_mode.as_str() {
            "loop" => "one",
            "one" => "shuffle",
            _ => "loop",
        }
        .into();
        self.planned_next_shuffle = None;
        self.precached_next_for_hash.clear();
        self.save_playback_inner(true);
        self.sync_tray();
        self.broadcast_snapshot();
    }

    fn start_or_toggle_radio(&mut self) {
        if self.source_type == "radio" && self.current_track.is_some() {
            self.toggle_play_pause();
            return;
        }
        if !self.radio_queue.is_empty() {
            self.queue = self.radio_queue.clone();
            self.source_type = "radio".into();
            self.source_key = "radio:heart".into();
            self.playlist_meta = None;
            self.reset_queue_nav();
            self.start_play_index(0, 0.0, true);
        } else {
            self.send_toast("正在拉取红心 Radio 推荐...");
            self.pull_radio_bg("login", true, true, None);
        }
    }

    fn maybe_refill_radio(&mut self, track: &TrackInfo) {
        if self.source_type != "radio" || self.radio_channel == "daily" || self.radio_loading {
            return;
        }
        let remain = self.queue.len().saturating_sub(self.queue_index + 1);
        if remain <= 2 {
            self.pull_radio_bg("play", false, false, Some(track.clone()));
        }
    }

    fn pull_radio_bg(
        &mut self,
        action: &str,
        replace: bool,
        auto_play: bool,
        feedback: Option<TrackInfo>,
    ) {
        if self.radio_loading {
            return;
        }
        self.radio_loading = true;
        let channel = self.radio_channel.clone();
        let pool = self.radio_pool;
        let mark = self.radio_mark_list.clone();
        let remain = if replace {
            0
        } else {
            self.radio_queue.len().saturating_sub(self.queue_index + 1)
        };
        let curr_mixids: Vec<i64> = self
            .radio_queue
            .iter()
            .rev()
            .take(20)
            .map(|t| t.mixsongid)
            .filter(|&n| n > 0)
            .collect();
        let act = action.to_string();
        let playtime = self.last_pos_sec as u64;
        let api = Arc::clone(&self.api);
        let bg = Arc::clone(&self.bg_events);
        let hwnd_raw = self.hwnd.0 as usize;

        spawn_slim("kulite-radio", move || {
            let res = api.pull_radio(
                &channel,
                &act,
                pool,
                feedback.as_ref(),
                playtime,
                &mark,
                remain,
                &curr_mixids,
            );
            post_bg(
                hwnd_raw,
                &bg,
                DaemonBgEvent::RadioPulled {
                    channel,
                    replace,
                    auto_play,
                    res,
                },
            );
        });
    }

    fn maybe_precache_next(&mut self) {
        let Some(cur) = self.current_track.clone() else {
            return;
        };
        if self.last_pos_sec < 20.0 || !self.loading_hash.is_empty() {
            return;
        }
        if self.precached_next_for_hash.eq_ignore_ascii_case(&cur.hash) {
            return;
        }
        let settings = self.store.state_snapshot().settings;
        let auto_pl = self.store.is_playlist_auto_cache(&self.source_key);
        if !settings.precache_next && !auto_pl {
            return;
        }
        self.precached_next_for_hash = cur.hash.clone();

        let Some(next_idx) = self.peek_or_plan_next_index() else {
            return;
        };
        let Some(next_trk) = self.queue.get(next_idx).cloned() else {
            return;
        };
        if next_trk.hash.is_empty()
            || self.cache.has_cached_hash_fast(&next_trk.hash)
            || self.cache.is_downloading_hash(&next_trk.hash, &settings.quality)
        {
            return;
        }

        self.cancel_precache();
        let cancel = Arc::new(AtomicBool::new(false));
        self.precache_cancel = Some(Arc::clone(&cancel));

        let api = Arc::clone(&self.api);
        let cache = Arc::clone(&self.cache);
        let bg = Arc::clone(&self.bg_events);
        let quality = settings.quality;
        let source_key = self.source_key.clone();
        let hwnd_raw = self.hwnd.0 as usize;

        spawn_slim("kulite-precache", move || {
            let u = api.get_song_url(&next_trk, &quality, true);
            if cancel.load(Ordering::Relaxed) || !u.ok || u.is_trial || u.urls.is_empty() {
                return;
            }
            if cache
                .download_to_cache(&next_trk, &quality, &u.urls, &u.ext, &source_key, &cancel, |_| {})
                .is_ok()
            {
                post_bg(hwnd_raw, &bg, DaemonBgEvent::PrecacheDone);
            }
        });
    }

    fn startup_bootstrap(&mut self) {
        let snap = self.store.state_snapshot();
        if let Some(pb) = self.store.load_playback() {
            if let Some(ref mut eng) = self.engine {
                eng.set_volume(pb.volume);
            }
            if matches!(pb.mode.as_str(), "loop" | "one" | "shuffle") {
                self.play_mode = pb.mode.clone();
            }
            if let Some(trk) = pb.track.clone() {
                self.source_type = pb.source_type.clone();
                self.source_key = pb.source_key.clone();
                self.playlist_meta = pb.playlist_meta.clone();
                let mut q = if pb.queue.is_empty() {
                    vec![trk.clone()]
                } else {
                    pb.queue.clone()
                };
                let mut idx = pb.index.min(q.len().saturating_sub(1));

                if pb.source_type == "playlist" {
                    if let Some(ref pm) = pb.playlist_meta {
                        if let Some(cached_pl) = self.store.load_playlist_tracks(&pm.key) {
                            if let Some(full_i) = cached_pl
                                .tracks
                                .iter()
                                .position(|t| t.hash.eq_ignore_ascii_case(&trk.hash))
                            {
                                q = cached_pl.tracks;
                                idx = full_i;
                            }
                        }
                    }
                } else if pb.source_type == "radio" {
                    self.radio_channel = if pb.radio_channel.is_empty() {
                        "normal".into()
                    } else {
                        pb.radio_channel.clone()
                    };
                    self.radio_pool = pb.radio_pool;
                    self.radio_queue = q.clone();
                } else if pb.source_type == "history" {
                    let hist = self.store.load_history();
                    if let Some(hi) = hist
                        .iter()
                        .position(|h| h.hash.eq_ignore_ascii_case(&trk.hash))
                    {
                        q = hist.iter().map(|h| h.to_track()).collect();
                        idx = hi;
                    }
                } else if pb.source_type == "cache" {
                    let sum = self.cache.summary();
                    if let Some(ci) = sum
                        .entries
                        .iter()
                        .position(|e| e.hash.eq_ignore_ascii_case(&trk.hash))
                    {
                        q = sum
                            .entries
                            .iter()
                            .map(|e| TrackInfo {
                                hash: e.hash.clone(),
                                name: e.name.clone(),
                                artist: e.artist.clone(),
                                album: e.album.clone(),
                                duration: e.duration,
                                ..Default::default()
                            })
                            .collect();
                        idx = ci;
                    }
                }

                q.shrink_to_fit();
                self.queue = q;
                self.start_play_index(idx, pb.current_time, snap.settings.auto_resume);
            }
        }

        if snap.auth.is_logged_in() {
            let api = Arc::clone(&self.api);
            let store = Arc::clone(&self.store);
            let bg = Arc::clone(&self.bg_events);
            let h = self.hwnd.0 as usize;
            spawn_slim("kulite-auth", move || {
                let alive = api.ensure_session_alive();
                let mut claim_msg = None;
                if alive && store.state_snapshot().settings.auto_claim_vip {
                    let (_, msg) = api.claim_daily_vip(false);
                    claim_msg = Some(msg);
                }
                post_bg(
                    h,
                    &bg,
                    DaemonBgEvent::SessionChecked {
                        alive,
                        auto_claim_msg: claim_msg,
                    },
                );
            });
        }
    }

    fn handle_bg_events(&mut self) {
        let evs: Vec<DaemonBgEvent> = self
            .bg_events
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();

        for ev in evs {
            match ev {
                DaemonBgEvent::SessionChecked {
                    alive,
                    auto_claim_msg,
                } => {
                    if !alive {
                        self.send_toast("保存的登录态已失效，请点击左侧重新登录");
                    } else if let Some(msg) = auto_claim_msg {
                        if !msg.contains("已领取") {
                            self.send_toast(format!("每日 VIP：{msg}"));
                        }
                    }
                    self.send_ipc(&IpcEvent::StateReloaded {
                        session_alive: Some(alive),
                    });
                    if !self.is_ui_connected() {
                        self.schedule_bg_trim(3000);
                    }
                }
                DaemonBgEvent::VipClaimed { msg } => {
                    self.send_toast(msg);
                    self.send_ipc(&IpcEvent::StateReloaded {
                        session_alive: None,
                    });
                }
                DaemonBgEvent::VipRefreshed => {
                    self.send_toast("已刷新会员状态");
                    self.send_ipc(&IpcEvent::StateReloaded {
                        session_alive: None,
                    });
                }
                DaemonBgEvent::RadioPulled {
                    channel,
                    replace,
                    auto_play,
                    res,
                } => {
                    self.radio_loading = false;
                    if channel != self.radio_channel {
                        continue;
                    }
                    if !res.ok && res.tracks.is_empty() {
                        let msg = res
                            .error
                            .map(|e| format!("拉取红心 Radio 失败: {e}"))
                            .unwrap_or_else(|| "拉取红心 Radio 失败，请稍后重试".into());
                        self.send_toast(msg);
                        self.broadcast_snapshot();
                        continue;
                    }
                    if !res.mark_list.is_empty() {
                        self.radio_mark_list = res.mark_list;
                    }
                    let fresh: Vec<TrackInfo> = res
                        .tracks
                        .iter()
                        .filter(|t| !self.radio_played.contains(&t.hash))
                        .cloned()
                        .collect();
                    let add = if fresh.is_empty() { res.tracks } else { fresh };
                    if replace {
                        self.radio_queue = add;
                    } else {
                        let ex: HashSet<String> =
                            self.radio_queue.iter().map(|t| t.hash.clone()).collect();
                        for t in add {
                            if !ex.contains(&t.hash) {
                                if self.source_type == "radio" {
                                    self.queue.push(t.clone());
                                }
                                self.radio_queue.push(t);
                            }
                        }
                    }
                    if auto_play && !self.radio_queue.is_empty() {
                        let target_idx = if replace {
                            0
                        } else {
                            (self.queue_index + 1).min(self.radio_queue.len().saturating_sub(1))
                        };
                        self.queue = self.radio_queue.clone();
                        self.source_type = "radio".into();
                        self.source_key = "radio:heart".into();
                        self.playlist_meta = None;
                        self.start_play_index(target_idx, 0.0, true);
                    } else {
                        self.broadcast_snapshot();
                    }
                }
                DaemonBgEvent::TrackDownloadProgress { gen, pct } => {
                    if self.play_gen.load(Ordering::SeqCst) == gen {
                        self.status_badge = format!("等待获取歌曲 ({pct}%)...");
                        self.status_color_kind = 2;
                        if self.is_ui_connected() {
                            self.push_tick();
                        }
                    }
                }
                DaemonBgEvent::TrackReadyLocal {
                    gen,
                    path,
                    cache_key,
                    start_sec,
                    auto_play,
                    dur_hint,
                    from_cache,
                    notice,
                } => {
                    if self.play_gen.load(Ordering::SeqCst) != gen {
                        continue;
                    }
                    self.loading_hash.clear();
                    self.cache.set_active_key(Some(&cache_key));
                    self.status_badge = if from_cache {
                        "本地缓存 · 0流量".into()
                    } else {
                        "已自动缓存".into()
                    };
                    self.status_color_kind = 1;
                    if let Some(n) = notice {
                        self.send_toast(n);
                    }
                    if let Some(ref mut eng) = self.engine {
                        if let Err(e) = eng.open_local_file(&path, start_sec, auto_play, dur_hint) {
                            self.send_toast(format!("播放失败: {e}"));
                        }
                    }
                    self.last_playing_state = auto_play;
                    self.sync_tray();
                    self.sync_timer_cadence();
                    self.broadcast_cache_updated();
                    self.broadcast_snapshot();
                    if !self.is_ui_connected() {
                        self.schedule_bg_trim(3500);
                    }
                }
                DaemonBgEvent::TrackReadyStream {
                    gen,
                    url,
                    start_sec,
                    auto_play,
                    dur_hint,
                    is_trial,
                    notice,
                } => {
                    if self.play_gen.load(Ordering::SeqCst) != gen {
                        continue;
                    }
                    self.loading_hash.clear();
                    self.cache.set_active_key(None);
                    let q = self.store.state_snapshot().settings.quality;
                    if is_trial {
                        self.status_badge = "试听60s · 领VIP播完整版".into();
                        self.status_color_kind = 3;
                    } else {
                        self.status_badge = format!("在线 · {q}k");
                        self.status_color_kind = 0;
                    }
                    if let Some(n) = notice {
                        self.send_toast(n);
                    }
                    if let Some(ref mut eng) = self.engine {
                        if let Err(e) = eng.open_url(&url, start_sec, auto_play, dur_hint) {
                            self.send_toast(format!("在线播放失败: {e}"));
                        }
                    }
                    self.last_playing_state = auto_play;
                    self.sync_tray();
                    self.sync_timer_cadence();
                    self.broadcast_snapshot();
                    if !self.is_ui_connected() {
                        self.schedule_bg_trim(4000);
                    }
                }
                DaemonBgEvent::TrackLoadFailed {
                    gen,
                    track_name,
                    error,
                } => {
                    if self.play_gen.load(Ordering::SeqCst) != gen {
                        continue;
                    }
                    self.loading_hash.clear();
                    self.status_badge = "获取失败".into();
                    self.status_color_kind = 4;
                    self.send_toast(format!("「{track_name}」{error}"));
                    self.sync_timer_cadence();
                    self.broadcast_snapshot();
                }
                DaemonBgEvent::ManualCacheDone { track_name, res } => {
                    match res {
                        Ok(fname) => self.send_toast(format!("已缓存：{fname}")),
                        Err(e) => self.send_toast(format!("缓存「{track_name}」失败: {e}")),
                    }
                    self.broadcast_cache_updated();
                    if !self.is_ui_connected() {
                        self.schedule_bg_trim(3500);
                    }
                }
                DaemonBgEvent::PrecacheDone => {
                    self.broadcast_cache_updated();
                    if !self.is_ui_connected() {
                        self.schedule_bg_trim(3500);
                    }
                }
            }
        }
    }

    fn handle_ipc_cmds(&mut self) {
        let cmds = self
            .ipc
            .as_ref()
            .map(|i| i.drain_cmds())
            .unwrap_or_default();

        for cmd in cmds {
            match cmd {
                IpcCmd::GetSnapshot => self.broadcast_snapshot(),
                IpcCmd::PlayQueue {
                    mut queue,
                    index,
                    source_type,
                    source_key,
                    playlist_meta,
                } => {
                    self.consecutive_failures = 0;
                    self.reset_queue_nav();
                    queue.shrink_to_fit();
                    self.queue = queue;
                    self.source_type = source_type;
                    self.source_key = source_key;
                    self.playlist_meta = playlist_meta;
                    self.start_play_index(index, 0.0, true);
                }
                IpcCmd::AppendPlaylistTracks {
                    playlist_key,
                    tracks,
                } => {
                    if self.source_type == "playlist" && self.source_key == playlist_key {
                        let q_seen: HashSet<String> =
                            self.queue.iter().map(|t| t.hash.to_uppercase()).collect();
                        for nt in tracks {
                            if !q_seen.contains(&nt.hash.to_uppercase()) {
                                self.queue.push(nt);
                            }
                        }
                    }
                }
                IpcCmd::TogglePlayPause => self.toggle_play_pause(),
                IpcCmd::PlayNext => self.play_next(false),
                IpcCmd::PlayPrev => self.play_prev(),
                IpcCmd::SeekSecs(sec) => {
                    if let Some(ref eng) = self.engine {
                        eng.seek_secs(sec);
                    }
                    self.last_pos_sec = sec;
                    self.save_playback_inner(true);
                    self.push_tick();
                }
                IpcCmd::SetVolume(vol) => self.set_volume(vol),
                IpcCmd::CyclePlayMode => self.cycle_play_mode(),
                IpcCmd::StartOrToggleRadio => self.start_or_toggle_radio(),
                IpcCmd::SetRadioChannel { channel, auto_play } => {
                    self.radio_channel = channel;
                    self.pull_radio_bg("login", true, auto_play, None);
                    self.broadcast_snapshot();
                }
                IpcCmd::PullRadio {
                    action,
                    replace,
                    auto_play,
                } => {
                    self.pull_radio_bg(&action, replace, auto_play, None);
                }
                IpcCmd::DislikeRadioCurrent => {
                    if let Some(trk) = self.current_track.clone() {
                        let api = Arc::clone(&self.api);
                        let ch = self.radio_channel.clone();
                        let pool = self.radio_pool;
                        let mark = self.radio_mark_list.clone();
                        let pt = self.last_pos_sec as u64;
                        if matches!(ch.as_str(), "normal" | "small" | "peak" | "radio") {
                            spawn_slim("kulite-dislike", move || {
                                let _ = api.pull_radio(
                                    &ch,
                                    "garbage",
                                    pool,
                                    Some(&trk),
                                    pt,
                                    &mark,
                                    3,
                                    &[],
                                );
                            });
                        }
                    }
                    self.play_next(false);
                }
                IpcCmd::RadioLikeFeedback { track } => {
                    let api = Arc::clone(&self.api);
                    let ch = self.radio_channel.clone();
                    let pool = self.radio_pool;
                    let mark = self.radio_mark_list.clone();
                    let pt = self.last_pos_sec as u64;
                    if matches!(ch.as_str(), "normal" | "small" | "peak" | "radio") {
                        spawn_slim("kulite-like-fb", move || {
                            let _ = api.pull_radio(
                                &ch,
                                "click_red",
                                pool,
                                Some(&track),
                                pt,
                                &mark,
                                5,
                                &[],
                            );
                        });
                    }
                }
                IpcCmd::GetCacheSummary => {
                    let sum = self.cache.summary();
                    self.send_ipc(&IpcEvent::CacheSummary {
                        total_bytes: sum.total_bytes,
                        max_bytes: sum.max_bytes,
                        saved_traffic_bytes: sum.saved_traffic_bytes,
                        entries: sum.entries,
                        daemon_private_mb: current_private_mb(),
                    });
                }
                IpcCmd::ManualCacheTrack {
                    track,
                    playlist_key,
                } => {
                    let api = Arc::clone(&self.api);
                    let cache = Arc::clone(&self.cache);
                    let bg = Arc::clone(&self.bg_events);
                    let quality = self.store.state_snapshot().settings.quality;
                    let h = self.hwnd.0 as usize;
                    spawn_slim("kulite-mcache", move || {
                        let u = api.get_song_url(&track, &quality, true);
                        let res = if !u.ok || u.urls.is_empty() {
                            Err(u.error.unwrap_or_else(|| "无法获取地址".into()))
                        } else if u.is_trial {
                            Err("试听片段不写入缓存".into())
                        } else {
                            let cancel = AtomicBool::new(false);
                            cache
                                .download_to_cache(
                                    &track,
                                    &quality,
                                    &u.urls,
                                    &u.ext,
                                    &playlist_key,
                                    &cancel,
                                    |_| {},
                                )
                                .map(|(e, _)| e.filename)
                        };
                        post_bg(
                            h,
                            &bg,
                            DaemonBgEvent::ManualCacheDone {
                                track_name: track.name,
                                res,
                            },
                        );
                    });
                }
                IpcCmd::DeleteCacheEntry { key } => {
                    if self.cache.delete_entry(&key) {
                        self.send_toast("已删除该本地缓存文件");
                        self.broadcast_cache_updated();
                    }
                }
                IpcCmd::ClearPlaylistCache { playlist_key } => {
                    let removed = self.cache.clear_playlist(&playlist_key);
                    self.send_toast(format!("已清理当前歌单独占缓存 {removed} 首"));
                    self.broadcast_cache_updated();
                }
                IpcCmd::ClearAllCache => {
                    let n = self.cache.clear_all();
                    self.send_toast(format!("已清空 {n} 首本地缓存"));
                    self.broadcast_cache_updated();
                }
                IpcCmd::EnforceCacheLimit => {
                    self.store.reload_from_disk();
                    self.cache.enforce_limit(0);
                    self.broadcast_cache_updated();
                }
                IpcCmd::RemoveHistory { hash } => {
                    let _ = self.store.remove_history(&hash);
                    self.send_ipc(&IpcEvent::HistoryUpdated);
                }
                IpcCmd::ClearHistory => {
                    self.store.clear_history();
                    self.send_ipc(&IpcEvent::HistoryUpdated);
                }
                IpcCmd::ReloadState { account_changed } => {
                    self.store.reload_from_disk();
                    if account_changed {
                        self.api.clear_runtime_cache();
                    }
                    if !self.store.state_snapshot().settings.precache_next {
                        self.cancel_precache();
                    }
                    self.sync_tray();
                }
                IpcCmd::ClaimDailyVip { force } => {
                    let api = Arc::clone(&self.api);
                    let bg = Arc::clone(&self.bg_events);
                    let h = self.hwnd.0 as usize;
                    spawn_slim("kulite-vip", move || {
                        let (_, msg) = api.claim_daily_vip(force);
                        post_bg(h, &bg, DaemonBgEvent::VipClaimed { msg });
                    });
                }
                IpcCmd::RefreshVip => {
                    let api = Arc::clone(&self.api);
                    let bg = Arc::clone(&self.bg_events);
                    let h = self.hwnd.0 as usize;
                    spawn_slim("kulite-vipref", move || {
                        let _ = api.get_user_detail();
                        let _ = api.get_vip_detail();
                        post_bg(h, &bg, DaemonBgEvent::VipRefreshed);
                    });
                }
                IpcCmd::ExitApp => {
                    self.save_playback_inner(true);
                    let _ = unsafe { DestroyWindow(self.hwnd) };
                    return;
                }
            }
        }
    }

    fn push_tick(&self) {
        if !self.is_ui_connected() {
            return;
        }
        let (pos, dur, playing) = self
            .engine
            .as_ref()
            .map(|e| e.position_and_duration())
            .unwrap_or((self.last_pos_sec, self.last_dur_sec, false));
        let vol = self.engine.as_ref().map(|e| e.volume()).unwrap_or(0.8);
        self.send_ipc(&IpcEvent::Tick {
            pos_sec: if pos > 0.0 { pos } else { self.last_pos_sec },
            dur_sec: if dur > 0.0 { dur } else { self.last_dur_sec },
            playing,
            volume: vol,
            status_badge: self.status_badge.clone(),
            status_color_kind: self.status_color_kind,
            loading_hash: self.loading_hash.clone(),
            daemon_private_mb: current_private_mb(),
        });
    }

    fn on_timer(&mut self) {
        let now = unix_millis();

        // 1. 跨午夜自动领取新一日概念版 VIP（每 10 分钟检查本地北京时间日期，零网络）
        if now.saturating_sub(self.last_vip_check_ms) >= 600_000 {
            self.last_vip_check_ms = now;
            let today = beijing_date_string();
            if today != self.last_vip_day_check {
                self.last_vip_day_check = today;
                let snap = self.store.state_snapshot();
                if snap.auth.is_logged_in() && snap.settings.auto_claim_vip {
                    let api = Arc::clone(&self.api);
                    let bg = Arc::clone(&self.bg_events);
                    let h = self.hwnd.0 as usize;
                    spawn_slim("kulite-vip-mid", move || {
                        let (_, msg) = api.claim_daily_vip(false);
                        post_bg(h, &bg, DaemonBgEvent::VipClaimed { msg });
                    });
                }
            }
        }

        // 2. 同步音频引擎进度与状态
        if let Some(ref eng) = self.engine {
            let (pos, dur, playing) = eng.position_and_duration();
            if dur > 0.0 {
                self.last_dur_sec = dur;
            }
            if playing {
                self.consecutive_failures = 0;
                self.last_pos_sec = pos;
            }
            if playing != self.last_playing_state {
                self.last_playing_state = playing;
                self.sync_tray();
                self.sync_timer_cadence();
            }
            if playing {
                self.maybe_precache_next();
                let save_interval = if self.is_ui_connected() { 15_000 } else { 30_000 };
                if now.saturating_sub(self.last_save_ms) >= save_interval {
                    self.save_playback_inner(false);
                }
            }
        }

        // 3. 若 UI 在线，推送极简进度 Tick
        if self.is_ui_connected() {
            self.push_tick();
            return;
        }

        // 4. 后台纯托盘态内存保洁：回收闲置 WinHTTP (TLS/CRYPT32) 并周期修剪工作集
        let closed_http = close_idle_session(25);
        if closed_http || (self.trim_due_ms > 0 && now >= self.trim_due_ms) {
            self.trim_due_ms = 0;
            trim_process_memory();
        }
    }
}

unsafe extern "system" fn daemon_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lp.0 as *const CREATESTRUCTW);
        let init = Box::from_raw(cs.lpCreateParams as *mut DaemonInit);
        let app = Box::new(DaemonApp::new(hwnd, init.store, init.api, init.cache));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(app) as isize);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DaemonApp;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let app = &mut *ptr;

    match msg {
        WM_CREATE => {
            app.tray = Some(TrayManager::new(hwnd));
            match AudioEngine::new(hwnd) {
                Ok(eng) => app.engine = Some(eng),
                Err(e) => app.store.log("ERROR", "audio", &e),
            }
            app.ipc = Some(IpcServer::start(hwnd));

            // 零 WinRT 开销的全局键盘/耳机多媒体键监听
            let norepeat = HOT_KEY_MODIFIERS(MOD_NOREPEAT.0);
            let _ = RegisterHotKey(hwnd, HK_MEDIA_PLAY_PAUSE, norepeat, VK_MEDIA_PLAY_PAUSE);
            let _ = RegisterHotKey(hwnd, HK_MEDIA_NEXT, norepeat, VK_MEDIA_NEXT_TRACK);
            let _ = RegisterHotKey(hwnd, HK_MEDIA_PREV, norepeat, VK_MEDIA_PREV_TRACK);
            let _ = RegisterHotKey(hwnd, HK_MEDIA_STOP, norepeat, VK_MEDIA_STOP);

            app.startup_bootstrap();
            app.sync_timer_cadence();
            LRESULT(0)
        }
        WM_HOTKEY => {
            match wp.0 as i32 {
                HK_MEDIA_PLAY_PAUSE => app.toggle_play_pause(),
                HK_MEDIA_NEXT => app.play_next(false),
                HK_MEDIA_PREV => app.play_prev(),
                HK_MEDIA_STOP => {
                    if let Some(ref eng) = app.engine {
                        eng.pause();
                    }
                    app.last_playing_state = false;
                    app.save_playback_inner(true);
                    app.sync_tray();
                    app.broadcast_snapshot();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wp.0 == TIMER_DAEMON {
                app.on_timer();
            }
            LRESULT(0)
        }
        WM_APP_DAEMON_BG => {
            app.handle_bg_events();
            LRESULT(0)
        }
        WM_APP_IPC_CMD => {
            app.handle_ipc_cmds();
            LRESULT(0)
        }
        WM_APP_IPC_UI_CONNECTED => {
            app.sync_timer_cadence();
            app.broadcast_snapshot();
            LRESULT(0)
        }
        WM_APP_IPC_UI_DISCONNECTED => {
            app.sync_timer_cadence();
            let _ = close_idle_session(5);
            trim_process_memory();
            app.schedule_bg_trim(3000);
            LRESULT(0)
        }
        WM_APP_MEDIA_OPENED => {
            let ev_gen = wp.0 as u64;
            let cur_gen = app.engine.as_ref().map(|e| e.current_gen()).unwrap_or(0);
            if ev_gen > 0 && ev_gen == cur_gen {
                if let Some(ref eng) = app.engine {
                    let (pos, dur, playing) = eng.position_and_duration();
                    if dur > 0.0 {
                        app.last_dur_sec = dur;
                    }
                    if pos > 0.0 {
                        app.last_pos_sec = pos;
                    }
                    app.last_playing_state = playing;
                }
                app.sync_tray();
                app.sync_timer_cadence();
                app.broadcast_snapshot();
                if !app.is_ui_connected() {
                    app.schedule_bg_trim(2500);
                }
            }
            LRESULT(0)
        }
        WM_APP_MEDIA_ENDED => {
            let ev_gen = wp.0 as u64;
            let cur_gen = app.engine.as_ref().map(|e| e.current_gen()).unwrap_or(0);
            if ev_gen > 0 && ev_gen == cur_gen {
                app.consecutive_failures = 0;
                app.play_next(true);
            }
            LRESULT(0)
        }
        WM_APP_MEDIA_FAILED => {
            let ev_gen = wp.0 as u64;
            let cur_gen = app.engine.as_ref().map(|e| e.current_gen()).unwrap_or(0);
            if ev_gen == 0 || ev_gen != cur_gen {
                return LRESULT(0);
            }
            let detail = app
                .engine
                .as_ref()
                .map(|e| e.take_last_error())
                .unwrap_or_default();
            let trk_name = app
                .current_track
                .as_ref()
                .map(|t| t.name.clone())
                .unwrap_or_default();
            app.store
                .log("ERROR", "audio", &format!("MediaFailed ({trk_name}): {detail}"));

            let now = unix_millis();
            app.consecutive_failures += 1;
            let too_fast = now.saturating_sub(app.last_fail_ms) < 1200;
            app.last_fail_ms = now;

            if app.consecutive_failures >= 3 || (app.consecutive_failures >= 2 && too_fast) {
                if let Some(ref mut eng) = app.engine {
                    eng.stop();
                }
                app.last_playing_state = false;
                app.status_badge = "播放异常已暂停".into();
                app.status_color_kind = 4;
                app.send_toast("连续播放失败已自动暂停（可在设置页查看运行日志）");
                app.sync_tray();
                app.sync_timer_cadence();
                app.broadcast_snapshot();
            } else {
                app.send_toast(format!("「{trk_name}」解码失败，尝试下一首"));
                app.play_next(false);
            }
            LRESULT(0)
        }
        WM_TRAY_SET_VOL => {
            let pct = (wp.0 as i32).clamp(0, 100);
            app.set_volume(pct as f64 / 100.0);
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let ev = (lp.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                spawn_ui_or_focus();
            } else if ev == WM_RBUTTONUP {
                let playing = app.engine.as_ref().map(|e| e.is_playing()).unwrap_or(false);
                let vol = app.engine.as_ref().map(|e| e.volume()).unwrap_or(0.8);
                let vol_pct = (vol * 100.0).round().clamp(0.0, 100.0) as u32;
                let pal = palette_by_id(&app.store.state_snapshot().settings.theme);
                let mode = app.play_mode.clone();
                if let Some(ref mut tray) = app.tray {
                    tray.show_menu(pal, playing, vol_pct, &mode);
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = (wp.0 & 0xFFFF) as usize;
            match cmd {
                TRAY_CMD_SHOW => spawn_ui_or_focus(),
                TRAY_CMD_PLAY_PAUSE => app.toggle_play_pause(),
                TRAY_CMD_PREV => app.play_prev(),
                TRAY_CMD_NEXT => app.play_next(false),
                TRAY_CMD_MODE => app.cycle_play_mode(),
                TRAY_CMD_EXIT => {
                    app.save_playback_inner(true);
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_ENDSESSION => {
            app.save_playback_inner(true);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_DAEMON);
            let _ = UnregisterHotKey(hwnd, HK_MEDIA_PLAY_PAUSE);
            let _ = UnregisterHotKey(hwnd, HK_MEDIA_NEXT);
            let _ = UnregisterHotKey(hwnd, HK_MEDIA_PREV);
            let _ = UnregisterHotKey(hwnd, HK_MEDIA_STOP);
            if let Some(c) = app.active_cancel.take() {
                c.store(true, Ordering::Relaxed);
            }
            app.cancel_precache();
            app.save_playback_inner(true);
            if let Some(ref ipc) = app.ipc {
                ipc.shutdown_all();
            }
            if let Some(ref mut eng) = app.engine {
                eng.stop();
            }
            app.engine = None;
            app.tray = None;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

struct DaemonInit {
    store: Arc<DataStore>,
    api: Arc<KugouClient>,
    cache: Arc<AudioCache>,
}

pub fn run_daemon(base_dir: &Path) {
    unsafe {
        // 必须在创建任何窗口之前全局禁用 IMM32 与 TSF，彻底拦截搜狗等第三方输入法 DLL 注入
        let _ = ImmDisableIME(u32::MAX);
        let _ = ImmDisableTextFrameService(u32::MAX);

        let mtx_name = wide(DAEMON_MUTEX_NAME);
        let _mtx = CreateMutexW(None, true, PCWSTR(mtx_name.as_ptr()));
        if windows::Win32::Foundation::GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }

        let store = Arc::new(DataStore::new(base_dir));
        let api = Arc::new(KugouClient::new(Arc::clone(&store)));
        let cache = Arc::new(AudioCache::new(Arc::clone(&store)));

        store.log(
            "INFO",
            "daemon",
            &format!(
                "KuLite 极简后台播放内核启动 (无WinRT/无IME/无GDI+, data={})",
                store.data_dir.display()
            ),
        );

        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = wide(DAEMON_WND_CLASS);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(daemon_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let init = Box::into_raw(Box::new(DaemonInit { store, api, cache }));
        let Ok(_hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            Some(init as *const _),
        ) else {
            drop(Box::from_raw(init));
            return;
        };

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
