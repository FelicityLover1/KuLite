use std::ffi::c_void;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use symphonia::core::io::MediaSource;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::*;

struct WinHttpHandle(*mut c_void);
unsafe impl Send for WinHttpHandle {}
unsafe impl Sync for WinHttpHandle {}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// 可闲置回收的 WinHTTP Session 池：
/// - 活跃请求期间跨请求复用 Keep-Alive / TLS 会话 / HTTP/2
/// - 后台播放本地缓存无网络活动时由 `close_idle_session` 主动关闭，彻底释放 CRYPT32 / TLS / 连接池内存
struct SessionPoolState {
    handle: *mut c_void,
    active_refs: usize,
    last_used: Option<Instant>,
}
unsafe impl Send for SessionPoolState {}

static SESSION_POOL: Mutex<SessionPoolState> = Mutex::new(SessionPoolState {
    handle: std::ptr::null_mut(),
    active_refs: 0,
    last_used: None,
});

struct SessionGuard(*mut c_void);
unsafe impl Send for SessionGuard {}
unsafe impl Sync for SessionGuard {}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        if let Ok(mut st) = SESSION_POOL.lock() {
            st.active_refs = st.active_refs.saturating_sub(1);
            st.last_used = Some(Instant::now());
        }
    }
}

fn acquire_session() -> Result<SessionGuard, String> {
    let mut st = SESSION_POOL.lock().map_err(|_| "WinHTTP 会话锁异常".to_string())?;
    if st.handle.is_null() {
        let h = unsafe {
            let ua = HSTRING::from("Android15-1070-11440-46-0-DiscoveryDRADProtocol-wifi");
            let h = WinHttpOpen(
                PCWSTR(ua.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
            if h.is_null() {
                return Err("WinHttpOpen 失败".into());
            }
            let _ = WinHttpSetTimeouts(h, 6000, 6000, 15000, 15000);
            let decomp: u32 = WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE;
            let decomp_bytes = decomp.to_le_bytes();
            let _ = WinHttpSetOption(Some(h), WINHTTP_OPTION_DECOMPRESSION, Some(&decomp_bytes));
            let http2: u32 = WINHTTP_PROTOCOL_FLAG_HTTP2;
            let http2_bytes = http2.to_le_bytes();
            let _ = WinHttpSetOption(
                Some(h),
                WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL,
                Some(&http2_bytes),
            );
            h
        };
        st.handle = h;
    }
    st.active_refs += 1;
    st.last_used = Some(Instant::now());
    Ok(SessionGuard(st.handle))
}

/// 闲置超过 `min_idle_secs` 秒且无活跃请求时关闭 WinHTTP 会话句柄，释放 TLS / 连接池缓存
pub fn close_idle_session(min_idle_secs: u64) -> bool {
    let to_close = {
        let Ok(mut st) = SESSION_POOL.lock() else {
            return false;
        };
        if st.handle.is_null() || st.active_refs > 0 {
            return false;
        }
        let idle_ok = st
            .last_used
            .map(|t| t.elapsed() >= Duration::from_secs(min_idle_secs))
            .unwrap_or(true);
        if !idle_ok {
            return false;
        }
        let h = st.handle;
        st.handle = std::ptr::null_mut();
        st.last_used = None;
        h
    };
    if !to_close.is_null() {
        unsafe {
            let _ = WinHttpCloseHandle(to_close);
        }
        true
    } else {
        false
    }
}

pub struct HttpResponse {
    pub status: u32,
    pub body: Vec<u8>,
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(&mut out, "%{b:02X}");
            }
        }
    }
    out
}

fn parse_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("无效 URL: {url}"));
    };
    let (host_port, path_q) = match rest.find(['/', '?']) {
        Some(idx) if rest.as_bytes()[idx] == b'/' => (&rest[..idx], rest[idx..].to_string()),
        Some(idx) => (&rest[..idx], format!("/{}", &rest[idx..])),
        None => (rest, "/".to_string()),
    };
    let default_port = if https { 443 } else { 80 };
    let (host, port) = if host_port.starts_with('[') {
        match host_port.rfind("]:") {
            Some(pos) => (
                host_port[..=pos].to_string(),
                host_port[pos + 2..].parse::<u16>().unwrap_or(default_port),
            ),
            None => (host_port.to_string(), default_port),
        }
    } else {
        match host_port.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse::<u16>().unwrap_or(default_port)),
            None => (host_port.to_string(), default_port),
        }
    };
    if host.is_empty() {
        return Err(format!("URL 缺少主机名: {url}"));
    }
    Ok((https, host, port, path_q))
}

unsafe fn query_status_code(req: *mut c_void) -> u32 {
    let mut status: u32 = 0;
    let mut slen = std::mem::size_of::<u32>() as u32;
    let _ = WinHttpQueryHeaders(
        req,
        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
        PCWSTR::null(),
        Some(&mut status as *mut u32 as *mut c_void),
        &mut slen,
        std::ptr::null_mut(),
    );
    status
}

unsafe fn query_content_length(req: *mut c_void) -> Option<u64> {
    let mut cl_buf = [0u16; 32];
    let mut cl_bytes = (cl_buf.len() * 2) as u32;
    if WinHttpQueryHeaders(
        req,
        WINHTTP_QUERY_CONTENT_LENGTH,
        PCWSTR::null(),
        Some(cl_buf.as_mut_ptr() as *mut c_void),
        &mut cl_bytes,
        std::ptr::null_mut(),
    )
    .is_ok()
    {
        let s = String::from_utf16_lossy(&cl_buf[..(cl_bytes as usize / 2)]);
        let v = s.trim().parse::<u64>().unwrap_or(0);
        if v > 0 {
            return Some(v);
        }
    }
    None
}

pub fn get_bytes(url: &str, timeout_ms: i32) -> Result<Vec<u8>, String> {
    let resp = send_request("GET", url, &[], None, timeout_ms)?;
    if resp.status >= 200 && resp.status < 300 {
        Ok(resp.body)
    } else {
        Err(format!("HTTP {}", resp.status))
    }
}

pub fn send_request(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout_ms: i32,
) -> Result<HttpResponse, String> {
    let (https, host, port, path_q) = parse_url(url)?;
    let session = acquire_session()?;

    unsafe {
        let host_h = HSTRING::from(&host);
        let conn_raw = WinHttpConnect(session.0, PCWSTR(host_h.as_ptr()), port, 0);
        if conn_raw.is_null() {
            return Err(format!("WinHttpConnect 失败: {host}:{port}"));
        }
        let conn = WinHttpHandle(conn_raw);

        let method_h = HSTRING::from(method);
        let path_h = HSTRING::from(&path_q);
        let flags = if https {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let req_raw = WinHttpOpenRequest(
            conn.0,
            PCWSTR(method_h.as_ptr()),
            PCWSTR(path_h.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req_raw.is_null() {
            return Err("WinHttpOpenRequest 失败".into());
        }
        let req = WinHttpHandle(req_raw);
        let _ = WinHttpSetTimeouts(req.0, 6000, 6000, timeout_ms, timeout_ms);

        if !headers.is_empty() {
            let mut hdr_str = String::with_capacity(headers.len() * 40);
            for (k, v) in headers {
                hdr_str.push_str(k);
                hdr_str.push_str(": ");
                hdr_str.push_str(v);
                hdr_str.push_str("\r\n");
            }
            let hdr_h = HSTRING::from(&hdr_str);
            let _ = WinHttpAddRequestHeaders(
                req.0,
                hdr_h.as_wide(),
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );
        }

        let (body_ptr, body_len) = match body {
            Some(b) if !b.is_empty() => (Some(b.as_ptr() as *const c_void), b.len() as u32),
            _ => (None, 0),
        };

        WinHttpSendRequest(req.0, None, body_ptr, body_len, body_len, 0)
            .map_err(|e| format!("WinHttpSendRequest 失败: {e}"))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse 失败: {e}"))?;

        let status = query_status_code(req.0);

        let mut out = Vec::with_capacity(4096);
        let mut buf = [0u8; 16384];
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req.0, &mut avail).is_err() || avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(buf.len()) as u32;
            let mut read: u32 = 0;
            WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, to_read, &mut read)
                .map_err(|e| format!("WinHttpReadData 失败: {e}"))?;
            if read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
        }

        Ok(HttpResponse { status, body: out })
    }
}

/// 流式下载音频到临时文件（32KB 缓冲直写，零大内存分配，支持取消、上限保护与实时百分比回调）
pub fn download_to_file<F>(
    url: &str,
    dest: &Path,
    max_bytes: u64,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<u64, String>
where
    F: FnMut(u8),
{
    let (https, host, port, path_q) = parse_url(url)?;
    let session = acquire_session()?;

    unsafe {
        let host_h = HSTRING::from(&host);
        let conn_raw = WinHttpConnect(session.0, PCWSTR(host_h.as_ptr()), port, 0);
        if conn_raw.is_null() {
            return Err("音频源连接失败".into());
        }
        let conn = WinHttpHandle(conn_raw);

        let method_h = HSTRING::from("GET");
        let path_h = HSTRING::from(&path_q);
        let flags = if https {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let req_raw = WinHttpOpenRequest(
            conn.0,
            PCWSTR(method_h.as_ptr()),
            PCWSTR(path_h.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req_raw.is_null() {
            return Err("创建音频下载请求失败".into());
        }
        let req = WinHttpHandle(req_raw);
        let _ = WinHttpSetTimeouts(req.0, 6000, 8000, 20000, 25000);

        let hdr_h = HSTRING::from("User-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64)\r\n");
        let _ = WinHttpAddRequestHeaders(
            req.0,
            hdr_h.as_wide(),
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        );

        WinHttpSendRequest(req.0, None, None, 0, 0, 0)
            .map_err(|e| format!("音频源发送请求失败: {e}"))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut())
            .map_err(|e| format!("音频源响应失败: {e}"))?;

        let status = query_status_code(req.0);
        if !(200..300).contains(&status) {
            return Err(format!("音频源返回 HTTP {status}"));
        }

        let content_len = query_content_length(req.0).unwrap_or(0);
        if content_len > max_bytes && max_bytes > 0 {
            return Err("单曲体积超出最大缓存上限".into());
        }

        let raw_file = File::create(dest).map_err(|e| format!("创建临时缓存文件失败: {e}"))?;
        let mut writer = BufWriter::with_capacity(32 * 1024, raw_file);
        let mut buf = [0u8; 32768];
        let mut written: u64 = 0;
        let mut last_pct: u8 = 255;

        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("下载已取消".into());
            }
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req.0, &mut avail).is_err() || avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(buf.len()) as u32;
            let mut read: u32 = 0;
            WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, to_read, &mut read)
                .map_err(|e| format!("读取音频数据失败: {e}"))?;
            if read == 0 {
                break;
            }
            written += read as u64;
            if max_bytes > 0 && written > max_bytes {
                return Err("单曲体积超出最大缓存上限".into());
            }
            writer
                .write_all(&buf[..read as usize])
                .map_err(|e| format!("写入缓存文件失败: {e}"))?;
            if content_len > 0 {
                let pct = ((written * 100) / content_len).min(100) as u8;
                if last_pct == 255 || pct >= last_pct.saturating_add(4) || pct == 100 {
                    last_pct = pct;
                    on_progress(pct);
                }
            }
        }
        writer.flush().map_err(|e| e.to_string())?;

        if content_len > 0 && written * 100 < content_len * 98 {
            return Err(format!("下载不完整 ({written}/{content_len})"));
        }
        Ok(written)
    }
}

struct ActiveHttpConn {
    _session: SessionGuard,
    _conn: WinHttpHandle,
    req: WinHttpHandle,
}

/// 轻量级 WinHTTP 流式媒体源（支持 HTTP Range 拖拽跳转、取消中断、零大缓冲占用，供 Symphonia 在线解码）
pub struct HttpMediaStream {
    url: String,
    pos: u64,
    total_len: Option<u64>,
    range_supported: bool,
    cancel: Arc<AtomicBool>,
    active: Option<ActiveHttpConn>,
}

impl HttpMediaStream {
    pub fn open(url: &str, cancel: Arc<AtomicBool>) -> Result<Self, String> {
        let mut s = Self {
            url: url.to_string(),
            pos: 0,
            total_len: None,
            range_supported: true,
            cancel,
            active: None,
        };
        s.open_at(0)?;
        Ok(s)
    }

    fn open_at(&mut self, offset: u64) -> Result<(), String> {
        self.active = None;
        if self.cancel.load(Ordering::Relaxed) {
            return Err("流已取消".into());
        }
        let (https, host, port, path_q) = parse_url(&self.url)?;
        let session = acquire_session()?;

        unsafe {
            let host_h = HSTRING::from(&host);
            let conn_raw = WinHttpConnect(session.0, PCWSTR(host_h.as_ptr()), port, 0);
            if conn_raw.is_null() {
                return Err("音频流连接失败".into());
            }
            let conn = WinHttpHandle(conn_raw);

            let method_h = HSTRING::from("GET");
            let path_h = HSTRING::from(&path_q);
            let flags = if https {
                WINHTTP_FLAG_SECURE
            } else {
                WINHTTP_OPEN_REQUEST_FLAGS(0)
            };
            let req_raw = WinHttpOpenRequest(
                conn.0,
                PCWSTR(method_h.as_ptr()),
                PCWSTR(path_h.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            );
            if req_raw.is_null() {
                return Err("创建音频流请求失败".into());
            }
            let req = WinHttpHandle(req_raw);
            let _ = WinHttpSetTimeouts(req.0, 5000, 6000, 10000, 12000);

            let mut hdr = String::from("User-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64)\r\n");
            if offset > 0 {
                use std::fmt::Write as _;
                let _ = write!(&mut hdr, "Range: bytes={offset}-\r\n");
            }
            let hdr_h = HSTRING::from(&hdr);
            let _ = WinHttpAddRequestHeaders(
                req.0,
                hdr_h.as_wide(),
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );

            WinHttpSendRequest(req.0, None, None, 0, 0, 0)
                .map_err(|e| format!("音频流发送失败: {e}"))?;
            WinHttpReceiveResponse(req.0, std::ptr::null_mut())
                .map_err(|e| format!("音频流响应失败: {e}"))?;

            let status = query_status_code(req.0);
            if offset > 0 {
                if status == 206 {
                    if self.total_len.is_none() {
                        if let Some(cl) = query_content_length(req.0) {
                            self.total_len = Some(offset + cl);
                        }
                    }
                    self.pos = offset;
                } else if (200..300).contains(&status) {
                    self.range_supported = false;
                    self.pos = 0;
                    if self.total_len.is_none() {
                        self.total_len = query_content_length(req.0);
                    }
                } else {
                    return Err(format!("音频流 Range 返回 HTTP {status}"));
                }
            } else {
                if !(200..300).contains(&status) {
                    return Err(format!("音频流返回 HTTP {status}"));
                }
                self.total_len = query_content_length(req.0);
                self.pos = 0;
            }

            self.active = Some(ActiveHttpConn {
                _session: session,
                _conn: conn,
                req,
            });
            Ok(())
        }
    }
}

impl Read for HttpMediaStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let Some(ref act) = self.active else {
            return Ok(0);
        };
        let mut read: u32 = 0;
        let to_read = buf.len().min(32768) as u32;
        let res = unsafe {
            WinHttpReadData(
                act.req.0,
                buf.as_mut_ptr() as *mut c_void,
                to_read,
                &mut read,
            )
        };
        match res {
            Ok(()) => {
                self.pos += read as u64;
                Ok(read as usize)
            }
            Err(e) => Err(io::Error::new(io::ErrorKind::Other, format!("WinHttpReadData: {e}"))),
        }
    }
}

impl Seek for HttpMediaStream {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let target: i64 = match style {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::Current(delta) => (self.pos as i64).saturating_add(delta),
            SeekFrom::End(delta) => {
                let len = self.total_len.ok_or_else(|| {
                    io::Error::new(io::ErrorKind::Unsupported, "unknown stream length")
                })?;
                (len as i64).saturating_add(delta)
            }
        };
        if target < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "negative seek"));
        }
        let target_u = target as u64;
        if target_u == self.pos {
            return Ok(self.pos);
        }
        // 小步前移（如跳过 ID3v2 / Probe 探测）直接消费现有流，零重连延迟
        if target_u > self.pos && target_u - self.pos <= 32 * 1024 && self.active.is_some() {
            let mut rem = (target_u - self.pos) as usize;
            let mut scratch = [0u8; 4096];
            while rem > 0 {
                let want = rem.min(scratch.len());
                let n = self.read(&mut scratch[..want])?;
                if n == 0 {
                    break;
                }
                rem -= n;
            }
            return Ok(self.pos);
        }
        if !self.range_supported {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "range unsupported"));
        }
        self.open_at(target_u)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        if self.pos < target_u {
            // 服务端未响应 206 而是从 0 重发：若偏移不大则跳过
            let mut rem = target_u - self.pos;
            let mut scratch = [0u8; 8192];
            while rem > 0 {
                let want = (rem as usize).min(scratch.len());
                let n = self.read(&mut scratch[..want])?;
                if n == 0 {
                    break;
                }
                rem -= n as u64;
            }
        }
        Ok(self.pos)
    }
}

impl MediaSource for HttpMediaStream {
    fn is_seekable(&self) -> bool {
        self.total_len.is_some() && self.range_supported
    }

    fn byte_len(&self) -> Option<u64> {
        self.total_len
    }
}
