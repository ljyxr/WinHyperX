# WinHyperX — HyperX Cloud Alpha Wireless Windows 11 管理控制台

仿 WinRazer / 雷云 4 风格开发的 **单文件原生桌面应用**，采用 HyperX 红主题，418px 固定宽度深色卡片 UI，无任何常驻 Chromium 或外部运行时依赖。支持真机 HID 读写、10 段 Equalizer APO 均衡器、任务栏托盘与 Windows 11 低电量 Toast 提醒。

![WinHyperX 运行原理图](docs/architecture.svg)

## 功能总览

| 页面 | 能力 |
|------|------|
| 概述 | 官网提取的透明耳机主图、型号、电量百分比、雷云同款电量 SVG 与充电动画、按 300h@50% 粗估续航、连接/充电/自动关机/语音提示四宫格 |
| 电源与音频 | 自动关机定时器 `关闭 / 10 / 20 / 30 分钟`、侧音开关（含等级 2）、语音提示开关 |
| 均衡器 | 启用开关、5 个预设（平直 / 低音增强 / 人声清晰 / 竞技定位 / Harman 校正）、SVG 实时频响曲线、10 段 ±12 dB 滑块、Preamp 滑块、Equalizer APO 首次引导与 DTS APO 冲突提示 |
| 设置 | 低电量提醒百分比拖动条（0% 关闭，松开即保存）、开机启动、后台仅托盘运行、协议与配置路径说明 |

- **首次运行保护**：首次启动只反向读取硬件当前定时器与语音提示，**绝不覆盖**用户已有耳机设置；仅当用户通过本应用显式写入过耳机设置（`headset_initialized = true`）后，启动与重连才自动恢复已保存设置。重连恢复延迟 2 秒等待固件初始化完成。
- **低开销**：无游戏感知自动化、无后台轮询进程、无常驻 WebView2（关闭窗口即释放 Chromium，仅托盘运行 0 个 WebView2 进程）；监听线程每 5 秒刷新一次缓存，UI 每 3 秒只做一次本地 REST GET。
- **Win11 通知**：旧式 `Shell_NotifyIconW(NIF_INFO)` 在 Windows 11 上会被静默丢弃，改用 WinRT `ToastNotificationManager::CreateToastNotifierWithId("WinHyperX")` + `ToastText02` XML，保留旧式气泡兜底。

## 真机硬件协议（已实测）

设备：`USB\VID_03F0&PID_098D`（HyperX Cloud Alpha Wireless 接收器），`MI_03 COL01` 供应商 HID 集合，Usage Page `0xFF43` / Usage `0x0202`，31 字节报告，**不是 Feature Report**，而是 `in=31 / out=31 / feat=0` 的 Interrupt Output/Input。请求 `21 BB <cmd> 00 ...`，响应 `21 BB <cmd> <value> ...`。

| 命令 | 方向 | 说明 | 真机实测 |
|------|------|------|----------|
| `0x03` | 读 | 连接状态（`0x02` 已连接） | ✅ |
| `0x0B` | 读 | 电量百分比（如 `0x54` = 84%） | ✅ |
| `0x0C` | 读 | 充电状态 | ✅ |
| `0x07` / `0x12` | 读 / 写 | 自动关机定时器（0/10/20/30 分钟） | ✅ 写 30 → 读 `0x1E` |
| `0x09` / `0x13` | 读 / 写 | 语音提示开关 | ✅ 写 0 → 读 `0x00` |
| `0x10` / `0x11` | 写 | 侧音开关与等级（等级 2） | ✅ ACK `0x22` |
| `0x22` | — | 写命令 ACK，**非独立状态查询** | ✅ 已排除出 `refresh()` |
| `0x20` / `0x23` | 读 | 麦克风插拔/静音 | ❌ 超时，已从 UI 移除 |

所有 HID 读写使用 `FILE_FLAG_OVERLAPPED` + `CreateEventW` + `GetOverlappedResultEx` + `CancelIoEx` 限时保护（1.5s），拔出接收器不会卡死后台线程；共享读写打开，可与 NGENUITY / 系统音频共存。

## 架构与目录

```
Win32 原生窗口 (WinHyperXDesktopApp, WebView2 按需创建/隐藏即释放)
   │  Leptos 0.6 CSR (WASM, gzip 内嵌)
   │  REST over 127.0.0.1:8741
   ▼
Axum server ──► HyperXController ──► RealTransport ──► hid.dll (03F0:098D / 0xFF43:0202)
   │                  │                    └─ MockTransport (--simulate)
   ├── eq.rs ─────────┼──► %APPDATA%\HyperXAlpha\eq.txt ──► Equalizer APO
   ├── tray.rs ───────┼──► 托盘菜单 / 双击打开 / 双击左键判定 / Win11 Toast
   └── monitor + battery-alert 线程
```

- `hyperx-core/` — 协议常量、SetupAPI + hid.dll 传输、超时保护、模拟传输、控制器与配置持久化；`cargo run -p hyperx-core -- enumerate|diag|verify|sidetone|poll` 可做真机诊断。
- `api-types/` — 前后端共享 serde DTO。
- `server/` — Axum REST、编译期内嵌 `ui/dist`、原生窗口、托盘/Toast、Equalizer APO 集成、HKCU 开机启动；`build.rs` 写入 HyperX ICO 并显式链接 `resource.o`。
- `ui/` — Leptos 400px 深色红色主题前端与官方透明耳机图、电量 SVG；`ui/dist` 为 trunk 构建产物。
- `docs/official/` — 从 HyperX 官网提取的产品主图与官方 SVG 标志。
- `dist-single/WinHyperX.exe` — 最终单文件应用（UPX `-9 --compress-resources=0`，约 1.2 MB，保留 ICO）。

## 构建与启动

环境：Rust stable（GNU 工具链）、`trunk 0.22`、`upx 4.2`。

```bash
# 1. 构建前端（在 ui/ 目录）
cd ui
LIBRARY_PATH="<rustup>/lib/rustlib/x86_64-pc-windows-gnu/lib/self-contained" trunk build --release
cd ..

# 2. 全量测试与编译
cargo test --workspace
cargo build -p hyperx-server --release

# 3. 生成单 EXE（保留资源图标）
cp target/release/hyperx-server.exe dist-single/WinHyperX.exe
upx -9 --compress-resources=0 dist-single/WinHyperX.exe
```

运行参数：

```powershell
WinHyperX.exe                     # 真机模式，显示原生窗口
WinHyperX.exe --simulate           # 模拟耳机（无需硬件，可测低电量提醒）
WinHyperX.exe --tray-only          # 仅后台托盘，不启动 WebView2
WinHyperX.exe --no-tray            # 不建托盘（REST 调试）
WinHyperX.exe --port 8742          # 自定义本地端口
WinHyperX.exe --configure-apo      # 提权子命令：写入 Equalizer APO 顶层 Include 引导
```

点窗口 `X` 隐藏到托盘并释放 WebView2；托盘双击或右键「主界面」恢复窗口；右键「退出」结束进程。端口默认 `8741`，仅绑定 `127.0.0.1`；重复启动会唤醒已有窗口。

## Equalizer APO 集成

EQ 由 Windows APO 驱动实现，不属于 HID 协议。首次配置写 `C:\Program Files\EqualizerAPO\config\config.txt` 的 `Device:` + `Include:` 引导（需管理员，仅一次，`ShellExecuteW("runas")` + `SW_HIDE`，不弹命令行窗口）；此后调节只写 `%APPDATA%\HyperXAlpha\eq.txt`，即时生效、无需提权。

```text
Preamp: -6.0 dB
Filter 1: ON PK Fc 31 Hz Gain 6.0 dB Q 1.41
...
Filter 10: ON PK Fc 16000 Hz Gain 0.0 dB Q 1.41
```

> 官方 HyperX NGENUITY 的 DTS Headphone:X APO 与 Equalizer APO 可能冲突，同一输出设备建议只启用其中一个。

## REST API

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/status` | 耳机缓存快照（电量/连接/充电/定时器/侧音/语音提示/型号） |
| GET/PUT | `/api/settings` | 开机启动、后台启动、低电量阈值 |
| POST | `/api/headset` | 写入 `{sleep_timer?, sidetone?, voice_prompts?}` 并回读校验 |
| GET/PUT | `/api/eq` | 10 段均衡器与 APO 状态 |
| POST | `/api/eq/configure` | 首次引导 Equalizer APO（权限不足时请求 UAC 一次） |
| POST | `/api/refresh` | 立即刷新耳机状态 |
| POST | `/api/sim/battery` | 仅模拟模式：设置 `{battery_raw, charging, connected}` 用于验证低电量提醒 |

## 存储路径

- 配置：`%APPDATA%\HyperXAlpha\config.json`
- EQ：`%APPDATA%\HyperXAlpha\eq.txt`
- 日志：`%APPDATA%\HyperXAlpha\winhyperx.log`
- WebView2 用户数据：`%APPDATA%\HyperXAlpha\WebView2`
- 开机启动：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\WinHyperX`（值 `"<exe>" --tray-only`）

## 许可证

GPL-2.0-or-later。协议命令码参考开源社区逆向资料（Linux `hid-hyperx`、HeadsetControl PR #284、ArchWiki），产品图与标志版权归 HyperX 所有，仅用于本地设备识别展示。
