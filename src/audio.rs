use std::collections::VecDeque;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Media::Audio::{
    waveOutClose, waveOutGetPosition, waveOutOpen, waveOutPause, waveOutPrepareHeader,
    waveOutReset, waveOutRestart, waveOutUnprepareHeader, waveOutWrite, CALLBACK_EVENT, HWAVEOUT,
    WAVEFORMATEX, WAVEHDR, WAVE_FORMAT_PCM, WAVE_MAPPER, WHDR_DONE, WHDR_PREPARED,
};
use windows::Win32::Media::{MMTIME, TIME_SAMPLES};
use windows::Win32::System::Memory::{GetProcessHeaps, HeapCompact, HEAP_FLAGS};
use windows::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    PROCESS_MEMORY_COUNTERS_EX2,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
    INFINITE,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::http::HttpMediaStream;

pub const WM_APP_MEDIA_ENDED: u32 = 0x8000 + 101;
pub const WM_APP_MEDIA_FAILED: u32 = 0x8000 + 102;
pub const WM_APP_MEDIA_OPENED: u32 = 0x8000 + 104;

pub type CancelFlag = Arc<AtomicBool>;

const NUM_WAVE_BUFS: usize = 4;
const FRAMES_PER_BUF: usize = 2048; // ~46.4ms @ 44.1kHz -> 4×8KB = 32KB 总音频缓冲，低延迟抗卡顿
const SAMPLES_PER_BUF: usize = FRAMES_PER_BUF * 2; // stereo i16

struct SendHandle(HANDLE);
unsafe impl Send for SendHandle {}
unsafe impl Sync for SendHandle {}

enum AudioCmd {
    OpenLocal {
        gen: u64,
        path: PathBuf,
        start_sec: f64,
        auto_play: bool,
        dur_hint: f64,
        cancel: Arc<AtomicBool>,
    },
    OpenUrl {
        gen: u64,
        url: String,
        start_sec: f64,
        auto_play: bool,
        dur_hint: f64,
        cancel: Arc<AtomicBool>,
    },
    Play,
    Pause,
    Stop,
    Seek(f64),
    Shutdown,
}

struct SharedPlayback {
    pos_ms: AtomicU64,
    dur_ms: AtomicU64,
    playing: AtomicBool,
    vol_x10000: AtomicU32,
    source_gen: AtomicU64,
    last_error: Mutex<String>,
}

/// 纯原生 Win32 `winmm` `waveOut` 音频输出池（零 COM/WinRT/MF，仅 32KB PCM 环形缓冲）
struct WaveOutSink {
    hwo: HWAVEOUT,
    sample_rate: u32,
    bufs: Vec<Box<[i16; SAMPLES_PER_BUF]>>,
    hdrs: Vec<Box<WAVEHDR>>,
    in_flight: [bool; NUM_WAVE_BUFS],
    submitted_frames_done: u64,
}

impl WaveOutSink {
    fn open(sample_rate: u32, wave_event: HANDLE) -> Result<Self, String> {
        let sr = sample_rate.clamp(8000, 192_000);
        let channels: u16 = 2;
        let bits: u16 = 16;
        let block_align = channels * (bits / 8);
        let wfx = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: channels,
            nSamplesPerSec: sr,
            nAvgBytesPerSec: sr * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: bits,
            cbSize: 0,
        };
        let mut hwo = HWAVEOUT::default();
        let mmr = unsafe {
            waveOutOpen(
                Some(&mut hwo),
                WAVE_MAPPER,
                &wfx,
                wave_event.0 as usize,
                0,
                CALLBACK_EVENT,
            )
        };
        if mmr != 0 || hwo.0.is_null() {
            return Err(format!("waveOutOpen 失败 (mmr={mmr}, sr={sr})"));
        }

        let mut bufs = Vec::with_capacity(NUM_WAVE_BUFS);
        let mut hdrs = Vec::with_capacity(NUM_WAVE_BUFS);
        for _ in 0..NUM_WAVE_BUFS {
            let b = Box::new([0i16; SAMPLES_PER_BUF]);
            let mut h = Box::new(WAVEHDR::default());
            h.lpData = windows::core::PSTR(b.as_ptr() as *mut u8);
            h.dwBufferLength = (SAMPLES_PER_BUF * 2) as u32;
            bufs.push(b);
            hdrs.push(h);
        }

        Ok(Self {
            hwo,
            sample_rate: sr,
            bufs,
            hdrs,
            in_flight: [false; NUM_WAVE_BUFS],
            submitted_frames_done: 0,
        })
    }

    fn reclaim_finished(&mut self) -> usize {
        let mut free_count = 0;
        for i in 0..NUM_WAVE_BUFS {
            if self.in_flight[i] {
                if (self.hdrs[i].dwFlags & WHDR_DONE) != 0 {
                    unsafe {
                        let _ = waveOutUnprepareHeader(
                            self.hwo,
                            self.hdrs[i].as_mut(),
                            std::mem::size_of::<WAVEHDR>() as u32,
                        );
                    }
                    self.submitted_frames_done += (self.hdrs[i].dwBufferLength / 4) as u64;
                    self.hdrs[i].dwFlags = 0;
                    self.in_flight[i] = false;
                    free_count += 1;
                }
            } else {
                free_count += 1;
            }
        }
        free_count
    }

    fn find_free_slot(&self) -> Option<usize> {
        self.in_flight.iter().position(|&busy| !busy)
    }

    fn has_in_flight(&self) -> bool {
        self.in_flight.iter().any(|&b| b)
    }

    fn submit(&mut self, slot: usize, stereo_samples: &[i16], vol_gain: f32) -> Result<(), String> {
        let count = stereo_samples.len().min(SAMPLES_PER_BUF);
        if count == 0 {
            return Ok(());
        }
        let dst = &mut self.bufs[slot][..count];
        if (vol_gain - 1.0).abs() < 1e-4 {
            dst.copy_from_slice(&stereo_samples[..count]);
        } else if vol_gain <= 1e-4 {
            dst.fill(0);
        } else {
            for (d, &s) in dst.iter_mut().zip(stereo_samples[..count].iter()) {
                let v = (s as f32 * vol_gain).round().clamp(-32768.0, 32767.0);
                *d = v as i16;
            }
        }
        let hdr = self.hdrs[slot].as_mut();
        hdr.lpData = windows::core::PSTR(self.bufs[slot].as_mut_ptr() as *mut u8);
        hdr.dwBufferLength = (count * 2) as u32;
        hdr.dwFlags = 0;
        hdr.dwLoops = 0;
        unsafe {
            let prep = waveOutPrepareHeader(self.hwo, hdr, std::mem::size_of::<WAVEHDR>() as u32);
            if prep != 0 {
                return Err(format!("waveOutPrepareHeader 失败 ({prep})"));
            }
            let wr = waveOutWrite(self.hwo, hdr, std::mem::size_of::<WAVEHDR>() as u32);
            if wr != 0 {
                let _ =
                    waveOutUnprepareHeader(self.hwo, hdr, std::mem::size_of::<WAVEHDR>() as u32);
                return Err(format!("waveOutWrite 失败 ({wr})"));
            }
        }
        self.in_flight[slot] = true;
        Ok(())
    }

    fn pause(&self) {
        unsafe {
            let _ = waveOutPause(self.hwo);
        }
    }

    fn restart(&self) {
        unsafe {
            let _ = waveOutRestart(self.hwo);
        }
    }

    fn reset(&mut self) {
        unsafe {
            let _ = waveOutReset(self.hwo);
        }
        for i in 0..NUM_WAVE_BUFS {
            if self.in_flight[i] || (self.hdrs[i].dwFlags & WHDR_PREPARED) != 0 {
                unsafe {
                    let _ = waveOutUnprepareHeader(
                        self.hwo,
                        self.hdrs[i].as_mut(),
                        std::mem::size_of::<WAVEHDR>() as u32,
                    );
                }
                self.hdrs[i].dwFlags = 0;
                self.in_flight[i] = false;
            }
        }
        self.submitted_frames_done = 0;
    }

    fn played_secs(&self) -> f64 {
        let mut mmt = MMTIME {
            wType: TIME_SAMPLES,
            ..Default::default()
        };
        let r = unsafe {
            waveOutGetPosition(self.hwo, &mut mmt, std::mem::size_of::<MMTIME>() as u32)
        };
        if r == 0 && mmt.wType == TIME_SAMPLES {
            let samples = unsafe { mmt.u.sample } as u64;
            return samples as f64 / self.sample_rate as f64;
        }
        self.submitted_frames_done as f64 / self.sample_rate as f64
    }
}

impl Drop for WaveOutSink {
    fn drop(&mut self) {
        self.reset();
        if !self.hwo.0.is_null() {
            unsafe {
                let _ = waveOutClose(self.hwo);
            }
            self.hwo = HWAVEOUT::default();
        }
    }
}

struct ActiveTrack {
    gen: u64,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    time_base: TimeBase,
    dur_secs: f64,
    base_pos_secs: f64,
    sink: WaveOutSink,
    pending_pcm: Vec<i16>,
    pending_pos: usize,
    sample_buf: Option<SampleBuffer<i16>>,
    eof: bool,
    paused: bool,
    cancel: Arc<AtomicBool>,
}

impl ActiveTrack {
    fn open(
        gen: u64,
        source: Box<dyn MediaSource>,
        ext_hint: &str,
        start_sec: f64,
        auto_play: bool,
        dur_hint: f64,
        wave_event: HANDLE,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let byte_len = source.byte_len();
        let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
        let mut hint = Hint::new();
        if !ext_hint.is_empty() {
            hint.with_extension(ext_hint);
        }
        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions {
                    enable_gapless: true,
                    ..Default::default()
                },
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("音频容器探测失败: {e}"))?;

        let mut format = probed.format;
        let track = format
            .default_track()
            .or_else(|| {
                format
                    .tracks()
                    .iter()
                    .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            })
            .ok_or_else(|| "未找到有效音频轨".to_string())?;

        let track_id = track.id;
        let codec_params = track.codec_params.clone();
        let sample_rate = codec_params.sample_rate.unwrap_or(44100).max(8000);
        let time_base = codec_params
            .time_base
            .unwrap_or_else(|| TimeBase::new(1, sample_rate));

        let mut dur_secs = if let Some(n_frames) = codec_params.n_frames {
            if n_frames > 0 {
                let t = time_base.calc_time(n_frames);
                t.seconds as f64 + t.frac
            } else {
                0.0
            }
        } else {
            0.0
        };

        let mut decoder = symphonia::default::get_codecs()
            .make(&codec_params, &DecoderOptions::default())
            .map_err(|e| format!("初始化解码器失败: {e}"))?;

        let mut pending_pcm = Vec::with_capacity(SAMPLES_PER_BUF * 2);
        let mut sample_buf: Option<SampleBuffer<i16>> = None;
        let mut actual_sr = sample_rate;
        let mut base_pos_secs = 0.0;

        // 预先解码第 1 帧，精确确定真实采样率并为无 Xing 头的 CBR MP3 估算准确时长
        let mut first_pkt_bytes = 0usize;
        let mut first_pkt_frames = 0usize;
        for _ in 0..12 {
            if cancel.load(Ordering::Relaxed) {
                return Err("已取消".into());
            }
            match format.next_packet() {
                Ok(pkt) => {
                    if pkt.track_id() != track_id {
                        continue;
                    }
                    first_pkt_bytes = pkt.buf().len();
                    match decoder.decode(&pkt) {
                        Ok(decoded) => {
                            let spec = *decoded.spec();
                            actual_sr = spec.rate.max(8000);
                            first_pkt_frames = decoded.frames();
                            append_decoded_stereo(&decoded, &mut sample_buf, &mut pending_pcm);
                            break;
                        }
                        Err(SymphoniaError::DecodeError(_)) => continue,
                        Err(e) => return Err(format!("首帧解码失败: {e}")),
                    }
                }
                Err(e) => return Err(format!("读取首帧失败: {e}")),
            }
        }

        if dur_secs <= 1.0 {
            if dur_hint > 1.0 {
                dur_secs = dur_hint;
            } else if let Some(blen) = byte_len {
                if first_pkt_bytes > 0 && first_pkt_frames > 0 {
                    let bps = first_pkt_bytes as f64 * (actual_sr as f64 / first_pkt_frames as f64);
                    if bps > 1000.0 {
                        dur_secs = (blen as f64 / bps).clamp(1.0, 36000.0);
                    }
                }
            }
        }

        if start_sec > 1.0 {
            let seek_target = Time::from(start_sec);
            if let Ok(seeked) = format.seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time: seek_target,
                    track_id: Some(track_id),
                },
            ) {
                decoder.reset();
                pending_pcm.clear();
                let t = time_base.calc_time(seeked.actual_ts);
                base_pos_secs = t.seconds as f64 + t.frac;
            }
        }

        let sink = WaveOutSink::open(actual_sr, wave_event)?;
        if !auto_play {
            sink.pause();
        }

        Ok(Self {
            gen,
            format,
            decoder,
            track_id,
            time_base,
            dur_secs,
            base_pos_secs,
            sink,
            pending_pcm,
            pending_pos: 0,
            sample_buf,
            eof: false,
            paused: !auto_play,
            cancel,
        })
    }

    fn current_pos_secs(&self) -> f64 {
        let p = self.base_pos_secs + self.sink.played_secs();
        if self.dur_secs > 0.0 {
            p.min(self.dur_secs)
        } else {
            p
        }
    }

    fn seek(&mut self, sec: f64) {
        let target = if self.dur_secs > 0.0 {
            sec.clamp(0.0, (self.dur_secs - 0.5).max(0.0))
        } else {
            sec.max(0.0)
        };
        let was_paused = self.paused;
        self.sink.reset();
        self.pending_pcm.clear();
        self.pending_pos = 0;
        self.eof = false;

        match self.format.seek(
            SeekMode::Coarse,
            SeekTo::Time {
                time: Time::from(target),
                track_id: Some(self.track_id),
            },
        ) {
            Ok(seeked) => {
                self.decoder.reset();
                let t = self.time_base.calc_time(seeked.actual_ts);
                self.base_pos_secs = t.seconds as f64 + t.frac;
            }
            Err(_) => {
                self.base_pos_secs = target;
            }
        }
        if was_paused {
            self.sink.pause();
        }
    }

    /// 填充所有空闲 waveOut 缓冲；返回 Ok(true) 表示正常，Ok(false) 表示已完全播完，Err 表示解码错误
    fn pump(&mut self, vol_gain: f32) -> Result<bool, String> {
        self.sink.reclaim_finished();
        if self.paused {
            return Ok(true);
        }

        while let Some(slot) = self.sink.find_free_slot() {
            // 解码直到待写缓冲凑满 1 个 waveOut 槽位或到达 EOF
            while self.pending_pcm.len().saturating_sub(self.pending_pos) < SAMPLES_PER_BUF
                && !self.eof
            {
                if self.cancel.load(Ordering::Relaxed) {
                    return Ok(true);
                }
                if self.pending_pos > 0 {
                    self.pending_pcm.drain(..self.pending_pos);
                    self.pending_pos = 0;
                }
                match self.format.next_packet() {
                    Ok(pkt) => {
                        if pkt.track_id() != self.track_id {
                            continue;
                        }
                        match self.decoder.decode(&pkt) {
                            Ok(decoded) => {
                                append_decoded_stereo(
                                    &decoded,
                                    &mut self.sample_buf,
                                    &mut self.pending_pcm,
                                );
                            }
                            Err(SymphoniaError::DecodeError(_)) => continue,
                            Err(SymphoniaError::ResetRequired) => {
                                self.decoder.reset();
                                continue;
                            }
                            Err(e) => return Err(format!("音频解码异常: {e}")),
                        }
                    }
                    Err(SymphoniaError::IoError(ref ioe))
                        if ioe.kind() == std::io::ErrorKind::UnexpectedEof =>
                    {
                        self.eof = true;
                        break;
                    }
                    Err(SymphoniaError::IoError(ref ioe))
                        if ioe.kind() == std::io::ErrorKind::Interrupted =>
                    {
                        return Ok(true);
                    }
                    Err(SymphoniaError::ResetRequired) => {
                        self.decoder.reset();
                        continue;
                    }
                    Err(e) => {
                        // 某些 MP3 尾部有非标准 ID3v1/junk 字节导致尾部报 IoError/DecodeError：
                        // 若已播放到接近结尾或已成功播放超过 5 秒，按自然结束处理
                        let pos = self.current_pos_secs();
                        if pos > 5.0 && (self.dur_secs <= 0.0 || pos + 3.0 >= self.dur_secs) {
                            self.eof = true;
                            break;
                        }
                        return Err(format!("读取音频帧失败: {e}"));
                    }
                }
            }

            let avail = self.pending_pcm.len().saturating_sub(self.pending_pos);
            if avail == 0 {
                break;
            }
            let take = avail.min(SAMPLES_PER_BUF);
            let slice = &self.pending_pcm[self.pending_pos..self.pending_pos + take];
            self.sink.submit(slot, slice, vol_gain)?;
            self.pending_pos += take;
            if self.pending_pos >= self.pending_pcm.len() {
                self.pending_pcm.clear();
                self.pending_pos = 0;
            }
        }

        if self.eof && !self.sink.has_in_flight() {
            return Ok(false);
        }
        Ok(true)
    }
}

fn append_decoded_stereo(
    decoded: &symphonia::core::audio::AudioBufferRef<'_>,
    sample_buf: &mut Option<SampleBuffer<i16>>,
    out: &mut Vec<i16>,
) {
    let spec = *decoded.spec();
    let ch = spec.channels.count();
    let frames = decoded.frames();
    if ch == 0 || frames == 0 {
        return;
    }
    let need_alloc = match sample_buf {
        Some(sb) => sb.capacity() < frames * ch,
        None => true,
    };
    if need_alloc {
        *sample_buf = Some(SampleBuffer::<i16>::new(frames as u64, spec));
    }
    let sb = sample_buf.as_mut().unwrap();
    sb.copy_interleaved_ref(decoded.clone());
    let src = sb.samples();
    if ch == 2 {
        out.extend_from_slice(src);
    } else if ch == 1 {
        out.reserve(frames * 2);
        for &s in src {
            out.push(s);
            out.push(s);
        }
    } else {
        out.reserve(frames * 2);
        for chunk in src.chunks_exact(ch) {
            out.push(chunk[0]);
            out.push(chunk[1]);
        }
    }
}

fn post_notify(hwnd_raw: usize, msg: u32, gen: u64) {
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd_raw as *mut _),
                msg,
                WPARAM(gen as usize),
                LPARAM(0),
            );
        }
    }
}

fn audio_worker_loop(
    notify_hwnd_raw: usize,
    cmds: Arc<Mutex<VecDeque<AudioCmd>>>,
    cmd_event: SendHandle,
    shared: Arc<SharedPlayback>,
) {
    let wave_event = unsafe { CreateEventW(None, false, false, None).unwrap_or_default() };
    if wave_event.is_invalid() {
        return;
    }

    let mut active: Option<ActiveTrack> = None;

    'main: loop {
        // 1. 排空所有待处理控制命令
        loop {
            let next_cmd = cmds.lock().ok().and_then(|mut q| q.pop_front());
            let Some(cmd) = next_cmd else { break };
            match cmd {
                AudioCmd::Shutdown => {
                    drop(active.take());
                    shared.playing.store(false, Ordering::Relaxed);
                    break 'main;
                }
                AudioCmd::Stop => {
                    active = None;
                    shared.playing.store(false, Ordering::Relaxed);
                    shared.pos_ms.store(0, Ordering::Relaxed);
                }
                AudioCmd::Pause => {
                    if let Some(ref mut trk) = active {
                        trk.paused = true;
                        trk.sink.pause();
                        shared
                            .pos_ms
                            .store((trk.current_pos_secs() * 1000.0) as u64, Ordering::Relaxed);
                    }
                    shared.playing.store(false, Ordering::Relaxed);
                }
                AudioCmd::Play => {
                    if let Some(ref mut trk) = active {
                        trk.paused = false;
                        trk.sink.restart();
                        shared.playing.store(true, Ordering::Relaxed);
                    }
                }
                AudioCmd::Seek(sec) => {
                    if let Some(ref mut trk) = active {
                        trk.seek(sec);
                        shared
                            .pos_ms
                            .store((trk.current_pos_secs() * 1000.0) as u64, Ordering::Relaxed);
                    }
                }
                AudioCmd::OpenLocal {
                    gen,
                    path,
                    start_sec,
                    auto_play,
                    dur_hint,
                    cancel,
                } => {
                    active = None;
                    shared.playing.store(false, Ordering::Relaxed);
                    if shared.source_gen.load(Ordering::SeqCst) != gen
                        || cancel.load(Ordering::Relaxed)
                    {
                        continue;
                    }
                    let ext = path
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("mp3")
                        .to_ascii_lowercase();
                    let opened = File::open(&path)
                        .map_err(|e| format!("打开本地文件失败: {e}"))
                        .and_then(|f| {
                            ActiveTrack::open(
                                gen,
                                Box::new(f),
                                &ext,
                                start_sec,
                                auto_play,
                                dur_hint,
                                wave_event,
                                cancel,
                            )
                        });
                    handle_open_result(
                        opened,
                        gen,
                        auto_play,
                        notify_hwnd_raw,
                        &shared,
                        &mut active,
                    );
                }
                AudioCmd::OpenUrl {
                    gen,
                    url,
                    start_sec,
                    auto_play,
                    dur_hint,
                    cancel,
                } => {
                    active = None;
                    shared.playing.store(false, Ordering::Relaxed);
                    if shared.source_gen.load(Ordering::SeqCst) != gen
                        || cancel.load(Ordering::Relaxed)
                    {
                        continue;
                    }
                    let ext = url
                        .split('?')
                        .next()
                        .and_then(|p| p.rsplit('.').next())
                        .filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()))
                        .unwrap_or("mp3")
                        .to_ascii_lowercase();
                    let opened = HttpMediaStream::open(&url, Arc::clone(&cancel)).and_then(|s| {
                        ActiveTrack::open(
                            gen,
                            Box::new(s),
                            &ext,
                            start_sec,
                            auto_play,
                            dur_hint,
                            wave_event,
                            cancel,
                        )
                    });
                    handle_open_result(
                        opened,
                        gen,
                        auto_play,
                        notify_hwnd_raw,
                        &shared,
                        &mut active,
                    );
                }
            }
        }

        // 2. 若正在播放，推送 PCM 缓冲并刷新播放进度
        let mut is_actively_playing = false;
        if let Some(ref mut trk) = active {
            if !trk.paused {
                is_actively_playing = true;
                let vol = shared.vol_x10000.load(Ordering::Relaxed) as f32 / 10000.0;
                match trk.pump(vol) {
                    Ok(true) => {
                        let pos = trk.current_pos_secs();
                        shared
                            .pos_ms
                            .store((pos * 1000.0) as u64, Ordering::Relaxed);
                        if trk.dur_secs > 0.0 {
                            shared
                                .dur_ms
                                .store((trk.dur_secs * 1000.0) as u64, Ordering::Relaxed);
                        }
                    }
                    Ok(false) => {
                        // 自然播完
                        let ended_gen = trk.gen;
                        active = None;
                        shared.playing.store(false, Ordering::Relaxed);
                        if shared.source_gen.load(Ordering::SeqCst) == ended_gen {
                            post_notify(notify_hwnd_raw, WM_APP_MEDIA_ENDED, ended_gen);
                        }
                        is_actively_playing = false;
                    }
                    Err(err) => {
                        let fail_gen = trk.gen;
                        active = None;
                        shared.playing.store(false, Ordering::Relaxed);
                        if shared.source_gen.load(Ordering::SeqCst) == fail_gen {
                            if let Ok(mut s) = shared.last_error.lock() {
                                *s = err;
                            }
                            post_notify(notify_hwnd_raw, WM_APP_MEDIA_FAILED, fail_gen);
                        }
                        is_actively_playing = false;
                    }
                }
            }
        }

        // 3. 事件驱动睡眠：暂停/空闲时无限休眠（0% CPU），播放时等待 waveOut 完成或新命令
        unsafe {
            if is_actively_playing {
                let handles = [cmd_event.0, wave_event];
                let _ = WaitForMultipleObjects(&handles, false, 120);
            } else {
                let _ = WaitForSingleObject(cmd_event.0, INFINITE);
            }
        }
    }

    unsafe {
        let _ = CloseHandle(wave_event);
    }
}

fn handle_open_result(
    opened: Result<ActiveTrack, String>,
    gen: u64,
    auto_play: bool,
    notify_hwnd_raw: usize,
    shared: &Arc<SharedPlayback>,
    active: &mut Option<ActiveTrack>,
) {
    if shared.source_gen.load(Ordering::SeqCst) != gen {
        return;
    }
    match opened {
        Ok(trk) => {
            shared
                .pos_ms
                .store((trk.base_pos_secs * 1000.0) as u64, Ordering::Relaxed);
            shared
                .dur_ms
                .store((trk.dur_secs * 1000.0) as u64, Ordering::Relaxed);
            shared.playing.store(auto_play, Ordering::Relaxed);
            *active = Some(trk);
            post_notify(notify_hwnd_raw, WM_APP_MEDIA_OPENED, gen);
        }
        Err(err) => {
            if shared.source_gen.load(Ordering::SeqCst) == gen {
                if let Ok(mut s) = shared.last_error.lock() {
                    *s = err;
                }
                shared.playing.store(false, Ordering::Relaxed);
                post_notify(notify_hwnd_raw, WM_APP_MEDIA_FAILED, gen);
            }
        }
    }
}

pub struct AudioEngine {
    cmds: Arc<Mutex<VecDeque<AudioCmd>>>,
    cmd_event: HANDLE,
    shared: Arc<SharedPlayback>,
    active_cancel: Option<Arc<AtomicBool>>,
    worker: Option<JoinHandle<()>>,
    volume: f64,
}

impl AudioEngine {
    pub fn new(notify_hwnd: HWND) -> Result<Self, String> {
        let cmd_event = unsafe {
            CreateEventW(None, false, false, None)
                .map_err(|e| format!("创建音频事件句柄失败: {e:?}"))?
        };
        let cmds = Arc::new(Mutex::new(VecDeque::new()));
        let shared = Arc::new(SharedPlayback {
            pos_ms: AtomicU64::new(0),
            dur_ms: AtomicU64::new(0),
            playing: AtomicBool::new(false),
            vol_x10000: AtomicU32::new(8000),
            source_gen: AtomicU64::new(0),
            last_error: Mutex::new(String::new()),
        });

        let hwnd_raw = notify_hwnd.0 as usize;
        let cmds_bg = Arc::clone(&cmds);
        let shared_bg = Arc::clone(&shared);
        let ev_bg = SendHandle(cmd_event);

        let worker = std::thread::Builder::new()
            .name("kulite-audio".into())
            .stack_size(256 * 1024) // 256KB 精简线程栈（默认 1MB~2MB），压低提交内存
            .spawn(move || {
                audio_worker_loop(hwnd_raw, cmds_bg, ev_bg, shared_bg);
            })
            .map_err(|e| format!("启动音频解码线程失败: {e}"))?;

        Ok(Self {
            cmds,
            cmd_event,
            shared,
            active_cancel: None,
            worker: Some(worker),
            volume: 0.8,
        })
    }

    fn send_cmd(&self, cmd: AudioCmd) {
        if let Ok(mut q) = self.cmds.lock() {
            q.push_back(cmd);
        }
        unsafe {
            let _ = SetEvent(self.cmd_event);
        }
    }

    pub fn current_gen(&self) -> u64 {
        self.shared.source_gen.load(Ordering::SeqCst)
    }

    pub fn take_last_error(&self) -> String {
        self.shared
            .last_error
            .lock()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    }

    fn bump_gen_and_cancel(&mut self) -> (u64, Arc<AtomicBool>) {
        if let Some(prev) = self.active_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        static NEXT_GEN: AtomicU64 = AtomicU64::new(1);
        let my_gen = NEXT_GEN.fetch_add(1, Ordering::SeqCst);
        self.shared.source_gen.store(my_gen, Ordering::SeqCst);
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(Arc::clone(&cancel));
        (my_gen, cancel)
    }

    pub fn open_local_file(
        &mut self,
        path: &Path,
        start_sec: f64,
        auto_play: bool,
        dur_hint: f64,
    ) -> Result<u64, String> {
        let (my_gen, cancel) = self.bump_gen_and_cancel();
        self.shared
            .pos_ms
            .store((start_sec.max(0.0) * 1000.0) as u64, Ordering::Relaxed);
        if dur_hint > 0.0 {
            self.shared
                .dur_ms
                .store((dur_hint * 1000.0) as u64, Ordering::Relaxed);
        }
        self.send_cmd(AudioCmd::OpenLocal {
            gen: my_gen,
            path: path.to_path_buf(),
            start_sec,
            auto_play,
            dur_hint,
            cancel,
        });
        Ok(my_gen)
    }

    pub fn open_url(
        &mut self,
        url: &str,
        start_sec: f64,
        auto_play: bool,
        dur_hint: f64,
    ) -> Result<u64, String> {
        let (my_gen, cancel) = self.bump_gen_and_cancel();
        self.shared
            .pos_ms
            .store((start_sec.max(0.0) * 1000.0) as u64, Ordering::Relaxed);
        if dur_hint > 0.0 {
            self.shared
                .dur_ms
                .store((dur_hint * 1000.0) as u64, Ordering::Relaxed);
        }
        self.send_cmd(AudioCmd::OpenUrl {
            gen: my_gen,
            url: url.to_string(),
            start_sec,
            auto_play,
            dur_hint,
            cancel,
        });
        Ok(my_gen)
    }

    pub fn play(&self) {
        self.send_cmd(AudioCmd::Play);
    }

    pub fn pause(&self) {
        self.send_cmd(AudioCmd::Pause);
    }

    pub fn stop(&mut self) {
        if let Some(prev) = self.active_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        self.shared.source_gen.store(0, Ordering::SeqCst);
        self.shared.playing.store(false, Ordering::Relaxed);
        self.send_cmd(AudioCmd::Stop);
    }

    pub fn seek_secs(&self, sec: f64) {
        self.shared
            .pos_ms
            .store((sec.max(0.0) * 1000.0) as u64, Ordering::Relaxed);
        self.send_cmd(AudioCmd::Seek(sec));
    }

    pub fn set_volume(&mut self, vol: f64) {
        self.volume = vol.clamp(0.0, 1.0);
        let scaled = (self.volume * 10000.0).round() as u32;
        self.shared.vol_x10000.store(scaled, Ordering::Relaxed);
    }

    pub fn volume(&self) -> f64 {
        self.volume
    }

    pub fn position_and_duration(&self) -> (f64, f64, bool) {
        let pos = self.shared.pos_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        let dur = self.shared.dur_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        let playing = self.shared.playing.load(Ordering::Relaxed);
        (pos, dur, playing)
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        if let Some(prev) = self.active_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        self.shared.source_gen.store(0, Ordering::SeqCst);
        self.send_cmd(AudioCmd::Shutdown);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
        if !self.cmd_event.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.cmd_event);
            }
            self.cmd_event = HANDLE::default();
        }
    }
}

/// 深度内存整理：压缩全部进程堆并将非活跃工作集页交还系统
pub fn trim_process_memory() {
    unsafe {
        let mut heaps = [HANDLE::default(); 32];
        let count = GetProcessHeaps(&mut heaps) as usize;
        for h in heaps.iter().take(count.min(heaps.len())) {
            if !h.is_invalid() {
                let _ = HeapCompact(*h, HEAP_FLAGS(0));
            }
        }
        let proc = GetCurrentProcess();
        let _ = K32EmptyWorkingSet(proc);
    }
}

/// 返回与 Windows 任务管理器「内存」列完全一致的私有工作集（MB）；不支持 EX2 时回退 PrivateUsage
pub fn current_private_mb() -> f64 {
    unsafe {
        let mut pmc2 = PROCESS_MEMORY_COUNTERS_EX2::default();
        pmc2.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
        if K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc2 as *mut _ as *mut _,
            pmc2.cb,
        )
        .as_bool()
        {
            if pmc2.PrivateWorkingSetSize > 0 {
                return (pmc2.PrivateWorkingSetSize as f64) / (1024.0 * 1024.0);
            }
            return (pmc2.PrivateUsage as f64) / (1024.0 * 1024.0);
        }

        let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc as *mut _ as *mut _, pmc.cb)
            .as_bool()
        {
            return (pmc.PrivateUsage as f64) / (1024.0 * 1024.0);
        }
    }
    0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_local_sample_mp3s() -> Vec<std::path::PathBuf> {
        let cache_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("data")
            .join("cache");
        let Ok(entries) = std::fs::read_dir(cache_dir) else {
            return Vec::new();
        };
        let mut out: Vec<std::path::PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .and_then(|s| s.to_str())
                    .map(|e| e.eq_ignore_ascii_case("mp3"))
                    .unwrap_or(false)
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn test_local_symphonia_waveout_mp3_playback() {
        let samples = find_local_sample_mp3s();
        let Some(mp3) = samples.first() else {
            return;
        };
        let mut eng = AudioEngine::new(HWND::default()).expect("AudioEngine::new");
        eng.set_volume(0.0);
        eng.open_local_file(mp3, 15.0, true, 0.0)
            .expect("open_local_file");
        std::thread::sleep(std::time::Duration::from_millis(500));
        let (pos1, dur, playing1) = eng.position_and_duration();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let (pos2, _, playing2) = eng.position_and_duration();
        eng.pause();
        std::thread::sleep(std::time::Duration::from_millis(250));
        let (pos_p1, _, playing_p) = eng.position_and_duration();
        std::thread::sleep(std::time::Duration::from_millis(250));
        let (pos_p2, _, _) = eng.position_and_duration();
        eng.seek_secs(60.0);
        eng.play();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let (pos_s, _, playing_s) = eng.position_and_duration();
        let err = eng.take_last_error();
        println!(
            "LOCAL_PLAY_TEST: pos1={pos1:.2}s pos2={pos2:.2}s pause=({pos_p1:.2}->{pos_p2:.2}, playing={playing_p}) seek={pos_s:.2}s dur={dur:.2}s err='{err}'"
        );
        eng.stop();
        assert!(err.is_empty(), "Expected zero error, got: {err}");
        assert!(dur > 60.0, "Expected valid MP3 duration > 60s, got {dur}");
        assert!(playing1 && playing2 && playing_s, "Expected playing");
        assert!(!playing_p, "Expected paused");
        assert!(pos2 > pos1 + 0.25, "Expected playback position advancing smoothly: {pos1} -> {pos2}");
        assert!((pos_p2 - pos_p1).abs() < 0.05, "Expected paused position stable: {pos_p1} -> {pos_p2}");
        assert!(pos_s >= 59.0 && pos_s <= 62.0, "Expected seek to ~60s, got {pos_s}");
    }

    #[test]
    fn test_rapid_local_track_switch_no_error() {
        let samples = find_local_sample_mp3s();
        if samples.len() < 2 {
            return;
        }
        let mp3_a = &samples[0];
        let mp3_b = &samples[1];
        let mut eng = AudioEngine::new(HWND::default()).expect("AudioEngine::new");
        eng.set_volume(0.0);
        for _ in 0..3 {
            eng.open_local_file(mp3_a, 0.0, true, 0.0).expect("open A");
            std::thread::sleep(std::time::Duration::from_millis(80));
            eng.open_local_file(mp3_b, 0.0, true, 0.0).expect("open B");
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        std::thread::sleep(std::time::Duration::from_millis(450));
        let err = eng.take_last_error();
        let (_, dur, playing) = eng.position_and_duration();
        eng.stop();
        assert!(err.is_empty(), "Expected zero error during rapid switch, got: {err}");
        assert!(dur > 30.0 && playing, "Expected final track playing smoothly");
    }
}
