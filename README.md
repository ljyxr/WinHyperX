# WinHyperX — HyperX Cloud Alpha Wireless Windows 11 管理控制台

仿 WinRazer / 雷云 4 风格开发的 **单文件原生桌面应用**，采用 HyperX 红主题，418px 固定宽度深色卡片 UI，无任何常驻 Chromium 或外部运行时依赖。支持真机 HID 读写、**首次启动自动检测并安装内嵌的 HyperX 官方 DTS APO4 驱动（无需先装 NGENUITY）**、**DTS Headphone:X 空间音效开关 + 10 段均衡器**、任务栏托盘与 Windows 11 低电量 Toast 提醒。开机启动统一由 WinHub 管理，本程序不再写入 HKCU Run 自启项。

![WinHyperX 运行原理图](docs/architecture.svg)

## 功能总览

| 页面 | 能力 |
|------|------|
| 概述 | 官网提取的透明耳机主图、型号、电量百分比、雷云同款电量 SVG 与充电动画、按 300h@50% 粗估续航、连接/充电/自动关机/语音提示四宫格 |
| 电源与音频 | 自动关机定时器 `关闭 / 10 / 20 / 30 分钟`、侧音开关（含等级 2）、语音提示开关 |
| 均衡器 | DTS Headphone:X 空间音效开关、10 段均衡器开关、6 个预置（平直 / 低音增强 / 人声清晰 / 竞技定位 / Harman 校正 / 自定义），每个预置下带「保存」（把当前滑块曲线写入该预置并持久化）与「重置」（恢复该预置出厂初始设定）、SVG 实时频响曲线、10 段 ±12 dB 整数滑块、DTS APO4 驱动状态与一次性权限检查；直连 NGENUITY 同源 DTS APO4 参数，调节即时生效并双向同步；未检测到驱动时 EQ 控件明确禁用 |
| 设置 | 低电量提醒百分比拖动条（0% 关闭，松开即保存）、协议与配置路径说明（开机启动与后台托管统一由 WinHub 管理） |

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
   ├── eq.rs + dts_com.rs ─► HKLM\SOFTWARE\DTS\APO\{endpoint_guid} + dtscnt64.dll COM 控件 ──► dtsapo64.dll / DtsHPXV2Apo4Service
   ├── tray.rs ───────┼──► 托盘菜单 / 双击打开 / 双击左键判定 / Win11 Toast
   └── monitor + battery-alert 线程
```

- `hyperx-core/` — 协议常量、SetupAPI + hid.dll 传输、超时保护、模拟传输、控制器与配置持久化；`cargo run -p hyperx-core -- enumerate|diag|verify|sidetone|poll` 可做真机诊断。
- `api-types/` — 前后端共享 serde DTO。
- `server/` — Axum REST、编译期内嵌 `ui/dist`、原生窗口、托盘/Toast、DTS APO4 直连（EQ 与 DTS Headphone:X）、`driver.rs` 首次启动自动安装官方驱动；`build.rs` 写入 HyperX ICO 并显式链接 `resource.o`。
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
WinHyperX.exe --grant-dts-acl      # 提权子命令：为当前用户补充 DTS APO 键写权限
WinHyperX.exe --standalone         # 诊断用：强制跳过 DTS APO4（等价 --no-dts，不写入配置）
WinHyperX.exe --reinstall-dts-driver # 强制重装内嵌官方 DTS APO4 驱动（诊断/修复用）
```

## 首次启动自动安装 EQ / DTS 驱动

单 EXE 内嵌 HyperX 官方 NGENUITY 包中的已签名 DTS APO4 驱动（`driver/audio_dts.tar.gz`，3 组 INF/CAT + DLL + `DtsHPXV2Apo4Service` + 各型号 OEM 配置，共 53 个文件）。首次启动时自动检测：

1. 若系统目录 `C:\Windows\System32\DTS\HP\APO4x` 与耳机端点注册表 `HKLM\SOFTWARE\DTS\APO\{GUID}` 均已就绪 → 零开销直接继续，不弹任何窗口；
2. 若缺失 → 将内嵌驱动释放到 `%LOCALAPPDATA%\HyperXAlpha\driver\AudioDTS`，请求一次管理员授权（仅系统 UAC，无 cmd 黑框），按 NGENUITY 同源顺序执行 `pnputil -a <inf> -i`（ext → service → apo4x）、通过 SCM 启动服务并 `pnputil /scan-devices` 触发端点重新枚举，随后自动恢复用户 EQ/DTS 设定；
3. 若 UAC 被取消或安装失败 → 软件照常以 HID 独立模式启动，均衡器页提供「自动安装 EQ / DTS 驱动」一键重试入口（`POST /api/driver/install`），可随时补装，无需重装 NGENUITY。

诊断模式 `--standalone` 可强制跳过 APO。降级时：

- 所有标准 HID 功能完全可用：连接/电量/充电、自动关机定时器、侧音、语音提示、低电量 Toast 与托盘，无需管理员权限；
- 均衡器与 DTS Headphone:X 控件明确禁用并提示「未检测到 DTS APO4」，不再提供只存本地、不作用于音频的假 EQ 开关；
- 启动时仅幂等删除旧版 `HKCU\...\Run\WinHyperX` 自启项，开机启动统一由 WinHub 管理。

点窗口 `X` 隐藏到托盘并释放 WebView2；托盘双击或右键「主界面」恢复窗口；右键「退出」结束进程。端口默认 `8741`，仅绑定 `127.0.0.1`；重复启动会唤醒已有窗口。

## DTS APO4 直连（EQ 与 DTS Headphone:X）

NGENUITY 的 10 段 EQ 与 DTS Headphone:X 空间音效均由 `DtsHPXV2Apo4Service` 的 APO4 驱动实现，**不走 Equalizer APO**（HyperX 官方支持文档将 Equalizer APO / Peace EQ 列为冲突软件）。WinHyperX 直接读写 NGENUITY 使用的同一参数真源，因此与 NGENUITY 双向同步、调节即时生效：

1. 按 MMDevices 渲染端点友好名 `HyperX Cloud Alpha Wireless` 定位端点 GUID，打开 `HKLM\SOFTWARE\DTS\APO\{endpoint_guid}`（真机为 `{A7034E89-6D68-466E-B47A-2963DC025416}`）。
2. 读 `DtsApoCurrOpMode` 取得当前运行模式（如 `APO4-Game1`），定位 `ApoOpMode:<mode>/APO4-Headphone` 二进制参数块。
3. 参数块格式：`[u32 名称字节数][u32 flag=1][u32 值字节数][UTF-16LE 名称][u8 kind=6][ASCII 值]`。
   - `SFX:Eagle-GEQ Enable` = `0/1`：10 段均衡器开关
   - `SFX:Eagle-GEQ Band0..9 Gain` = `-120..120`：**0.1 dB 整数刻度**（对应界面 `-12..+12 dB`，例如 +6 dB 写 `60`、+12 dB 写 `120`；经 WASAPI 环回频谱实测确认，按 1 dB 直接写入时听感只有设定值的 1/10）。启动时自动把旧版 1 dB 刻度值 ×10 迁移一次。
   - `SFX:Eagle-TBHDX Enable` = `0/1`：DTS Headphone:X 空间音效开关
   - `DtsApoGlobal` / `APO4-Process Enable` = `1`：APO 总开关（禁止做 `0→1` 注册表切换，否则 DTS 服务可能把指针值写回该字段并导致音频链旁路）
3. **注册表先行**：每次调节先把 EQ 开关、10 段增益与 `SFX:Eagle-TBHDX Enable` 同步写入全部 7 个模式的 `ApoOpMode:<mode>/APO4-Headphone` 参数块（Windows 会按音频流类别在 `APO4-Music / Movie / Voice / Game1 / Game2 / Game3 / Custom Audio` 间切换模式，只写当前模式会导致播放音乐或游戏时 EQ 失效）。
4. 再通过 `dtscnt64.dll` 的官方 COM 接口向当前活动 `OpMode` 下发公开控件：`IDTSAPOSystem::InitializeSystem("")` → `EnumerateDTSEndpoints().GetEndpointFromDevice(GUID)` → `IDTSOperatingMode::DTSAPOControlEnumerator(0)` → `QueryInterface(IDTSAPOControlEnumerator2)` → `GetControlFromName` → `IDTSAPOControl::Value`（控件回读校验）。
   - **常驻 COM 连接（与 NGENUITY 一致）**：`InitializeSystem` 与 `GetEndpointFromDevice` 只在常驻 STA 工作线程启动时执行一次，之后所有 EQ/预置切换复用同一 `_endpoint1` 连接。若每次切换都重建 COM 会话，`DtsHPXV2Apo4Service` 会在 0.3~0.6 秒后把旧缓存异步刷回活动模式与注册表，造成「手工调节有效、切换预置没变化」。
   - `SetCurrentOperationMode` 顺序严格对齐 NGENUITY：关 `AutoContentModeEnable` → 开 `APOEnable` → **无条件** `set_OpMode(目标模式)` → `Sleep(10ms)`；每个控件写入都重新读取当前 `OpMode` 与 v2 枚举器并 Sleep(10ms)，回读不一致时立即重写。
   - 控件集在音频引擎重建 APO 时会短暂返回「找不到元素」；因此 COM 下发逐控件容错，并在后台按 0.4/1/2/4/8 秒退避自动补发。
   - `SFX:Eagle-TBHDX Enable` 属于非公开控件，持久化写注册表后以当前 EQ 开关值触发 APO 通知；若通知时控件集尚不可用，同样由后台补发完成。
4. 启动时只反向读取真源同步界面，不覆盖用户已有设置；权限不足时点击「授权音频控制（仅一次）」通过 `ShellExecuteW("runas")` + `SW_HIDE` 静默提权补写 ACL，不弹命令行窗口。

> 请勿再安装 Equalizer APO / Peace EQ 等第三方系统 APO，避免与 DTS APO4 冲突。

## REST API

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/status` | 耳机缓存快照（电量/连接/充电/定时器/侧音/语音提示/型号） |
| GET/PUT | `/api/settings` | 低电量阈值（开机启动与后台托管统一由 WinHub 管理） |
| POST | `/api/headset` | 写入 `{sleep_timer?, sidetone?, voice_prompts?}` 并回读校验 |
| GET/PUT | `/api/eq` | 读取/写入 DTS APO4 的 10 段 EQ 与 DTS Headphone:X 开关；返回 `presets`（当前有效预置表）与 `preset_defaults`（出厂表） |
| PUT | `/api/eq/preset/save` | `{name, gains_db}` 把当前曲线保存到指定预置并同步 DTS APO，持久化到 `config.json` |
| POST | `/api/eq/preset/reset` | `{name}` 删除该预置的用户覆盖、恢复出厂初始设定；当前生效时同步 DTS APO |
| POST | `/api/eq/configure` | 检查并补充 DTS APO 键写权限（权限不足时请求 UAC 一次；独立模式拒绝） |
| GET | `/api/driver/status` | 返回 `{"installed": bool}`，检测官方 DTS APO4 驱动是否就绪 |
| POST | `/api/driver/install` | 手动触发首次自动安装流程（释放内嵌驱动 + 一次提权安装 + 端点重枚举） |
| POST | `/api/refresh` | 立即刷新耳机状态 |
| POST | `/api/sim/battery` | 仅模拟模式：设置 `{battery_raw, charging, connected}` 用于验证低电量提醒 |

## 存储路径

- 配置：`%APPDATA%\HyperXAlpha\config.json`
- EQ / DTS：`HKLM\SOFTWARE\DTS\APO\{endpoint_guid}`（与 NGENUITY 共用）
- 日志：`%APPDATA%\HyperXAlpha\winhyperx.log`
- WebView2 用户数据：`%APPDATA%\HyperXAlpha\WebView2`
- 开机启动：已移除本程序自启项，统一由 WinHub 的 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\WinHub` 管理

## 许可证

GPL-2.0-or-later。协议命令码参考开源社区逆向资料（Linux `hid-hyperx`、HeadsetControl PR #284、ArchWiki），产品图与标志版权归 HyperX 所有，仅用于本地设备识别展示。
