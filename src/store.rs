use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::crypto::{calculate_mid, generate_guid, generate_mac, random_alnum};
use crate::models::*;

const MAX_LOG_BYTES: u64 = 512 * 1024;
const MAX_HISTORY_ITEMS: usize = 100;

pub fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 纯整数 Civil-from-Days 算法计算北京时间 (UTC+8) YYYY-MM-DD HH:MM:SS（零 chrono 依赖）
fn beijing_ymd_hms() -> (i32, u32, u32, u32, u32, u32) {
    let secs = unix_secs() + 8 * 3600;
    let days = (secs / 86400) as i64;
    let rem = (secs % 86400) as u32;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;

    // Howard Hinnant civil_from_days
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = (if m <= 2 { y + 1 } else { y }) as i32;
    (year, m, d, hh, mm, ss)
}

pub fn beijing_date_string() -> String {
    let (y, m, d, _, _, _) = beijing_ymd_hms();
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn beijing_timestamp() -> String {
    let (y, m, d, hh, mm, ss) = beijing_ymd_hms();
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}")
}

fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|s| s.to_str()).unwrap_or("json")
    ));
    fs::write(&tmp, content.as_bytes()).map_err(|e| e.to_string())?;
    for attempt in 0..3 {
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 2 => {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(e.to_string());
            }
        }
    }
    Ok(())
}

fn sanitize_log(s: &str) -> String {
    // 简单脱敏敏感凭据明文值
    let mut out = s.to_string();
    for key in [
        "\"token\":\"",
        "token=",
        "\"t1\":\"",
        "\"vip_token\":\"",
        "\"access_token\":\"",
        "access_token=",
        "\"p3\":\"",
    ] {
        let mut start = 0;
        while let Some(pos) = out[start..].find(key) {
            let val_start = start + pos + key.len();
            let val_end = out[val_start..]
                .find(|c: char| c == '"' || c == ';' || c == '&' || c == ' ' || c == ',' || c == '}')
                .map(|i| val_start + i)
                .unwrap_or(out.len());
            if val_end > val_start + 6 {
                out.replace_range(val_start + 4..val_end, "***");
                start = val_start + 7;
            } else {
                start = val_end;
            }
        }
    }
    out
}

pub struct DataStore {
    pub data_dir: PathBuf,
    state: RwLock<AppState>,
    log_lock: Mutex<()>,
    file_lock: Mutex<()>,
}

impl DataStore {
    pub fn new(base_dir: &Path) -> Self {
        let data_dir = base_dir.join("data");
        let _ = fs::create_dir_all(&data_dir);
        let _ = fs::create_dir_all(data_dir.join("playlists"));

        let state_path = data_dir.join("state.json");
        let mut st = if state_path.exists() {
            fs::read_to_string(&state_path)
                .ok()
                .and_then(|s| serde_json::from_str::<AppState>(&s).ok())
                .unwrap_or_default()
        } else {
            AppState::default()
        };

        let mut dirty = !state_path.exists();
        if st.device.guid.is_empty() {
            st.device.guid = generate_guid();
            dirty = true;
        }
        if st.device.mid.is_empty() {
            st.device.mid = calculate_mid(&st.device.guid);
            dirty = true;
        }
        if st.device.dev.is_empty() {
            st.device.dev = random_alnum(10, false);
            dirty = true;
        }
        if st.device.mac.is_empty() {
            st.device.mac = generate_mac();
            dirty = true;
        }
        if st.settings.cache_dir.is_empty() {
            st.settings.cache_dir = data_dir.join("cache").to_string_lossy().to_string();
            dirty = true;
        }
        if st.settings.quality != "128" && st.settings.quality != "320" {
            st.settings.quality = "128".to_string();
            dirty = true;
        }
        if st.settings.max_cache_mb < 20 {
            st.settings.max_cache_mb = 500;
            dirty = true;
        }
        if st.auth.userid > 0 && st.last_userid != st.auth.userid {
            st.last_userid = st.auth.userid;
            dirty = true;
        }
        let _ = fs::create_dir_all(&st.settings.cache_dir);
        let _ = fs::create_dir_all(data_dir.join("accounts"));

        let store = Self {
            data_dir,
            state: RwLock::new(st),
            log_lock: Mutex::new(()),
            file_lock: Mutex::new(()),
        };
        store.migrate_legacy_to_active_account();
        if dirty {
            store.save_state();
        }
        store
    }

    pub fn active_account_id(&self) -> u64 {
        let g = self.state.read().unwrap();
        if g.auth.userid > 0 {
            g.auth.userid
        } else {
            g.last_userid
        }
    }

    fn account_dir_for(&self, uid: u64) -> PathBuf {
        let dir = if uid > 0 {
            self.data_dir.join("accounts").join(uid.to_string())
        } else {
            self.data_dir.join("accounts").join("guest")
        };
        let _ = fs::create_dir_all(dir.join("playlists"));
        dir
    }

    pub fn account_dir(&self) -> PathBuf {
        self.account_dir_for(self.active_account_id())
    }

    /// 无损迁移旧版平铺在 data/ 下的歌单、历史和断点续播文件到对应账号独立目录 data/accounts/<uid>/
    fn migrate_legacy_to_active_account(&self) {
        let uid = self.active_account_id();
        if uid == 0 {
            return;
        }
        let acc_dir = self.account_dir_for(uid);
        for fname in ["meta_cache.json", "history.json", "playback.json"] {
            let src = self.data_dir.join(fname);
            let dst = acc_dir.join(fname);
            if src.exists() && !dst.exists() {
                if fs::copy(&src, &dst).is_ok() {
                    let _ = fs::remove_file(&src);
                }
            }
        }
        let legacy_pl = self.data_dir.join("playlists");
        let dst_pl = acc_dir.join("playlists");
        if legacy_pl.exists() {
            if let Ok(rd) = fs::read_dir(&legacy_pl) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_file() {
                        if let Some(name) = p.file_name() {
                            let dst = dst_pl.join(name);
                            if !dst.exists() {
                                if fs::copy(&p, &dst).is_ok() {
                                    let _ = fs::remove_file(&p);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn load_account_vip(&self, uid: u64) -> Option<VipState> {
        if uid == 0 {
            return None;
        }
        let p = self.account_dir_for(uid).join("vip.json");
        fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    }

    fn save_account_vip(&self, uid: u64, vip: &VipState) {
        if uid == 0 {
            return;
        }
        let p = self.account_dir_for(uid).join("vip.json");
        if let Ok(json) = serde_json::to_string(vip) {
            let _ = write_atomic(&p, &json);
        }
    }

    pub fn state_snapshot(&self) -> AppState {
        self.state.read().unwrap().clone()
    }

    /// 双进程协作：当另一进程（如 UI 登录/改设置 或 Daemon 领 VIP）更新 state.json 后原子重载内存状态
    pub fn reload_from_disk(&self) {
        let state_path = self.data_dir.join("state.json");
        if let Ok(raw) = fs::read_to_string(&state_path) {
            if let Ok(loaded) = serde_json::from_str::<AppState>(&raw) {
                let mut g = self.state.write().unwrap();
                *g = loaded;
            }
        }
    }

    pub fn update_state<F>(&self, f: F)
    where
        F: FnOnce(&mut AppState),
    {
        let mut save_vip_pair: Option<(u64, VipState)> = None;
        let mut save_old_vip: Option<(u64, VipState)> = None;
        let mut newly_logged_uid: u64 = 0;
        {
            let mut guard = self.state.write().unwrap();
            let prev_last_uid = guard.last_userid;
            let prev_vip = guard.vip.clone();
            f(&mut guard);
            if guard.auth.userid > 0 {
                let new_uid = guard.auth.userid;
                if prev_last_uid > 0 && prev_last_uid != new_uid {
                    // 切换到另一个账号：先保留原账号 VIP 状态，再加载新账号独立的 VIP 快照
                    save_old_vip = Some((prev_last_uid, prev_vip));
                    guard.vip = self.load_account_vip(new_uid).unwrap_or_default();
                } else if guard.vip.detail.is_none() && guard.vip.last_claim_day.is_empty() {
                    if let Some(saved) = self.load_account_vip(new_uid) {
                        guard.vip = saved;
                    }
                }
                guard.last_userid = new_uid;
                newly_logged_uid = new_uid;
                save_vip_pair = Some((new_uid, guard.vip.clone()));
            }
        }
        if let Some((old_uid, old_vip)) = save_old_vip {
            let _g = self.file_lock.lock().unwrap();
            self.save_account_vip(old_uid, &old_vip);
        }
        if newly_logged_uid > 0 {
            self.migrate_legacy_to_active_account();
        }
        if let Some((uid, vip)) = save_vip_pair {
            let _g = self.file_lock.lock().unwrap();
            self.save_account_vip(uid, &vip);
        }
        self.save_state();
    }

    pub fn save_state(&self) {
        let _g = self.file_lock.lock().unwrap();
        let snap = self.state.read().unwrap().clone();
        if let Ok(json) = serde_json::to_string_pretty(&snap) {
            let _ = write_atomic(&self.data_dir.join("state.json"), &json);
        }
    }

    pub fn set_dfid(&self, dfid: &str, is_mobile: bool) {
        if dfid.is_empty() || dfid == "-" {
            return;
        }
        self.update_state(|s| {
            if is_mobile {
                s.device.mobile_dfid = dfid.to_string();
                s.device.dfid = dfid.to_string();
            } else {
                s.device.web_dfid = dfid.to_string();
                if s.device.mobile_dfid.is_empty() {
                    s.device.dfid = dfid.to_string();
                }
            }
        });
    }

    pub fn is_playlist_auto_cache(&self, key: &str) -> bool {
        if key.is_empty() {
            return false;
        }
        self.state
            .read()
            .unwrap()
            .settings
            .auto_cache_playlists
            .iter()
            .any(|k| k == key)
    }

    pub fn toggle_playlist_auto_cache(&self, key: &str, enabled: Option<bool>) -> bool {
        let mut result = false;
        self.update_state(|s| {
            let pos = s.settings.auto_cache_playlists.iter().position(|k| k == key);
            let next = enabled.unwrap_or(pos.is_none());
            if next && pos.is_none() {
                s.settings.auto_cache_playlists.push(key.to_string());
            } else if !next {
                if let Some(i) = pos {
                    s.settings.auto_cache_playlists.remove(i);
                }
            }
            result = next;
        });
        result
    }

    /// 退出登录：仅清除在线凭据，绝不删除该账号的歌单、历史记录、续播进度或全局音频缓存
    pub fn clear_auth(&self) {
        let (prev_uid, prev_vip) = {
            let g = self.state.read().unwrap();
            (if g.auth.userid > 0 { g.auth.userid } else { g.last_userid }, g.vip.clone())
        };
        if prev_uid > 0 {
            let _g = self.file_lock.lock().unwrap();
            self.save_account_vip(prev_uid, &prev_vip);
        }
        self.update_state(|s| {
            if s.auth.userid > 0 {
                s.last_userid = s.auth.userid;
            }
            s.auth = AuthInfo::default();
            s.vip.detail = None;
            s.vip.user_info_vip_dates.clear();
        });
    }

    // ===== 歌单元数据持久化（按账号独立隔离，data/accounts/<uid>/） =====
    pub fn load_playlists_meta(&self) -> PlaylistsMetaFile {
        let p = self.account_dir().join("meta_cache.json");
        fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_playlists_meta(&self, playlists: &[PlaylistInfo]) {
        let _g = self.file_lock.lock().unwrap();
        let meta = PlaylistsMetaFile {
            playlists: Some(playlists.to_vec()),
            playlists_at: unix_millis(),
        };
        if let Ok(json) = serde_json::to_string(&meta) {
            let _ = write_atomic(&self.account_dir().join("meta_cache.json"), &json);
        }
    }

    fn playlist_file(&self, key: &str) -> PathBuf {
        let safe: String = key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.account_dir().join("playlists").join(format!("{safe}.json"))
    }

    pub fn load_playlist_tracks(&self, key: &str) -> Option<PlaylistTracksCache> {
        let p = self.playlist_file(key);
        fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn save_playlist_tracks(&self, key: &str, cache: &PlaylistTracksCache) {
        let _g = self.file_lock.lock().unwrap();
        if let Ok(json) = serde_json::to_string(cache) {
            let _ = write_atomic(&self.playlist_file(key), &json);
        }
    }

    /// 增量将新红心收藏的歌曲插入本地歌单缓存顶部，绝不清空已加载的 1000+ 首曲目
    pub fn prepend_track_to_playlist_cache(&self, key: &str, track: &TrackInfo) {
        let _g = self.file_lock.lock().unwrap();
        let p = self.playlist_file(key);
        let Some(mut cached) = fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str::<PlaylistTracksCache>(&s).ok())
        else {
            return;
        };
        if !cached.tracks.iter().any(|t| t.hash.eq_ignore_ascii_case(&track.hash)) {
            let mut t = track.clone();
            if t.add_time == 0 {
                t.add_time = unix_secs();
            }
            cached.tracks.insert(0, t);
            cached.total = cached.total.max(cached.tracks.len());
            cached.updated_at = unix_millis();
            if let Ok(json) = serde_json::to_string(&cached) {
                let _ = write_atomic(&p, &json);
            }
        }
    }

    // ===== 播放断点续播（按账号独立） =====
    pub fn load_playback(&self) -> Option<PlaybackSnapshot> {
        let p = self.account_dir().join("playback.json");
        fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn save_playback(&self, mut snap: PlaybackSnapshot) {
        let Some(ref trk) = snap.track else { return };
        if trk.hash.is_empty() {
            return;
        }
        if snap.queue.len() > 80 {
            let start = snap.index.saturating_sub(20).min(snap.queue.len() - 80);
            snap.queue = snap.queue[start..start + 80].to_vec();
            snap.index = snap.index.saturating_sub(start).min(snap.queue.len() - 1);
        } else if snap.queue.is_empty() {
            snap.queue = vec![trk.clone()];
            snap.index = 0;
        }
        snap.current_time = (snap.current_time.max(0.0) * 10.0).round() / 10.0;
        snap.volume = snap.volume.clamp(0.0, 1.0);
        snap.saved_at = unix_millis();
        let _g = self.file_lock.lock().unwrap();
        if let Ok(json) = serde_json::to_string(&snap) {
            let _ = write_atomic(&self.account_dir().join("playback.json"), &json);
        }
    }

    // ===== 最近 100 首播放历史（按账号独立） =====
    pub fn load_history(&self) -> Vec<HistoryItem> {
        let p = self.account_dir().join("history.json");
        let mut list: Vec<HistoryItem> = fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        list.truncate(MAX_HISTORY_ITEMS);
        list
    }

    pub fn record_history(
        &self,
        track: &TrackInfo,
        source_type: &str,
        source_key: &str,
        source_name: &str,
    ) -> Vec<HistoryItem> {
        let _g = self.file_lock.lock().unwrap();
        let hash = track.hash.to_uppercase();
        let mut list = self.load_history();
        let prev_count = if let Some(pos) = list.iter().position(|x| x.hash.eq_ignore_ascii_case(&hash)) {
            let c = list[pos].play_count.max(1);
            list.remove(pos);
            c
        } else {
            0
        };
        list.insert(
            0,
            HistoryItem {
                hash,
                name: track.name.clone(),
                artist: track.artist.clone(),
                album: track.album.clone(),
                album_id: track.album_id.clone(),
                album_audio_id: track.album_audio_id,
                mixsongid: track.mixsongid,
                duration: track.duration,
                cover: track.cover.clone(),
                source_type: source_type.to_string(),
                source_key: source_key.to_string(),
                source_name: source_name.to_string(),
                played_at: unix_millis(),
                play_count: prev_count + 1,
            },
        );
        list.truncate(MAX_HISTORY_ITEMS);
        if let Ok(json) = serde_json::to_string(&list) {
            let _ = write_atomic(&self.account_dir().join("history.json"), &json);
        }
        list
    }

    pub fn remove_history(&self, hash: &str) -> Vec<HistoryItem> {
        let _g = self.file_lock.lock().unwrap();
        let list: Vec<HistoryItem> = self
            .load_history()
            .into_iter()
            .filter(|x| !x.hash.eq_ignore_ascii_case(hash))
            .collect();
        if let Ok(json) = serde_json::to_string(&list) {
            let _ = write_atomic(&self.account_dir().join("history.json"), &json);
        }
        list
    }

    pub fn clear_history(&self) {
        let _g = self.file_lock.lock().unwrap();
        let _ = write_atomic(&self.account_dir().join("history.json"), "[]");
    }

    // ===== 脱敏轮转日志 =====
    pub fn log(&self, level: &str, scope: &str, msg: &str) {
        let _g = self.log_lock.lock().unwrap();
        let log_path = self.data_dir.join("app.log");
        if let Ok(meta) = fs::metadata(&log_path) {
            if meta.len() >= MAX_LOG_BYTES {
                let old = self.data_dir.join("app.log.old");
                let _ = fs::remove_file(&old);
                let _ = fs::rename(&log_path, &old);
            }
        }
        let line = format!(
            "[{}] [{}] [{}] {}\n",
            beijing_timestamp(),
            level,
            scope,
            sanitize_log(msg)
        );
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&log_path) {
            let _ = f.write_all(line.as_bytes());
        }
    }

    pub fn read_recent_logs(&self, max_lines: usize) -> String {
        let _g = self.log_lock.lock().unwrap();
        let log_path = self.data_dir.join("app.log");
        let Ok(content) = fs::read_to_string(log_path) else {
            return "暂无运行日志".to_string();
        };
        let lines: Vec<&str> = content.lines().collect();
        let start = lines.len().saturating_sub(max_lines);
        lines[start..].join("\r\n")
    }

    pub fn clear_logs(&self) {
        let _g = self.log_lock.lock().unwrap();
        let _ = fs::write(self.data_dir.join("app.log"), b"");
        let _ = fs::remove_file(self.data_dir.join("app.log.old"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_multi_account_isolation_and_logout_preservation() {
        let tmp = std::env::temp_dir().join(format!("kulite_acc_test_{}", unix_millis()));
        let _ = fs::remove_dir_all(&tmp);
        let store = DataStore::new(&tmp);

        // 1. 账号 A 登录并写入 250 首大歌单 + 历史记录 + VIP
        store.update_state(|s| {
            s.auth.userid = 1001;
            s.auth.token = "tok_a".into();
            s.vip.last_claim_day = "2026-12-05".into();
            s.vip.last_claim_status = "claimed".into();
        });
        let pl_a = PlaylistInfo { key: "pl:like_a".into(), name: "我喜欢A".into(), is_like: true, ..Default::default() };
        store.save_playlists_meta(&[pl_a.clone()]);
        let tracks_a: Vec<TrackInfo> = (0..250)
            .map(|i| TrackInfo { hash: format!("HASH_A_{i:04}"), name: format!("Song {i}"), ..Default::default() })
            .collect();
        store.save_playlist_tracks(&pl_a.key, &PlaylistTracksCache { tracks: tracks_a, total: 250, loaded_pages: 2, pagesize: 200, updated_at: 1 });
        store.record_history(&TrackInfo { hash: "HASH_A_0001".into(), name: "Song 1".into(), ..Default::default() }, "playlist", &pl_a.key, "我喜欢A");

        // 2. 账号 A 退出登录：歌单、250 首曲目、历史记录全部完整保留
        store.clear_auth();
        assert!(!store.state_snapshot().auth.is_logged_in());
        assert_eq!(store.active_account_id(), 1001);
        assert_eq!(store.load_playlists_meta().playlists.unwrap().len(), 1);
        assert_eq!(store.load_playlist_tracks(&pl_a.key).unwrap().tracks.len(), 250);
        assert_eq!(store.load_history().len(), 1);

        // 3. 账号 B 登录：看到独立空白数据，不串号，也不影响账号 A
        store.update_state(|s| {
            s.auth.userid = 2002;
            s.auth.token = "tok_b".into();
        });
        assert_eq!(store.active_account_id(), 2002);
        assert!(store.load_playlists_meta().playlists.is_none());
        assert!(store.load_history().is_empty());
        assert!(store.state_snapshot().vip.last_claim_day.is_empty());

        let pl_b = PlaylistInfo { key: "pl:like_b".into(), name: "我喜欢B".into(), is_like: true, ..Default::default() };
        store.save_playlists_meta(&[pl_b.clone()]);
        store.record_history(&TrackInfo { hash: "HASH_B_0001".into(), name: "Song B".into(), ..Default::default() }, "playlist", &pl_b.key, "我喜欢B");

        // 4. 切回账号 A：250 首大歌单、历史记录、VIP 领取日 100% 原样恢复
        store.update_state(|s| {
            s.auth.userid = 1001;
            s.auth.token = "tok_a2".into();
        });
        assert_eq!(store.active_account_id(), 1001);
        assert_eq!(store.load_playlist_tracks(&pl_a.key).unwrap().tracks.len(), 250);
        assert_eq!(store.load_history()[0].hash, "HASH_A_0001");
        assert_eq!(store.state_snapshot().vip.last_claim_day, "2026-12-05");

        // 5. 增量收藏新歌到 A 的歌单，250 首变 251 首，绝不清空回退
        store.prepend_track_to_playlist_cache(&pl_a.key, &TrackInfo { hash: "HASH_NEW".into(), name: "New".into(), ..Default::default() });
        assert_eq!(store.load_playlist_tracks(&pl_a.key).unwrap().tracks.len(), 251);

        let _ = fs::remove_dir_all(&tmp);
    }
}
