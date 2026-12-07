#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod cache;
mod crypto;
mod daemon;
mod http;
mod ipc;
mod kugou;
mod models;
mod store;
mod ui;

use std::path::PathBuf;
use std::sync::Arc;

use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_ALREADY_EXISTS;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

use crate::kugou::KugouClient;
use crate::store::DataStore;
use crate::ui::theme::wide;

fn resolve_base_dir() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    if exe_dir.join("data").exists() {
        return exe_dir;
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("data").exists() {
            return cwd;
        }
    }
    exe_dir
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let is_daemon = args.iter().any(|a| a == "--daemon");
    let is_tray_only = args.iter().any(|a| a == "--tray");

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let base_dir = resolve_base_dir();

    // 1. 后台独立极简播放与托盘内核模式（零 WinRT / 零 IME / 零 GDI+ / 零 ComCtl32）
    if is_daemon {
        daemon::run_daemon(&base_dir);
        return;
    }

    // 2. 纯托盘静默启动模式：仅确保后台内核运行后退出
    if is_tray_only {
        let _ = ipc::ensure_daemon_running();
        return;
    }

    // 3. 按需界面进程模式（默认 / --ui）：单实例互斥锁防止快速双击托盘竞态双开
    let _ui_mtx = unsafe {
        let mtx_name = wide(ipc::UI_MUTEX_NAME);
        let h = CreateMutexW(None, true, PCWSTR(mtx_name.as_ptr()));
        if windows::Win32::Foundation::GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = ipc::focus_existing_ui();
            return;
        }
        h
    };
    if ipc::focus_existing_ui() {
        return;
    }

    // 确保后台播放内核已就绪
    let _ = ipc::ensure_daemon_running();

    unsafe {
        ui::theme::enable_win11_dark_mode_app();
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let store = Arc::new(DataStore::new(&base_dir));
    let api = Arc::new(KugouClient::new(Arc::clone(&store)));

    ui::app_ui::run_app(store, api);

    unsafe {
        CoUninitialize();
    }
}
