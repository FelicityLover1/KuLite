//! 双进程极简 IPC 通信层（零外部依赖，纯 Win32 Named Pipe + 长度前缀 JSON 帧）
//! - `\\.\pipe\KuLite_Cmd_v1`：UI -> Daemon 单向命令管道（同步阻塞读，零忙等）
//! - `\\.\pipe\KuLite_Evt_v1`：Daemon -> UI 单向事件管道（Overlapped 异步写 + 超时防阻塞）

use std::collections::VecDeque;
use std::os::windows::process::CommandExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE,
    HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_OVERLAPPED, FILE_SHARE_MODE, OPEN_EXISTING,
    PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, OpenMutexW, WaitForSingleObject, SYNCHRONIZATION_ACCESS_RIGHTS,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsIconic, IsWindowVisible, PostMessageW, SetForegroundWindow, ShowWindow,
    SW_RESTORE, SW_SHOW, WM_APP,
};

use crate::models::{CacheEntry, PlaylistRef, TrackInfo};
use crate::ui::theme::wide;

pub const DAEMON_MUTEX_NAME: &str = "Local\\KuLite_Daemon_v1";
pub const UI_MUTEX_NAME: &str = "Local\\KuLite_UI_SingleInstance_v1";
pub const UI_WND_CLASS: &str = "KuLiteNativeMainWindow";
pub const PIPE_CMD_NAME: &str = r"\\.\pipe\KuLite_Cmd_v1";
pub const PIPE_EVT_NAME: &str = r"\\.\pipe\KuLite_Evt_v1";

pub const WM_APP_IPC_CMD: u32 = WM_APP + 140;
pub const WM_APP_IPC_UI_CONNECTED: u32 = WM_APP + 141;
pub const WM_APP_IPC_UI_DISCONNECTED: u32 = WM_APP + 142;
pub const WM_APP_IPC_EVENT: u32 = WM_APP + 143;

const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const PIPE_BUF_SIZE: u32 = 64 * 1024;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DaemonSnapshot {
    pub current_track: Option<TrackInfo>,
    pub source_type: String,
    pub source_key: String,
    pub playlist_meta: Option<PlaylistRef>,
    pub play_mode: String,
    pub playing: bool,
    pub pos_sec: f64,
    pub dur_sec: f64,
    pub volume: f64,
    pub status_badge: String,
    pub status_color_kind: u8,
    pub loading_hash: String,
    pub radio_channel: String,
    pub radio_pool: i32,
    pub radio_queue: Vec<TrackInfo>,
    pub radio_loading: bool,
    pub cached_hashes: Vec<String>,
    pub cache_total_bytes: u64,
    pub cache_max_bytes: u64,
    pub cache_saved_bytes: u64,
    pub cache_count: usize,
    pub daemon_private_mb: f64,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum IpcCmd {
    GetSnapshot,
    PlayQueue {
        queue: Vec<TrackInfo>,
        index: usize,
        source_type: String,
        source_key: String,
        playlist_meta: Option<PlaylistRef>,
    },
    AppendPlaylistTracks {
        playlist_key: String,
        tracks: Vec<TrackInfo>,
    },
    TogglePlayPause,
    PlayNext,
    PlayPrev,
    SeekSecs(f64),
    SetVolume(f64),
    CyclePlayMode,
    StartOrToggleRadio,
    SetRadioChannel {
        channel: String,
        auto_play: bool,
    },
    PullRadio {
        action: String,
        replace: bool,
        auto_play: bool,
    },
    DislikeRadioCurrent,
    RadioLikeFeedback {
        track: TrackInfo,
    },
    GetCacheSummary,
    ManualCacheTrack {
        track: TrackInfo,
        playlist_key: String,
    },
    DeleteCacheEntry {
        key: String,
    },
    ClearPlaylistCache {
        playlist_key: String,
    },
    ClearAllCache,
    EnforceCacheLimit,
    RemoveHistory {
        hash: String,
    },
    ClearHistory,
    ReloadState {
        account_changed: bool,
    },
    ClaimDailyVip {
        force: bool,
    },
    RefreshVip,
    ExitApp,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum IpcEvent {
    Snapshot(Box<DaemonSnapshot>),
    Tick {
        pos_sec: f64,
        dur_sec: f64,
        playing: bool,
        volume: f64,
        status_badge: String,
        status_color_kind: u8,
        loading_hash: String,
        daemon_private_mb: f64,
    },
    CacheUpdated {
        hashes: Vec<String>,
        total_bytes: u64,
        max_bytes: u64,
        saved_bytes: u64,
        count: usize,
    },
    CacheSummary {
        total_bytes: u64,
        max_bytes: u64,
        saved_traffic_bytes: u64,
        entries: Vec<CacheEntry>,
        daemon_private_mb: f64,
    },
    HistoryUpdated,
    Toast(String),
    StateReloaded {
        session_alive: Option<bool>,
    },
    Shutdown,
}

struct OwnedHandle(HANDLE);
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0 .0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = HANDLE::default();
        }
    }
}

fn read_exact_handle(h: HANDLE, dst: &mut [u8]) -> bool {
    let mut done = 0usize;
    while done < dst.len() {
        let mut n = 0u32;
        let ok = unsafe { ReadFile(h, Some(&mut dst[done..]), Some(&mut n), None) };
        if ok.is_err() || n == 0 {
            return false;
        }
        done += n as usize;
    }
    true
}

fn write_all_sync(h: HANDLE, data: &[u8]) -> bool {
    let mut done = 0usize;
    while done < data.len() {
        let mut n = 0u32;
        let ok = unsafe { WriteFile(h, Some(&data[done..]), Some(&mut n), None) };
        if ok.is_err() || n == 0 {
            return false;
        }
        done += n as usize;
    }
    true
}

fn write_all_overlapped(h: HANDLE, ev: HANDLE, data: &[u8], timeout_ms: u32) -> bool {
    let mut done = 0usize;
    while done < data.len() {
        let mut ov = OVERLAPPED::default();
        ov.hEvent = ev;
        let mut written = 0u32;
        let res = unsafe { WriteFile(h, Some(&data[done..]), Some(&mut written), Some(&mut ov)) };
        match res {
            Ok(()) => {
                if written == 0 {
                    return false;
                }
                done += written as usize;
            }
            Err(_) => {
                let err = unsafe { GetLastError() };
                if err != ERROR_IO_PENDING {
                    return false;
                }
                let wait = unsafe { WaitForSingleObject(ev, timeout_ms) };
                if wait != WAIT_OBJECT_0 {
                    unsafe {
                        let _ = CancelIoEx(h, Some(&ov));
                        let _ = GetOverlappedResult(h, &ov, &mut written, true);
                    }
                    return false;
                }
                let mut got = 0u32;
                if unsafe { GetOverlappedResult(h, &ov, &mut got, false) }.is_err() || got == 0 {
                    return false;
                }
                done += got as usize;
            }
        }
    }
    true
}

fn read_framed_json<T: for<'de> Deserialize<'de>>(h: HANDLE) -> Option<T> {
    let mut len_buf = [0u8; 4];
    if !read_exact_handle(h, &mut len_buf) {
        return None;
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return None;
    }
    let mut payload = vec![0u8; len];
    if !read_exact_handle(h, &mut payload) {
        return None;
    }
    serde_json::from_slice(&payload).ok()
}

fn encode_framed_json<T: Serialize>(msg: &T) -> Option<Vec<u8>> {
    let json = serde_json::to_vec(msg).ok()?;
    if json.len() > MAX_FRAME_BYTES {
        return None;
    }
    let mut frame = Vec::with_capacity(4 + json.len());
    frame.extend_from_slice(&(json.len() as u32).to_le_bytes());
    frame.extend_from_slice(&json);
    Some(frame)
}

struct OverlappedPipeWriter {
    pipe: OwnedHandle,
    event: OwnedHandle,
}

impl OverlappedPipeWriter {
    fn write_frame(&self, frame: &[u8]) -> bool {
        write_all_overlapped(self.pipe.0, self.event.0, frame, 250)
    }
}

/// Daemon 侧单线程 IPC 服务端（常驻仅 1 条 128KB 栈休眠线程）
pub struct IpcServer {
    cmds: Arc<Mutex<VecDeque<IpcCmd>>>,
    evt_writer: Arc<Mutex<Option<OverlappedPipeWriter>>>,
    ui_connected: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
}

impl IpcServer {
    pub fn start(daemon_hwnd: HWND) -> Self {
        let cmds = Arc::new(Mutex::new(VecDeque::new()));
        let evt_writer = Arc::new(Mutex::new(None));
        let ui_connected = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(AtomicBool::new(false));

        let hwnd_raw = daemon_hwnd.0 as usize;
        let cmds_bg = Arc::clone(&cmds);
        let evt_bg = Arc::clone(&evt_writer);
        let conn_bg = Arc::clone(&ui_connected);
        let shut_bg = Arc::clone(&shutdown);

        let _ = std::thread::Builder::new()
            .name("kulite-ipc-srv".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                ipc_server_loop(hwnd_raw, cmds_bg, evt_bg, conn_bg, shut_bg);
            });

        Self {
            cmds,
            evt_writer,
            ui_connected,
            shutdown,
        }
    }

    pub fn is_ui_connected(&self) -> bool {
        self.ui_connected.load(Ordering::Relaxed)
    }

    pub fn drain_cmds(&self) -> Vec<IpcCmd> {
        self.cmds
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn send_event(&self, ev: &IpcEvent) -> bool {
        if !self.ui_connected.load(Ordering::Relaxed) {
            return false;
        }
        let Some(frame) = encode_framed_json(ev) else {
            return false;
        };
        let Ok(mut guard) = self.evt_writer.lock() else {
            return false;
        };
        let Some(ref writer) = *guard else {
            return false;
        };
        if !writer.write_frame(&frame) {
            *guard = None;
            self.ui_connected.store(false, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn shutdown_all(&self) {
        let _ = self.send_event(&IpcEvent::Shutdown);
        self.shutdown.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.evt_writer.lock() {
            *g = None;
        }
        self.ui_connected.store(false, Ordering::SeqCst);
    }
}

fn connect_named_pipe(h: HANDLE) -> bool {
    unsafe {
        if ConnectNamedPipe(h, None).is_ok() {
            true
        } else {
            GetLastError() == ERROR_PIPE_CONNECTED
        }
    }
}

fn ipc_server_loop(
    daemon_hwnd_raw: usize,
    cmds: Arc<Mutex<VecDeque<IpcCmd>>>,
    evt_writer: Arc<Mutex<Option<OverlappedPipeWriter>>>,
    ui_connected: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
) {
    let w_cmd = wide(PIPE_CMD_NAME);
    let w_evt = wide(PIPE_EVT_NAME);

    while !shutdown.load(Ordering::Relaxed) {
        let h_cmd = unsafe {
            CreateNamedPipeW(
                PCWSTR(w_cmd.as_ptr()),
                PIPE_ACCESS_INBOUND,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                2,
                PIPE_BUF_SIZE,
                PIPE_BUF_SIZE,
                0,
                None,
            )
        };
        let h_evt = unsafe {
            CreateNamedPipeW(
                PCWSTR(w_evt.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(PIPE_ACCESS_OUTBOUND.0 | FILE_FLAG_OVERLAPPED.0),
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                2,
                PIPE_BUF_SIZE,
                PIPE_BUF_SIZE,
                0,
                None,
            )
        };
        if h_cmd.is_invalid() || h_evt.is_invalid() {
            if !h_cmd.is_invalid() {
                unsafe { let _ = CloseHandle(h_cmd); }
            }
            if !h_evt.is_invalid() {
                unsafe { let _ = CloseHandle(h_evt); }
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        }

        let cmd_pipe = OwnedHandle(h_cmd);

        // 等待 UI 接入命令管道（0% CPU 阻塞）
        if !connect_named_pipe(cmd_pipe.0) {
            unsafe { let _ = CloseHandle(h_evt); }
            continue;
        }
        if shutdown.load(Ordering::Relaxed) {
            unsafe { let _ = CloseHandle(h_evt); }
            break;
        }

        // 等待 UI 接入事件管道（Overlapped ConnectNamedPipe 带超时，防半开挂死）
        let Ok(ov_ev) = (unsafe { CreateEventW(None, true, false, None) }) else {
            unsafe { let _ = CloseHandle(h_evt); }
            continue;
        };
        let mut ov = OVERLAPPED::default();
        ov.hEvent = ov_ev;
        let evt_ok = unsafe {
            match ConnectNamedPipe(h_evt, Some(&mut ov)) {
                Ok(()) => true,
                Err(_) => {
                    let e = GetLastError();
                    if e == ERROR_PIPE_CONNECTED {
                        true
                    } else if e == ERROR_IO_PENDING {
                        WaitForSingleObject(ov_ev, 3000) == WAIT_OBJECT_0
                    } else {
                        false
                    }
                }
            }
        };
        if !evt_ok {
            unsafe {
                let _ = CancelIoEx(h_evt, Some(&ov));
                let _ = CloseHandle(ov_ev);
                let _ = CloseHandle(h_evt);
            }
            continue;
        }

        let Ok(write_ev) = (unsafe { CreateEventW(None, false, false, None) }) else {
            unsafe {
                let _ = CloseHandle(ov_ev);
                let _ = CloseHandle(h_evt);
            }
            continue;
        };
        unsafe {
            let _ = CloseHandle(ov_ev);
        }

        if let Ok(mut g) = evt_writer.lock() {
            *g = Some(OverlappedPipeWriter {
                pipe: OwnedHandle(h_evt),
                event: OwnedHandle(write_ev),
            });
        }
        ui_connected.store(true, Ordering::SeqCst);
        unsafe {
            let _ = PostMessageW(
                HWND(daemon_hwnd_raw as *mut _),
                WM_APP_IPC_UI_CONNECTED,
                WPARAM(0),
                LPARAM(0),
            );
        }

        // 持续读取来自 UI 的命令帧，直到 UI 关闭（释放全部界面内存）
        while !shutdown.load(Ordering::Relaxed) {
            match read_framed_json::<IpcCmd>(cmd_pipe.0) {
                Some(cmd) => {
                    if let Ok(mut q) = cmds.lock() {
                        q.push_back(cmd);
                    }
                    unsafe {
                        let _ = PostMessageW(
                            HWND(daemon_hwnd_raw as *mut _),
                            WM_APP_IPC_CMD,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
                None => break,
            }
        }

        // UI 已断开：释放写端并通知 Daemon 切回极致省内存后台态
        ui_connected.store(false, Ordering::SeqCst);
        if let Ok(mut g) = evt_writer.lock() {
            *g = None;
        }
        unsafe {
            let _ = DisconnectNamedPipe(cmd_pipe.0);
            let _ = PostMessageW(
                HWND(daemon_hwnd_raw as *mut _),
                WM_APP_IPC_UI_DISCONNECTED,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// UI 侧 IPC 客户端
pub struct IpcClient {
    cmd_pipe: Mutex<Option<OwnedHandle>>,
    events: Arc<Mutex<VecDeque<IpcEvent>>>,
}

impl IpcClient {
    /// 连接后台内核并同步等待首帧 `DaemonSnapshot`（本地 Named Pipe 通常 < 2ms，超时 250ms 兜底），
    /// 确保 UI 主窗口在首次显示之前就已具备完整播放态与歌单信息，消除打开时的组件二次渲染闪烁
    pub fn connect_with_snapshot(ui_hwnd: HWND) -> Result<(Self, Option<DaemonSnapshot>), String> {
        let w_cmd = wide(PIPE_CMD_NAME);
        let w_evt = wide(PIPE_EVT_NAME);

        let mut h_cmd = HANDLE::default();
        for _ in 0..80 {
            let r = unsafe {
                CreateFileW(
                    PCWSTR(w_cmd.as_ptr()),
                    GENERIC_WRITE.0,
                    FILE_SHARE_MODE(0),
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            };
            if let Ok(h) = r {
                if !h.is_invalid() {
                    h_cmd = h;
                    break;
                }
            }
            unsafe {
                let _ = WaitNamedPipeW(PCWSTR(w_cmd.as_ptr()), 40);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        if h_cmd.is_invalid() || h_cmd.0.is_null() {
            return Err("无法连接 KuLite 后台播放内核（命令管道超时）".into());
        }
        let cmd_owned = OwnedHandle(h_cmd);

        let mut h_evt = HANDLE::default();
        for _ in 0..80 {
            let r = unsafe {
                CreateFileW(
                    PCWSTR(w_evt.as_ptr()),
                    GENERIC_READ.0,
                    FILE_SHARE_MODE(0),
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            };
            if let Ok(h) = r {
                if !h.is_invalid() {
                    h_evt = h;
                    break;
                }
            }
            unsafe {
                let _ = WaitNamedPipeW(PCWSTR(w_evt.as_ptr()), 40);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        if h_evt.is_invalid() || h_evt.0.is_null() {
            return Err("无法连接 KuLite 后台播放内核（事件管道超时）".into());
        }
        let evt_owned = OwnedHandle(h_evt);

        let events = Arc::new(Mutex::new(VecDeque::new()));
        let evs_bg = Arc::clone(&events);
        let hwnd_raw = ui_hwnd.0 as usize;
        let (snap_tx, snap_rx) = std::sync::mpsc::sync_channel::<DaemonSnapshot>(1);

        let _ = std::thread::Builder::new()
            .name("kulite-ipc-cli".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let evt_owned = evt_owned;
                let mut init_tx = Some(snap_tx);
                loop {
                    match read_framed_json::<IpcEvent>(evt_owned.0) {
                        Some(IpcEvent::Snapshot(snap)) if init_tx.is_some() => {
                            if let Some(tx) = init_tx.take() {
                                match tx.send(*snap) {
                                    Ok(()) => continue,
                                    Err(std::sync::mpsc::SendError(unsent)) => {
                                        if let Ok(mut q) = evs_bg.lock() {
                                            q.push_back(IpcEvent::Snapshot(Box::new(unsent)));
                                        }
                                        unsafe {
                                            let _ = PostMessageW(
                                                HWND(hwnd_raw as *mut _),
                                                WM_APP_IPC_EVENT,
                                                WPARAM(0),
                                                LPARAM(0),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        Some(ev) => {
                            let is_shut = matches!(ev, IpcEvent::Shutdown);
                            if let Ok(mut q) = evs_bg.lock() {
                                q.push_back(ev);
                            }
                            unsafe {
                                let _ = PostMessageW(
                                    HWND(hwnd_raw as *mut _),
                                    WM_APP_IPC_EVENT,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                            if is_shut {
                                break;
                            }
                        }
                        None => {
                            init_tx.take();
                            if let Ok(mut q) = evs_bg.lock() {
                                q.push_back(IpcEvent::Shutdown);
                            }
                            unsafe {
                                let _ = PostMessageW(
                                    HWND(hwnd_raw as *mut _),
                                    WM_APP_IPC_EVENT,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                            break;
                        }
                    }
                }
            });

        // Daemon 会在双管道接入后立即推送首帧 Snapshot（通常 1~2ms）
        let init_snap = snap_rx
            .recv_timeout(std::time::Duration::from_millis(250))
            .ok();

        Ok((
            Self {
                cmd_pipe: Mutex::new(Some(cmd_owned)),
                events,
            },
            init_snap,
        ))
    }

    pub fn send(&self, cmd: &IpcCmd) -> bool {
        let Some(frame) = encode_framed_json(cmd) else {
            return false;
        };
        let Ok(mut guard) = self.cmd_pipe.lock() else {
            return false;
        };
        let Some(ref h) = *guard else {
            return false;
        };
        if !write_all_sync(h.0, &frame) {
            *guard = None;
            return false;
        }
        unsafe {
            let _ = FlushFileBuffers(h.0);
        }
        true
    }

    pub fn drain_events(&self) -> Vec<IpcEvent> {
        self.events
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }
}

/// 检测后台内核是否已在运行
pub fn is_daemon_running() -> bool {
    let w = wide(DAEMON_MUTEX_NAME);
    unsafe {
        if let Ok(h) = OpenMutexW(SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000), false, PCWSTR(w.as_ptr())) {
            if !h.is_invalid() {
                let _ = CloseHandle(h);
                return true;
            }
        }
    }
    false
}

/// 检测 UI 进程是否正在启动或已运行（防托盘快速双击重复拉起）
fn is_ui_instance_active() -> bool {
    let w = wide(UI_MUTEX_NAME);
    unsafe {
        if let Ok(h) = OpenMutexW(SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000), false, PCWSTR(w.as_ptr())) {
            if !h.is_invalid() {
                let _ = CloseHandle(h);
                return true;
            }
        }
    }
    false
}

/// 若 UI 主窗口已存在则直接唤醒前置（若正处于首帧隐身初始化阶段则不抢先显示，等待其原子呈现）
pub fn focus_existing_ui() -> bool {
    let cls = wide(UI_WND_CLASS);
    unsafe {
        if let Ok(existing) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) {
            if !existing.0.is_null() {
                if IsIconic(existing).as_bool() {
                    let _ = ShowWindow(existing, SW_RESTORE);
                    let _ = SetForegroundWindow(existing);
                } else if IsWindowVisible(existing).as_bool() {
                    let _ = ShowWindow(existing, SW_SHOW);
                    let _ = SetForegroundWindow(existing);
                }
                return true;
            }
        }
    }
    false
}

/// 启动后台独立内核进程并等待 Named Pipe 就绪
pub fn ensure_daemon_running() -> Result<(), String> {
    if !is_daemon_running() {
        let exe = std::env::current_exe().map_err(|e| format!("无法获取程序路径: {e}"))?;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new(exe)
            .arg("--daemon")
            .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("启动后台播放内核失败: {e}"))?;
    }

    let w_cmd = wide(PIPE_CMD_NAME);
    for _ in 0..150 {
        if unsafe { WaitNamedPipeW(PCWSTR(w_cmd.as_ptr()), 20) }.as_bool() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(())
}

/// 唤醒已有 UI 或启动全新按需 UI 子进程
pub fn spawn_ui_or_focus() {
    if focus_existing_ui() || is_ui_instance_active() {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        let _ = std::process::Command::new(exe)
            .arg("--ui")
            .creation_flags(CREATE_NEW_PROCESS_GROUP)
            .spawn();
    }
}
