use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use crate::http::download_to_file;
use crate::models::{CacheEntry, CacheIndexFile, TrackInfo};
use crate::store::{unix_millis, DataStore};

pub struct CacheSummary {
    pub total_bytes: u64,
    pub max_bytes: u64,
    pub saved_traffic_bytes: u64,
    pub entries: Vec<CacheEntry>,
}

struct CacheInner {
    index: CacheIndexFile,
    hashes: HashSet<String>,
    playing_key: Option<String>,
    downloading_keys: HashSet<String>,
}

impl CacheInner {
    #[inline]
    fn is_protected(&self, key: &str) -> bool {
        self.playing_key.as_deref() == Some(key) || self.downloading_keys.contains(key)
    }
}

pub struct AudioCache {
    store: Arc<DataStore>,
    inner: Mutex<CacheInner>,
}

impl AudioCache {
    pub fn new(store: Arc<DataStore>) -> Self {
        let mgr = Self {
            store,
            inner: Mutex::new(CacheInner {
                index: CacheIndexFile::default(),
                hashes: HashSet::new(),
                playing_key: None,
                downloading_keys: HashSet::new(),
            }),
        };
        mgr.reload();
        mgr
    }

    pub fn cache_dir(&self) -> PathBuf {
        let dir = self.store.state_snapshot().settings.cache_dir;
        let p = if dir.is_empty() {
            self.store.data_dir.join("cache")
        } else {
            PathBuf::from(dir)
        };
        let _ = fs::create_dir_all(&p);
        p
    }

    pub fn lyrics_dir(&self) -> PathBuf {
        let p = self.cache_dir().join("lyrics");
        let _ = fs::create_dir_all(&p);
        p
    }

    fn index_file(&self) -> PathBuf {
        self.cache_dir().join("index.json")
    }

    pub fn make_key(hash: &str, quality: &str) -> String {
        let q = if quality == "320" { "320" } else { "128" };
        format!("{}_{q}", hash.trim().to_ascii_uppercase())
    }

    pub fn clean_title(raw_name: &str, raw_artist: &str) -> (String, String) {
        let mut name = raw_name.trim().to_string();
        let mut artist = raw_artist.trim().to_string();
        if let Some(idx) = name.find(" - ") {
            let prefix = name[..idx].trim();
            let rest = name[idx + 3..].trim();
            if artist.is_empty() {
                artist = prefix.to_string();
                name = rest.to_string();
            } else if !rest.is_empty()
                && (prefix.eq_ignore_ascii_case(&artist)
                    || strip_sep(prefix).eq_ignore_ascii_case(&strip_sep(&artist)))
            {
                name = rest.to_string();
            }
        }
        if name.is_empty() {
            name = "未知歌曲".to_string();
        }
        if artist.is_empty() {
            artist = "未知歌手".to_string();
        }
        (name, artist)
    }

    fn sanitize_part(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut prev_space = false;
        for ch in s.chars() {
            let c = match ch {
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
                c if (c as u32) < 0x20 => '_',
                c if c.is_whitespace() => ' ',
                c => c,
            };
            if c == ' ' {
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
            } else {
                out.push(c);
                prev_space = false;
            }
        }
        out.trim().trim_end_matches(['.', ' ']).to_string()
    }

    fn is_win_reserved(name: &str) -> bool {
        let u = name.to_ascii_uppercase();
        matches!(
            u.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
    }

    fn build_human_filename_with_set(
        hash: &str,
        quality: &str,
        ext: &str,
        raw_name: &str,
        raw_artist: &str,
        self_filename_lower: Option<&str>,
        used_lower: &HashSet<String>,
        dir: Option<&Path>,
    ) -> String {
        let clean_ext: String = ext
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        let clean_ext = if clean_ext.is_empty() {
            "mp3".to_string()
        } else {
            clean_ext
        };

        let (name, artist) = Self::clean_title(raw_name, raw_artist);
        let sa = Self::sanitize_part(&artist);
        let sn = Self::sanitize_part(&name);

        let mut base = if !sa.is_empty() && sa != "未知歌手" && !sn.is_empty() && sn != "未知歌曲" {
            format!("{sa} - {sn}")
        } else if !sn.is_empty() && sn != "未知歌曲" {
            sn
        } else {
            format!("{}_{quality}", hash.to_ascii_uppercase())
        };

        if base.chars().count() > 115 {
            base = base
                .chars()
                .take(115)
                .collect::<String>()
                .trim_end_matches(['.', ' '])
                .to_string();
        }
        if base.is_empty() || Self::is_win_reserved(&base) {
            base = format!("_{}", if base.is_empty() { hash } else { &base });
        }

        let is_taken = |cand: &str| -> bool {
            let cand_l = cand.to_lowercase();
            if self_filename_lower == Some(cand_l.as_str()) {
                return false;
            }
            if used_lower.contains(&cand_l) {
                return true;
            }
            dir.map(|d| d.join(cand).exists()).unwrap_or(false)
        };

        let cand1 = format!("{base}.{clean_ext}");
        if !is_taken(&cand1) {
            return cand1;
        }
        let short_h: String = hash.chars().take(6).collect::<String>().to_ascii_uppercase();
        let suffix = if quality == "320" {
            format!("320k_{short_h}")
        } else {
            short_h
        };
        let cand2 = format!("{base} ({suffix}).{clean_ext}");
        if !is_taken(&cand2) {
            return cand2;
        }
        format!("{}_{quality}.{clean_ext}", hash.to_ascii_uppercase())
    }

    /// O(N) 单次目录扫描完成启动校验、临时文件清理与旧文件名规范化（毫秒级完成千首级缓存校验）
    pub fn reload(&self) {
        let dir = self.cache_dir();
        let _ = self.lyrics_dir();
        let idx_file = self.index_file();

        let loaded: CacheIndexFile = if idx_file.exists() {
            fs::read_to_string(&idx_file)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        } else {
            CacheIndexFile::default()
        };

        // 单次 read_dir 扫描磁盘文件（清理残留 .tmp + 构建 O(1) 文件存在性与大小映射）
        let mut disk_files: HashMap<String, (String, u64)> = HashMap::new();
        if let Ok(rd) = fs::read_dir(&dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.extension().and_then(|e| e.to_str()) == Some("tmp") {
                    let _ = fs::remove_file(&p);
                    continue;
                }
                if let Ok(meta) = ent.metadata() {
                    if meta.is_file() {
                        if let Some(name) = ent.file_name().to_str() {
                            disk_files.insert(name.to_lowercase(), (name.to_string(), meta.len()));
                        }
                    }
                }
            }
        }

        let mut g = self.inner.lock().unwrap();
        g.index = loaded;

        // 校验磁盘文件真实性与大小（O(N) 内存查表，零逐文件 stat 系统调用）
        let mut changed = false;
        let keys: Vec<String> = g.index.entries.keys().cloned().collect();
        for key in keys {
            let fname_l = g.index.entries[&key].filename.to_lowercase();
            match disk_files.get(&fname_l) {
                Some((_, sz)) if *sz > 0 => {
                    if let Some(e) = g.index.entries.get_mut(&key) {
                        if e.size != *sz {
                            e.size = *sz;
                            changed = true;
                        }
                    }
                }
                _ => {
                    g.index.entries.remove(&key);
                    changed = true;
                }
            }
        }

        // O(N) 构建已占用文件名集合，自动将旧 HASH_128.mp3 迁移为「歌手名 - 歌名.mp3」
        let mut used_lower: HashSet<String> = disk_files.keys().cloned().collect();
        for e in g.index.entries.values() {
            used_lower.insert(e.filename.to_lowercase());
        }

        let keys2: Vec<String> = g.index.entries.keys().cloned().collect();
        for key in keys2 {
            let (hash, quality, ext, name, artist, cur_fname) = {
                let e = &g.index.entries[&key];
                (
                    e.hash.clone(),
                    e.quality.clone(),
                    e.ext.clone(),
                    e.name.clone(),
                    e.artist.clone(),
                    e.filename.clone(),
                )
            };
            let cur_lower = cur_fname.to_lowercase();
            let target = Self::build_human_filename_with_set(
                &hash,
                &quality,
                &ext,
                &name,
                &artist,
                Some(&cur_lower),
                &used_lower,
                None,
            );
            if cur_fname != target {
                let target_lower = target.to_lowercase();
                if !disk_files.contains_key(&target_lower) {
                    let old_p = dir.join(&cur_fname);
                    let new_p = dir.join(&target);
                    if fs::rename(&old_p, &new_p).is_ok() {
                        used_lower.remove(&cur_lower);
                        used_lower.insert(target_lower.clone());
                        if let Some(info) = disk_files.remove(&cur_lower) {
                            disk_files.insert(target_lower, (target.clone(), info.1));
                        }
                        if let Some(e) = g.index.entries.get_mut(&key) {
                            let (cn, ca) = Self::clean_title(&e.name, &e.artist);
                            e.name = cn;
                            e.artist = ca;
                            e.filename = target.clone();
                            changed = true;
                            self.store
                                .log("INFO", "cache", &format!("缓存文件名已规范化: {target}"));
                        }
                    }
                }
            }
        }

        Self::rebuild_hashes(&mut g);
        if changed {
            self.save_index_locked(&g.index);
        }
        self.enforce_limit_locked(&mut g, 0);
    }

    fn rebuild_hashes(g: &mut CacheInner) {
        g.hashes = g
            .index
            .entries
            .values()
            .map(|e| e.hash.to_ascii_uppercase())
            .collect();
    }

    fn save_index_locked(&self, idx: &CacheIndexFile) {
        let p = self.index_file();
        let tmp = p.with_extension("json.tmp");
        let res = if idx.entries.len() > 20 {
            serde_json::to_string(idx)
        } else {
            serde_json::to_string_pretty(idx)
        };
        if let Ok(json) = res {
            if fs::write(&tmp, json.as_bytes()).is_ok() {
                for attempt in 0..3 {
                    if fs::rename(&tmp, &p).is_ok() {
                        return;
                    }
                    if attempt < 2 {
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                }
                let _ = fs::remove_file(&tmp);
            }
        }
    }

    pub fn has_cached_hash_fast(&self, hash: &str) -> bool {
        if hash.is_empty() {
            return false;
        }
        let g = self.inner.lock().unwrap();
        g.hashes.contains(hash) || g.hashes.contains(&hash.trim().to_ascii_uppercase())
    }

    pub fn saved_traffic_bytes(&self) -> u64 {
        let g = self.inner.lock().unwrap();
        g.index.saved_traffic_bytes
    }

    #[cfg(test)]
    pub fn has_cached_hash(&self, hash: &str) -> bool {
        self.has_cached_hash_fast(hash)
    }

    /// 零分配快速读取缓存总大小与曲数（供侧边栏高频刷新）
    pub fn total_bytes_and_count(&self) -> (u64, usize) {
        let g = self.inner.lock().unwrap();
        let total: u64 = g.index.entries.values().map(|e| e.size).sum();
        (total, g.index.entries.len())
    }

    /// 轻量化获取缓存 hash 集合与容量统计（不克隆/排序全部 CacheEntry）
    pub fn snapshot_hashes_and_totals(&self) -> (HashSet<String>, u64, u64) {
        let g = self.inner.lock().unwrap();
        let total: u64 = g.index.entries.values().map(|e| e.size).sum();
        (g.hashes.clone(), total, self.max_bytes())
    }

    #[allow(dead_code)]
    pub fn get_cached_path(&self, key: &str) -> Option<PathBuf> {
        let dir = self.cache_dir();
        let g = self.inner.lock().unwrap();
        let e = g.index.entries.get(key)?;
        let p = dir.join(&e.filename);
        if p.exists() { Some(p) } else { None }
    }

    pub fn find_cached(&self, hash: &str, preferred_quality: &str) -> Option<(CacheEntry, PathBuf)> {
        let h = hash.trim().to_ascii_uppercase();
        if h.is_empty() {
            return None;
        }
        let order = if preferred_quality == "320" {
            ["320", "128"]
        } else {
            ["128", "320"]
        };
        let dir = self.cache_dir();
        let mut g = self.inner.lock().unwrap();
        for q in order {
            let key = format!("{h}_{q}");
            if let Some(e) = g.index.entries.get(&key).cloned() {
                let p = dir.join(&e.filename);
                if p.exists() {
                    return Some((e, p));
                }
                g.index.entries.remove(&key);
                Self::rebuild_hashes(&mut g);
                self.save_index_locked(&g.index);
            }
        }
        None
    }

    pub fn set_active_key(&self, key: Option<&str>) {
        let mut g = self.inner.lock().unwrap();
        g.playing_key = key.filter(|k| !k.is_empty()).map(|k| k.to_string());
    }

    pub fn is_downloading_hash(&self, hash: &str, quality: &str) -> bool {
        let key = Self::make_key(hash, quality);
        let g = self.inner.lock().unwrap();
        g.downloading_keys.contains(&key)
    }

    pub fn mark_accessed(&self, key: &str, playlist_key: &str, count_saving: bool) {
        let mut g = self.inner.lock().unwrap();
        let mut added_size = 0u64;
        if let Some(e) = g.index.entries.get_mut(key) {
            e.last_accessed = unix_millis();
            if !playlist_key.is_empty() && !e.playlist_keys.iter().any(|k| k == playlist_key) {
                e.playlist_keys.push(playlist_key.to_string());
            }
            if count_saving {
                e.hits += 1;
                added_size = e.size;
            }
        }
        if added_size > 0 {
            g.index.saved_traffic_bytes = g.index.saved_traffic_bytes.saturating_add(added_size);
        }
        self.save_index_locked(&g.index);
    }

    pub fn max_bytes(&self) -> u64 {
        self.store.state_snapshot().settings.max_cache_mb.max(20) * 1024 * 1024
    }

    pub fn enforce_limit(&self, incoming_bytes: u64) -> usize {
        let mut g = self.inner.lock().unwrap();
        self.enforce_limit_locked(&mut g, incoming_bytes)
    }

    fn enforce_limit_locked(&self, g: &mut CacheInner, incoming_bytes: u64) -> usize {
        let max_b = self.max_bytes();
        let mut total: u64 = g.index.entries.values().map(|e| e.size).sum();
        if total + incoming_bytes <= max_b {
            return 0;
        }

        let dir = self.cache_dir();
        let mut victims: Vec<(String, String, u64, u64)> = g
            .index
            .entries
            .values()
            .filter(|e| !g.is_protected(&e.key))
            .map(|e| (e.key.clone(), e.filename.clone(), e.size, e.last_accessed))
            .collect();
        victims.sort_by_key(|x| x.3);

        let mut removed = 0usize;
        for (key, fname, sz, _) in victims {
            if total + incoming_bytes <= max_b {
                break;
            }
            let _ = fs::remove_file(dir.join(&fname));
            total = total.saturating_sub(sz);
            g.index.entries.remove(&key);
            removed += 1;
        }
        if removed > 0 {
            Self::rebuild_hashes(g);
            self.save_index_locked(&g.index);
            self.store.log(
                "INFO",
                "cache",
                &format!("触发全局共用上限 LRU 淘汰，清理 {removed} 首最久未听歌曲"),
            );
        }
        removed
    }

    /// 跨歌单全局去重下载并落盘至「歌手名 - 歌名.mp3」
    pub fn download_to_cache<F>(
        &self,
        track: &TrackInfo,
        quality: &str,
        urls: &[String],
        ext: &str,
        playlist_key: &str,
        cancel: &AtomicBool,
        mut on_progress: F,
    ) -> Result<(CacheEntry, PathBuf), String>
    where
        F: FnMut(u8),
    {
        if let Some((entry, path)) = self.find_cached(&track.hash, quality) {
            self.mark_accessed(&entry.key, playlist_key, false);
            return Ok((entry, path));
        }

        let dir = self.cache_dir();
        let key = Self::make_key(&track.hash, quality);
        let mut acquired = false;
        for _ in 0..40 {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("已取消".into());
            }
            if let Some((entry, path)) = self.find_cached(&track.hash, quality) {
                self.mark_accessed(&entry.key, playlist_key, false);
                return Ok((entry, path));
            }
            {
                let mut g = self.inner.lock().unwrap();
                if g.downloading_keys.insert(key.clone()) {
                    acquired = true;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        if !acquired {
            if let Some((entry, path)) = self.find_cached(&track.hash, quality) {
                self.mark_accessed(&entry.key, playlist_key, false);
                return Ok((entry, path));
            }
            return Err("该歌曲正在后台缓存中".into());
        }
        struct DlGuard<'a> {
            cache: &'a AudioCache,
            key: String,
        }
        impl Drop for DlGuard<'_> {
            fn drop(&mut self) {
                if let Ok(mut g) = self.cache.inner.lock() {
                    g.downloading_keys.remove(&self.key);
                }
            }
        }
        let _dl_guard = DlGuard {
            cache: self,
            key: key.clone(),
        };

        let tmp_path = dir.join(format!("{key}_{}.tmp", unix_millis()));
        let max_b = self.max_bytes();

        let mut last_err = "无可用音频地址".to_string();
        let mut ok_size = 0u64;
        for u in urls {
            match download_to_file(u, &tmp_path, max_b, cancel, &mut on_progress) {
                Ok(sz) if sz >= 16384 => {
                    ok_size = sz;
                    break;
                }
                Ok(_) => {
                    last_err = "音频文件过小或无效".into();
                    let _ = fs::remove_file(&tmp_path);
                }
                Err(e) => {
                    last_err = e;
                    let _ = fs::remove_file(&tmp_path);
                    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                        return Err(last_err);
                    }
                }
            }
        }
        if ok_size == 0 {
            let _ = fs::remove_file(&tmp_path);
            return Err(last_err);
        }

        let mut g = self.inner.lock().unwrap();
        self.enforce_limit_locked(&mut g, ok_size);

        let prev = g.index.entries.get(&key).cloned();
        let (cn, ca) = Self::clean_title(&track.name, &track.artist);
        let used_lower: HashSet<String> = g
            .index
            .entries
            .iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case(&key))
            .map(|(_, e)| e.filename.to_lowercase())
            .collect();
        let self_lower = prev.as_ref().map(|p| p.filename.to_lowercase());
        let filename = Self::build_human_filename_with_set(
            &track.hash,
            if quality == "320" { "320" } else { "128" },
            ext,
            &cn,
            &ca,
            self_lower.as_deref(),
            &used_lower,
            Some(&dir),
        );
        let final_path = dir.join(&filename);
        if let Some(ref p) = prev {
            if p.filename != filename {
                let _ = fs::remove_file(dir.join(&p.filename));
            }
        }
        let _ = fs::remove_file(&final_path);
        if let Err(e) = fs::rename(&tmp_path, &final_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("提交缓存文件失败: {e}"));
        }

        let mut pl_keys: Vec<String> = prev
            .as_ref()
            .map(|p| p.playlist_keys.clone())
            .unwrap_or_default();
        if !playlist_key.is_empty() && !pl_keys.iter().any(|k| k == playlist_key) {
            pl_keys.push(playlist_key.to_string());
        }
        let now = unix_millis();
        let entry = CacheEntry {
            key: key.clone(),
            hash: track.hash.trim().to_ascii_uppercase(),
            quality: if quality == "320" { "320" } else { "128" }.to_string(),
            filename: filename.clone(),
            ext: if ext.is_empty() { "mp3" } else { ext }.to_string(),
            mime: "audio/mpeg".to_string(),
            size: ok_size,
            name: cn,
            artist: ca,
            album: track.album.clone(),
            duration: track.duration,
            playlist_keys: pl_keys,
            created_at: prev.as_ref().map(|p| p.created_at).unwrap_or(now),
            last_accessed: now,
            hits: prev.as_ref().map(|p| p.hits).unwrap_or(0),
        };
        g.index.entries.insert(key.clone(), entry.clone());
        Self::rebuild_hashes(&mut g);
        self.save_index_locked(&g.index);
        self.store.log(
            "INFO",
            "cache",
            &format!("缓存落盘成功: {filename} ({} KB)", ok_size / 1024),
        );
        Ok((entry, final_path))
    }

    pub fn delete_entry(&self, key: &str) -> bool {
        let dir = self.cache_dir();
        let mut g = self.inner.lock().unwrap();
        if let Some(e) = g.index.entries.remove(key) {
            let _ = fs::remove_file(dir.join(&e.filename));
            Self::rebuild_hashes(&mut g);
            self.save_index_locked(&g.index);
            return true;
        }
        false
    }

    pub fn clear_playlist(&self, playlist_key: &str) -> usize {
        let dir = self.cache_dir();
        let mut g = self.inner.lock().unwrap();
        let mut removed = 0usize;
        let keys: Vec<String> = g.index.entries.keys().cloned().collect();
        for key in keys {
            let has_pl = g.index.entries[&key]
                .playlist_keys
                .iter()
                .any(|k| k == playlist_key);
            if !has_pl {
                continue;
            }
            if g.index.entries[&key].playlist_keys.len() <= 1 {
                if !g.is_protected(&key) {
                    if let Some(e) = g.index.entries.remove(&key) {
                        let _ = fs::remove_file(dir.join(&e.filename));
                        removed += 1;
                    }
                }
            } else if let Some(e) = g.index.entries.get_mut(&key) {
                // 多歌单共享同一首缓存歌曲时仅解除关联，绝不误删共享文件
                e.playlist_keys.retain(|k| k != playlist_key);
            }
        }
        Self::rebuild_hashes(&mut g);
        self.save_index_locked(&g.index);
        removed
    }

    pub fn clear_all(&self) -> usize {
        let dir = self.cache_dir();
        let lyr = self.lyrics_dir();
        let mut g = self.inner.lock().unwrap();
        let keys: Vec<String> = g.index.entries.keys().cloned().collect();
        let mut removed = 0usize;
        for key in keys {
            if g.is_protected(&key) {
                continue;
            }
            if let Some(e) = g.index.entries.remove(&key) {
                let _ = fs::remove_file(dir.join(&e.filename));
                removed += 1;
            }
        }
        if let Ok(rd) = fs::read_dir(&lyr) {
            for ent in rd.flatten() {
                let _ = fs::remove_file(ent.path());
            }
        }
        Self::rebuild_hashes(&mut g);
        self.save_index_locked(&g.index);
        removed
    }

    #[allow(dead_code)]
    pub fn get_cached_lyrics(&self, hash: &str) -> Option<String> {
        let p = self
            .lyrics_dir()
            .join(format!("{}.lrc", hash.trim().to_ascii_uppercase()));
        fs::read_to_string(p).ok()
    }

    #[allow(dead_code)]
    pub fn save_cached_lyrics(&self, hash: &str, lrc: &str) {
        if lrc.is_empty() {
            return;
        }
        let p = self
            .lyrics_dir()
            .join(format!("{}.lrc", hash.trim().to_ascii_uppercase()));
        let _ = fs::write(p, lrc.as_bytes());
    }

    pub fn summary(&self) -> CacheSummary {
        let g = self.inner.lock().unwrap();
        let mut entries: Vec<CacheEntry> = g.index.entries.values().cloned().collect();
        entries.sort_by(|a, b| b.last_accessed.cmp(&a.last_accessed));
        let total_bytes: u64 = entries.iter().map(|e| e.size).sum();
        CacheSummary {
            total_bytes,
            max_bytes: self.max_bytes(),
            saved_traffic_bytes: g.index.saved_traffic_bytes,
            entries,
        }
    }
}

fn strip_sep(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '、' | ',' | '&' | '/' | ' '))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cache_reload_and_shared_playlist_clear() {
        let tmp = std::env::temp_dir().join(format!("kulite_cache_test_{}", unix_millis()));
        let _ = fs::remove_dir_all(&tmp);
        let store = Arc::new(DataStore::new(&tmp));
        let cdir = store.data_dir.join("cache");
        let _ = fs::create_dir_all(&cdir);

        // 写入 2 首歌曲与一个残留 .tmp
        fs::write(cdir.join("OLDHASH1_128.mp3"), vec![1u8; 2048]).unwrap();
        fs::write(cdir.join("SingerB - SongB.mp3"), vec![2u8; 4096]).unwrap();
        fs::write(cdir.join("orphan.tmp"), b"stale").unwrap();

        let mut idx = CacheIndexFile::default();
        idx.entries.insert(
            "H1_128".into(),
            CacheEntry {
                key: "H1_128".into(),
                hash: "H1".into(),
                quality: "128".into(),
                filename: "OLDHASH1_128.mp3".into(),
                ext: "mp3".into(),
                size: 100,
                name: "SongA".into(),
                artist: "SingerA".into(),
                playlist_keys: vec!["pl:1".into(), "pl:2".into()],
                last_accessed: 100,
                ..Default::default()
            },
        );
        idx.entries.insert(
            "H2_128".into(),
            CacheEntry {
                key: "H2_128".into(),
                hash: "H2".into(),
                quality: "128".into(),
                filename: "SingerB - SongB.mp3".into(),
                ext: "mp3".into(),
                size: 4096,
                name: "SongB".into(),
                artist: "SingerB".into(),
                playlist_keys: vec!["pl:1".into()],
                last_accessed: 200,
                ..Default::default()
            },
        );
        fs::write(cdir.join("index.json"), serde_json::to_string(&idx).unwrap()).unwrap();

        let cache = AudioCache::new(Arc::clone(&store));
        assert!(!cdir.join("orphan.tmp").exists(), "stale .tmp must be cleaned");
        assert!(cdir.join("SingerA - SongA.mp3").exists(), "legacy filename migrated");
        assert_eq!(cache.total_bytes_and_count(), (2048 + 4096, 2));

        // 清理 pl:1：仅属于 pl:1 的 SongB 被删，与 pl:2 共享的 SongA 保留
        let removed = cache.clear_playlist("pl:1");
        assert_eq!(removed, 1);
        assert!(cache.has_cached_hash("H1"));
        assert!(!cache.has_cached_hash("H2"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
