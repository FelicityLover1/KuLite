# KuLite

<p align="center">
  <strong>基于纯 Rust + 原生 Win32 打造的 Windows 10/11 极致轻量酷狗概念版桌面听歌器</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/%E5%90%8E%E5%8F%B0%E5%86%85%E5%AD%98-~0.8%20MB-brightgreen.svg" alt="Background Memory" />
  <img src="https://img.shields.io/badge/%E5%8D%95%E6%96%87%E4%BB%B6%E4%BD%93%E7%A7%AF-~2.4%20MB-blue.svg" alt="Binary Size" />
  <img src="https://img.shields.io/badge/Rust-2021%20%7C%20Win32%20Native-orange.svg" alt="Rust Native Win32" />
  <img src="https://img.shields.io/badge/Platform-Windows%2010%20%7C%2011%20(x64)-0078d4.svg" alt="Platform" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-green.svg" alt="License" /></a>
</p>

---

## 📖 项目简介

**KuLite** 是一款面向 Windows 10/11 的极致轻量、绿色免安装、单文件酷狗概念版桌面音乐播放器。

与基于 Electron 或 WebView2 的客户端不同，KuLite **完全使用纯 Rust 与 Windows 原生 Win32 API 构建**，不依赖任何浏览器内核、外部运行时或 Media Foundation / WinRT 重型组件，并创新采用**单 EXE 双进程按需分离架构**：

- **零前端框架包袱**：界面直接采用原生 Win32 + GDI / GDI+ + Win11 DWM 视觉 API 绘制，单可执行文件仅 **~2.4 MB**。
- **后台播放进入 1 MB 时代**：关闭主窗口缩入托盘后，界面进程完全退出，仅保留极简后台播放与托盘内核常驻，**持续解码播放音频时私有工作集仅 ~0.7–1.5 MB**。
- **瞬时无闪烁视觉体验**：启动与任务栏还原均采用同步 IPC 首帧快照 + 封面/头像本地微缓存 + Win11 `DWMWA_CLOAK` 离屏绘制单帧原子呈现，告别打开时的组件逐个渲染闪烁。

---

## ⚡ 极致低内存架构设计

### 1. 单 EXE 双进程按需分离

同一份 `KuLite.exe` 按启动参数承担不同职责，通过双单向 Win32 Named Pipe (`\\.\pipe\KuLite_Cmd_v1` / `\\.\pipe\KuLite_Evt_v1`) 进行毫秒级本地通信：

| 进程角色 | 启动参数 | 职责与资源策略 |
| :--- | :---: | :--- |
| **后台播放内核** | `--daemon` | 负责音频解码输出、切歌队列、电台续播、缓存管理、每日 VIP 签到、全局媒体键与纯 GDI 系统托盘弹窗。启动前调用 `ImmDisableIME` / `ImmDisableTextFrameService` 屏蔽第三方输入法 DLL 注入，**零 GDI+ / 零 ComCtl32 / 零 WinRT**。 |
| **按需主界面** | 默认 / `--ui` | 负责 Fluent 主界面渲染与用户交互，状态全部镜像自后台内核。点击 `×` 关闭到托盘时**彻底退出 UI 进程**，100% 释放界面、控件、GDI+ 及输入法内存；点击 `—` 最小化则保留在任务栏以供即时还原。 |
| **静默托盘模式** | `--tray` | 仅拉起后台内核并驻留系统托盘，不弹出主窗口，适合开机静默启动。 |

### 2. 纯 Rust 音频引擎 + 主动内存回收

- **纯 Rust 解码 + Win32 `waveOut` 直出**：使用 [`symphonia`](https://github.com/pdeljanov/Symphonia)（支持 MP3 / AAC / M4A / FLAC）配合 Win32 `winmm` `waveOut` 32 KB 低占用 PCM 环形缓冲，以及支持 HTTP `Range` 拖拽定位的流式源，摆脱 WinRT / Media Foundation 约 10+ MB 的常驻堆开销。
- **连接池与工作集自动瘦身**：WinHTTP 会话池在空闲后自动关闭释放 TLS 缓冲；后台自适应降低定时器频率，并在切回纯后台态后执行 `HeapCompact` + `K32EmptyWorkingSet`。
- **原子单帧呈现**：UI 启动时先隐藏建窗，同步读取首帧快照并预加载本地缓存的当前封面与头像，排版完成后通过 Win11 `DWMWA_CLOAK` 在离屏表面一次性绘制全部子控件，再单帧解除隐身；任务栏最小化还原同样复用该机制并跳过冗余重排。

### 3. 实测内存表现

> 测试环境：Windows 11 x64 · Release 构建 (`KuLite.exe`，约 2.38 MB) · 持续在线/缓存播放 MP3 实测

| 运行状态 | 私有工作集 (Private WS) | 私有提交 (Private Commit) |
| :--- | :---: | :---: |
| **关闭窗口缩入系统托盘（后台持续播放中）** | **~0.7 – 1.5 MB** | **~5.5 – 6.3 MB** |
| **后台托盘静置待机** | **~0.6 – 1.0 MB** | **~5.4 – 6.0 MB** |
| **打开主界面前台操作** | 按需拉起，关闭即全额归零 | — |

*(具体数值会因系统版本、已加载输入法及当前歌单规模略有差异)*

---

## ✨ 核心功能

- **多频道红心 Radio 漫游**
  - 内置 6 个频道：**红心发现、专属红心电台、小众宝藏、30s 副歌、风格电台、每日推荐**；
  - 后台内核自动续拉队列，支持一键红心收藏与「不喜欢」反馈切歌。
- **歌单、全网搜索与播放历史**
  - 云端同步「我喜欢」与个人歌单，支持千首级大歌单增量分页 / 全量加载与本地持久化；
  - 支持列表即时筛选、多维中文自然排序（默认 / 时间 / 歌名 / 歌手 / 时长 / 缓存状态）；
  - 右下角悬浮定位按钮一键跳回当前播放歌曲所在视图并居中高亮；
  - 按需加载并本地缓存 LRC 歌词，支持侧边抽屉实时滚动跟随与点击跳转。
- **歌单级智能本地缓存与流量节省**
  - 缓存文件以 `歌手 - 歌名.mp3` 友好命名，支持为单个歌单或红心电台独立开启自动缓存，支持下一首静默预缓存；
  - 内置 LRU 空间上限管理（支持 MB / GB 切换与快捷预设）、跨歌单共享去重保护、缓存检索与累计节省流量统计。
- **音质与账号体系**
  - 支持 **标准 128K / 高品质 320K** 切换与 VIP 自动提质，支持记忆播放进度与自动续播；
  - 支持 **手机短信验证码登录（推荐，带移动端 `t1` 凭据长期保活）**、**酷狗扫码登录**、**微信扫码登录**；
  - 多账号独立数据目录隔离，支持自动/手动每日签到领取酷狗概念版 VIP。
- **Windows 11 原生 Fluent 视觉与系统集成**
  - 内置 5 套 Fluent 渐变皮肤：**晴空淡蓝、海风蔚蓝、湖光薄荷、薰衣草梦、极夜蓝调**，原生适配 Win11 标题栏着色、圆角与高 DPI（Per-Monitor V2）；
  - 100% 纯 GDI 自绘托盘快捷弹窗：播放/暂停、上一首/下一首、循环模式切换与可拖拽音量条；
  - 原生注册系统全局媒体键（播放/暂停、上一曲、下一曲、停止），后台托盘全程生效。

---

## ⌨️ 快捷键与命令行

### 应用内快捷键

| 快捷键 | 功能 |
| :--- | :--- |
| `Space` | 播放 / 暂停（非输入框焦点时） |
| `Alt + ←` / `Alt + →` | 上一首 / 下一首 |
| `Alt + ↑` / `Alt + ↓` | 音量 +10% / -10% |
| `Ctrl + M` | 静音 / 取消静音 |
| `Ctrl + L` | 打开 / 收起同步歌词抽屉 |
| `Ctrl + F` | 聚焦当前视图筛选框或跳转搜索 |
| `Enter` | 列表中播放选中曲目 / 搜索框发起搜索 |
| `Esc` | 清空当前筛选框 |
| 键盘多媒体键 | 全局控制播放、暂停、切歌、停止（后台生效） |

### 命令行参数

```powershell
KuLite.exe          # 启动主界面（若后台内核未运行会自动拉起）
KuLite.exe --tray   # 仅静默启动后台播放内核并驻留系统托盘
KuLite.exe --ui     # 仅拉起/唤醒主界面进程
KuLite.exe --daemon # 直接运行后台播放与托盘内核
```

---

## 🛠️ 本地构建指南

### 环境要求
- Windows 10 / Windows 11（64 位）
- Rust 1.75+（支持 `x86_64-pc-windows-msvc` 或 `x86_64-pc-windows-gnu` 工具链）

### 编译与测试

```powershell
# 1. 克隆仓库
git clone https://github.com/FelicityLover1/KuLite.git
cd KuLite

# 2. 运行单元测试
cargo test

# 3. 编译 Release 单文件可执行程序
cargo build --release
```

若使用 `x86_64-pc-windows-gnu` 工具链且希望不依赖外部 MinGW 运行时 DLL，可附加自包含链接参数：

```powershell
$env:RUSTFLAGS = "-C link-self-contained=yes"
cargo build --release
```

编译产物位于 `target\release\kulite.exe`（可重命名为 `KuLite.exe` 直接绿色运行，数据自动保存在同级 `data\` 目录）。

---

## 🙏 致谢 (Acknowledgments)

KuLite 的诞生与持续打磨离不开开源社区的分享与启发，特此向以下社区、项目与作者致以诚挚谢意：

- **[LINUX DO 社区](https://linux.do)**：衷心感谢 LINUX DO 社区浓厚的极客氛围与无私的技术交流。社区里关于轻量级桌面音乐播放器、极低内存优化与原生体验的诸多讨论和优秀作品，直接激发了本项目的创作灵感与持续重构。
- **[li5bo5/KuYin](https://github.com/li5bo5/KuYin)**：为本项目提供了非常宝贵的设计思路参考——包括「关闭窗口销毁界面、后台由纯 Rust 独立维持极低内存播放」的核心架构理念，以及微信开放平台扫码登录与 Windows 11 Fluent 极简美学方向。KuLite 在这一思路的启发下，进一步探索了完全去除 WebView2 与 WinRT 的纯 Win32 单 EXE 双进程方案。
- **[MakcRe/KuGouMusicApi](https://github.com/MakcRe/KuGouMusicApi)**：提供了详尽的酷狗概念版接口规范、加密签名与通信协议参考。
- **[hoowhoami/EchoMusic](https://github.com/hoowhoami/EchoMusic)** 与 **[iAJue/MoeKoeMusic](https://github.com/iAJue/MoeKoeMusic)**：在歌单管理、私人电台漫游与交互体验细节上提供了重要灵感。
- **[Symphonia](https://github.com/pdeljanov/Symphonia)**、**[windows-rs](https://github.com/microsoft/windows-rs)** 与 **[Lucide Icons](https://lucide.dev/)**：为本项目的纯 Rust 多格式音频解码、零依赖 Win32/DWM/WinHTTP 调用和清晰矢量图标提供了坚实基石。

---

## ⚖️ 免责声明 (Disclaimer)

1. **仅供学习与技术交流**：本项目完全免费开源，仅用于 Rust 原生 Win32 桌面开发、进程通信与低内存架构学习研究，**不用于任何商业用途**。
2. **尊重正版与账号权限**：本软件仅作为第三方极简播放界面实现，**不包含任何绕过版权鉴权或破解收费歌曲的功能**；可播放曲目与音质权益完全取决于用户本人登录账号在官方平台的合法授权。
3. **版权归属**：软件中展示及播放的音频流、歌词、专辑封面等资源版权均归原版权方及对应音乐平台所有。如版权方认为存在不妥之处，请通过 Issue 联系，我们将第一时间配合处理。

---

## 📄 开源协议

本项目基于 [MIT License](LICENSE) 开源。
