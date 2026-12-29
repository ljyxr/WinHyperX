// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// WinHyperX 服务端入口：Axum 本地 REST + 原生 WebView2 窗口 + 托盘 + Win11 Toast 低电量提醒。 // 全功能单 EXE，不依赖外部运行时
#![windows_subsystem = "windows"]                                 // GUI 子系统：不弹出 cmd 控制台窗口

mod desktop;                                                        // 原生窗口（WebView2 按需创建）
mod embedded;                                                       // 编译期内嵌静态资源服务
mod dts_com;                                                        // DTS APO4 官方 COM 实时控制通道
mod eq;                                                             // DTS APO4 注册表真源读取与状态
mod driver;                                                         // 首次启动自动检测与安装官方 DTS APO4 驱动
mod tray;                                                           // 托盘图标、菜单与 Toast

use axum::{                                                         // Axum HTTP 框架
    extract::State,                                                 // 共享状态提取器
    routing::{get, post, put},                                      // 路由处理器
    Json, Router,                                                   // JSON 提取器与路由器
};
use clap::Parser;                                                   // 命令行解析
use hyperx_api_types::{ApiResult, Empty, EqDto, HeadsetRequest, PresetResetRequest, PresetSaveRequest, SettingsDto, StatusDto}; // 共享 DTO
use hyperx_core::config::{default_presets, default_preset_gains, Config, EQ_BANDS}; // 配置类型与出厂预置
use hyperx_core::controller::{HeadsetSnapshot, HyperXController};   // 耳机高层控制器
use hyperx_core::protocol::SleepTimer;                              // 定时器枚举
use hyperx_core::transport::{MockTransport, RealTransport};        // 传输层
use std::sync::atomic::{AtomicBool, Ordering};                      // 原子退出标志
use std::sync::{Arc, Mutex, RwLock};                                // 共享状态锁（快照独立读写锁，读取不被 HID 刷新阻塞）
use std::time::{Duration, Instant};                                 // 时长与时间点
use tower_http::cors::{Any, CorsLayer};                             // 本地 CORS（WebView2 同源，按需放开）

/// 命令行参数。                                                       // 支持模拟模式、后台启动与 APO 提权配置
#[derive(Parser, Debug)]
#[command(name = "WinHyperX", about = "HyperX Cloud Alpha Wireless desktop console")]
struct Args {                                                       // 参数结构
    /// 使用模拟耳机（无真机时验证 UI）                                  // 不读写 HID
    #[arg(long)]
    simulate: bool,                                                 // 模拟模式
    /// 不自动打开浏览器（兼容旧脚本）                                    // 本应用使用原生窗口
    #[arg(long)]
    no_browser: bool,                                               // 兼容参数
    /// 不创建托盘图标（仅 REST 调试）                                   // 用于自动化测试
    #[arg(long)]
    no_tray: bool,                                                  // 禁用托盘
    /// 仅后台托盘启动，不显示主窗口                                      // 开机自启用
    #[arg(long)]
    tray_only: bool,                                                // 后台模式
    /// 本地 REST 监听端口                                              // 默认 8741（与 WinRazer 8731 区分）
    #[arg(long, default_value_t = 8741)]
    port: u16,                                                      // 端口
    /// 提权子命令：给当前用户授予 DTS APO 注册表键写权限                 // 由 elevate_grant 启动
    #[arg(long)]
    grant_dts_acl: bool,                                            // DTS APO 一次性授权
    /// 强制跳过 DTS APO4（仅诊断用；正常启动自动检测，无驱动自动降级）     // 不写入配置、UI 不提供开关
    #[arg(long, alias = "no-dts", hide = true)]
    standalone: bool,                                               // 诊断用强制降级开关
    /// 提权子命令：静默安装内嵌的官方 DTS APO4 驱动                      // 由 elevate_install 启动
    #[arg(long, hide = true)]
    install_dts_driver: bool,                                       // 驱动安装子命令
    /// 强制重装 DTS APO4 驱动（诊断/修复用）                             // 幂等执行 pnputil -a -i
    #[arg(long, hide = true)]
    reinstall_dts_driver: bool,                                     // 驱动重装开关
}                                                                   // 结构体结束

/// 控制器枚举：统一真机与模拟两种实现。                                   // 与 WinRazer 的 Controller 枚举同构
enum Controller {                                                   // 控制器分支
    Real(HyperXController<RealTransport>),                          // 真机 HID
    Mock(HyperXController<MockTransport>),                          // 模拟设备
}                                                                   // 枚举结束

impl Controller {                                                   // 统一方法
    fn snapshot(&self) -> HeadsetSnapshot {                         // 取得快照
        match self {                                                // 分支
            Self::Real(c) => c.snapshot(),                          // 真机
            Self::Mock(c) => c.snapshot(),                          // 模拟
        }                                                           // match 结束
    }                                                               // snapshot 结束

    fn refresh(&mut self) -> Result<(), String> {                   // 刷新状态
        match self {                                                // 分支
            Self::Real(c) => c.refresh().map_err(|e| e.to_string()), // 真机
            Self::Mock(c) => c.refresh().map_err(|e| e.to_string()), // 模拟
        }                                                           // match 结束
    }                                                               // refresh 结束

    fn set_sleep_timer(&mut self, t: SleepTimer) -> Result<SleepTimer, String> { // 设置定时器
        match self {                                                // 分支
            Self::Real(c) => c.set_sleep_timer(t).map_err(|e| e.to_string()), // 真机
            Self::Mock(c) => c.set_sleep_timer(t).map_err(|e| e.to_string()), // 模拟
        }                                                           // match 结束
    }                                                               // set_sleep_timer 结束

    fn set_sidetone(&mut self, on: bool) -> Result<bool, String> {  // 设置侧音
        match self {                                                // 分支
            Self::Real(c) => c.set_sidetone(on).map_err(|e| e.to_string()), // 真机
            Self::Mock(c) => c.set_sidetone(on).map_err(|e| e.to_string()), // 模拟
        }                                                           // match 结束
    }                                                               // set_sidetone 结束

    fn set_voice_prompts(&mut self, on: bool) -> Result<bool, String> { // 设置语音提示
        match self {                                                // 分支
            Self::Real(c) => c.set_voice_prompts(on).map_err(|e| e.to_string()), // 真机
            Self::Mock(c) => c.set_voice_prompts(on).map_err(|e| e.to_string()), // 模拟
        }                                                           // match 结束
    }                                                               // set_voice_prompts 结束

    fn apply_saved(&mut self, cfg: &Config) {                       // 重连后恢复已保存设置
        let hs = &cfg.headset;                                      // 取出耳机设置
        match self {                                                // 分支
            Self::Real(c) => c.apply_saved(hs.sleep_timer, hs.sidetone, hs.voice_prompts), // 真机
            Self::Mock(c) => c.apply_saved(hs.sleep_timer, hs.sidetone, hs.voice_prompts), // 模拟
        }                                                           // match 结束
    }                                                               // apply_saved 结束
}                                                                   // impl 结束

/// 全局应用状态。                                                      // 由 Axum 线程、监听线程、托盘线程共享
pub struct AppState {                                               // 状态结构
    pub(crate) controller: Mutex<Controller>,                       // 耳机控制器（仅写路径与后台刷新持有）
    pub(crate) snapshot: RwLock<HeadsetSnapshot>,                   // 独立只读快照：GET /api/status 永不等待 HID IO
    pub config: Mutex<Config>,                                      // 全局配置
    pub write_lock: Mutex<()>,                                      // 串行化用户写入与监听刷新
    pub simulated: bool,                                            // 是否模拟模式
    pub standalone_cli: bool,                                       // 命令行诊断标记：强制跳过 DTS APO4
}                                                                   // 结构体结束

impl AppState {                                                     // 状态辅助
    /// 保存配置到磁盘。                                                // 供各写端点调用
    pub fn persist(&self) {                                         // 保存函数
        if let Err(e) = self.config.lock().unwrap().save() {        // 序列化并原子写
            log::warn!("Persist config failed: {e}");               // 记录失败
        }                                                           // 判断结束
    }                                                               // persist 结束
}                                                                   // impl 结束

/// 立即刷新耳机状态并发布到只读快照。                                    // 串行化 HID 访问，返回最新快照
fn refresh_now(state: &AppState) -> HeadsetSnapshot {                // 刷新入口
    let _g = state.write_lock.lock().unwrap();                      // 与用户写入串行
    let mut ctrl = state.controller.lock().unwrap();                // 控制器锁
    let _ = ctrl.refresh();                                         // 批量刷新（管道化）
    let snap = ctrl.snapshot();                                     // 取出最新快照
    drop(ctrl);                                                     // 先释放控制器锁
    drop(_g);                                                       // 再释放写锁
    *state.snapshot.write().unwrap() = snap.clone();                // 发布只读快照（无 HID 开销）
    snap                                                            // 返回快照
}                                                                   // refresh_now 结束

/// 将控制器当前快照发布到只读快照（写入硬件后调用）。                      // 不执行 HID 读取
fn publish_snapshot(state: &AppState, snap: HeadsetSnapshot) {      // 发布函数
    *state.snapshot.write().unwrap() = snap;                        // 覆盖快照
}                                                                   // publish_snapshot 结束

/// 构建 GET /api/status 的响应 DTO。                                   // 由主流程与托盘共用，保证文案一致
pub fn build_status(state: &AppState) -> StatusDto {                 // 构建函数
    let snap = state.snapshot.read().unwrap().clone();              // 只读快照（不触碰控制器锁与 HID）
    StatusDto {                                                     // 填充 DTO
        connected: snap.connected,                                  // 连接态
        battery_percent: snap.battery_percent,                      // 电量
        charging: snap.charging,                                    // 充电态
        sleep_timer: snap.sleep_timer.to_hardware(),                // 定时器分钟数
        sidetone: snap.sidetone,                                    // 侧音开关
        voice_prompts: snap.voice_prompts,                          // 语音提示
        simulated: !snap.real_device,                               // 模拟模式标记
        real_device: snap.real_device,                              // 真机标记
        model: snap.model,                                          // 型号文案
        smart_state: if snap.connected { "Connected".into() } else { "Disconnected".into() }, // 连接文案
    }                                                               // 返回
}                                                                   // build_status 结束

fn main() {                                                         // 入口
    let args = Args::parse();                                       // 解析参数
    init_logger();                                                  // 初始化极简文件日志
    if args.install_dts_driver || args.reinstall_dts_driver {       // 驱动安装的提权/强制子命令
        match driver::ensure_installed(true) {                      // 释放内嵌官方驱动并以 pnputil 安装
            Ok(msg) => log::info!("DTS 驱动安装成功: {msg}"),        // 成功
            Err(e) => log::warn!("DTS 驱动安装失败: {e}"),           // 失败
        }                                                           // 匹配结束
        return;                                                     // 子命令执行完即退出，不启动服务
    }                                                               // 判断结束
    if args.grant_dts_acl {                                         // 提权授权的静默子命令
        match eq::grant_access() {                                  // 提权子进程补充 ACL（已有权限则幂等返回）
            Ok(()) => log::info!("DTS APO write access granted"),   // 成功
            Err(e) => log::warn!("DTS APO grant failed: {e}"),       // 失败
        }                                                           // 判断结束
        return;                                                     // 子命令执行完即退出
    }                                                               // 判断结束

    let config = Config::load();                                    // 加载持久化配置
    let controller = match if args.simulate {                       // 选择传输实现
        Ok(Some(Controller::Mock(HyperXController::new(MockTransport::default())))) // 模拟
    } else {                                                        // 真机
        RealTransport::open().map(|opt| opt.map(|t| Controller::Real(HyperXController::new(t)))) // 真机 HID
    } {                                                             // 结果处理
        Ok(Some(c)) => c,                                           // 打开成功
        Ok(None) => {                                               // 未插入接收器：以模拟模式继续，保证 UI 可浏览
            log::warn!("HyperX receiver not found; running in simulation mode"); // 记录警告
            Controller::Mock(HyperXController::new(MockTransport::default())) // 回退模拟
        }                                                           // 未找到分支
        Err(e) => {                                                 // HID 打开错误
            log::error!("HID open failed ({e}); running in simulation mode"); // 记录错误
            Controller::Mock(HyperXController::new(MockTransport::default())) // 回退模拟
        }                                                           // 错误分支
    };                                                              // 控制器确定

    let state = Arc::new(AppState {                                 // 构造共享状态
        controller: Mutex::new(controller),                         // 控制器
        snapshot: RwLock::new(HeadsetSnapshot::default()),          // 独立只读快照（下方首次刷新填充）
        config: Mutex::new(config.clone()),                         // 配置
        write_lock: Mutex::new(()),                                 // 写锁
        simulated: args.simulate,                                   // 命令行模拟标记
        standalone_cli: args.standalone,                            // 命令行强制独立模式
    });                                                             // Arc 包装

    // 启动时立即刷新一次；仅当用户此前显式修改过耳机设置时才覆盖硬件，          // 避免首次运行擅自改动用户耳机的定时器/侧音/语音提示
    {                                                               // 作用域
        let _g = state.write_lock.lock().unwrap();                  // 持有写锁
        let mut ctrl = state.controller.lock().unwrap();            // 控制器锁
        let _ = ctrl.refresh();                                     // 首次刷新（批量管道化）
        let snap = ctrl.snapshot();                                 // 取得硬件当前值
        let mut cfg = state.config.lock().unwrap();                 // 配置写锁
        if snap.connected {                                         // 耳机已连接
            if cfg.headset_initialized {                            // 用户已保存过设置
                ctrl.apply_saved(&cfg);                             // 恢复定时器/侧音/语音提示
                let _ = ctrl.refresh();                             // 恢复后再刷新缓存
            } else {                                                // 首次运行：以硬件为准反向同步配置
                cfg.headset.sleep_timer = snap.sleep_timer;         // 记录当前定时器
                cfg.headset.voice_prompts = snap.voice_prompts;     // 记录当前语音提示
            }                                                       // 分支结束
        }                                                           // 判断结束
        drop(cfg);                                                  // 释放配置锁
        let final_snap = ctrl.snapshot();                           // 取得最终快照
        drop(ctrl);                                                 // 释放控制器锁
        drop(_g);                                                   // 释放写锁
        publish_snapshot(&state, final_snap);                       // 发布到独立只读快照
    }                                                               // 作用域结束
    // 开机启动统一由 WinHub 管理：清理旧版本程序遗留的 HKCU Run 自启项       // 不影响 WinHub 的自启设置
    startup::clear_legacy();                                        // 幂等删除 WinHyperX 自启项
    let shutdown = Arc::new(AtomicBool::new(false));                // 全局退出标志
    // 自动检测 DTS APO4：按 config.json 中用户上次设定主动下发真源，而非被 NGENUITY 的注册表状态反向覆盖
    let dts = if state.standalone_cli {                             // 命令行诊断是否强制跳过 APO
        log::info!("Audio backend: standalone (NGENUITY/DTS APO4 not used)"); // 记录模式
        eq::DtsState::default()                                     // 空 DTS 状态
    } else {
        driver::auto_install_on_startup(!args.simulate);             // 首次启用自动检查 EQ/DTS 驱动，缺失即静默安装官方 DTS APO4
        eq::migrate_legacy_gains();                                 // 启动时把旧 1 dB 刻度一次性迁移为 DTS 真实的 0.1 dB
        let probe = eq::read_state();                               // 先探测 APO 是否可用与当前 DTS 模式
        let (want_eq, want_gains, want_dts, has_intent) = {         // 取出用户上次在 WinHyperX 中的设定
            let cfg = state.config.lock().unwrap();                 // 配置读锁
            let gains = cfg.eq.normalized_gains();                  // 归一化 10 段
            let has_intent = cfg.eq.dts_enabled.is_some();          // 是否已经由用户显式设定过
            (cfg.eq.enabled, gains, cfg.eq.dts_enabled.unwrap_or(probe.dts_enabled), has_intent) // 目标值
        };                                                          // 释放锁
        if has_intent {                                             // 已有用户设定：主动恢复到 DTS APO 真源
            let patch = eq::DtsPatch {                              // 构造完整补丁
                eq_enabled: Some(want_eq),                          // EQ 开关
                gains_db: Some(want_gains),                         // 10 段增益
                dts_enabled: Some(want_dts),                        // DTS 空间音效
            };                                                      // 补丁结束
            if let Err(e) = eq::apply(&patch) {                     // 按 NGENUITY 时序激活并下发
                log::warn!("DTS APO 启动恢复失败: {e}");            // 后台补发会继续尝试
            }                                                       // 判断结束
        } else if let Err(e) = eq::apply(&eq::DtsPatch::default()) { // 首次启动：按当前真源激活 APO 绑定/OpMode
            log::warn!("DTS APO 激活失败: {e}");                    // 记录，后续请求会自动补发
        }                                                           // 判断结束
        let dts = eq::read_state();                                 // 读取当前 DTS APO 参数
        log::info!("DTS APO: available={} authorized={} mode={} eq={} dts={}", // 记录诊断信息
            dts.available, dts.authorized, dts.operating_mode, dts.eq_enabled, dts.dts_enabled); // 参数
        if !dts.available {                                         // 未安装 NGENUITY DTS 驱动
            log::info!("DTS APO not installed; auto-fallback to standalone mode"); // 记录自动降级
        }
        dts                                                         // 返回读取结果
    };                                                              // 模式分支结束
    if dts.available {                                              // 检测到 DTS APO
        let mut cfg = state.config.lock().unwrap();                 // 配置写锁
        let has_intent = cfg.eq.dts_enabled.is_some();              // 是否已有用户显式设定
        if !has_intent {                                            // 首次启动且用户尚未操作过：以真源初始化界面与持久化意图
            cfg.eq.enabled = dts.eq_enabled;                        // 同步 EQ 开关
            cfg.eq.gains_db = dts.gains_db.clone();                 // 同步 10 段增益
            if cfg.eq.gains_db.len() != EQ_BANDS { cfg.eq.gains_db.resize(EQ_BANDS, 0.0); } // 补齐段数
            cfg.eq.preset = preset_name(&dts.gains_db).to_string(); // 按真源增益反推预设名，保留高亮
            cfg.eq.dts_enabled = Some(dts.dts_enabled);             // 锁定首次真源为用户意图，防 NGENUITY 覆盖
        }                                                           // 判断结束
        drop(cfg);                                                  // 释放
        state.persist();                                            // 落盘
        let (seed_eq, seed_gains, seed_dts, seed_guid) = {           // 取最终用户意图作为漂移守卫基准
            let cfg = state.config.lock().unwrap();                 // 配置读锁
            (cfg.eq.enabled, cfg.eq.normalized_gains(), cfg.eq.dts_enabled.unwrap_or(dts.dts_enabled), dts.endpoint_guid.clone()) // 快照
        };                                                          // 释放锁
        eq::seed_last_applied(seed_eq, seed_gains, seed_dts, seed_guid); // 漂移守卫以用户意图为基准，而非 NGENUITY 的临时写入
        eq::spawn_drift_watchdog(Arc::clone(&shutdown));            // 后台每 2s 校验真源，托盘模式也能防回写
    }                                                               // 判断结束

    let url = format!("http://127.0.0.1:{}/", args.port);           // 本地 UI 地址
    spawn_monitor_thread(Arc::clone(&state));                       // 电量/连接监听线程
    spawn_battery_alert_thread(Arc::clone(&state), Arc::clone(&shutdown)); // 低电量 Toast 提醒线程

    let app = build_router(Arc::clone(&state));                     // 构造 Axum 路由
    let addr = format!("127.0.0.1:{}", args.port);                  // 监听地址
    let listener = match std::net::TcpListener::bind(&addr) {       // 先同步绑定以检测单实例
        Ok(l) => l,                                                 // 成功
        Err(_) => {                                                 // 端口已占用：已有实例在运行
            desktop::show_existing();                               // 唤醒已有窗口
            log::info!("WinHyperX already running; focusing existing window"); // 记录
            return;                                                 // 退出本进程
        }                                                           // 失败分支
    };                                                              // 绑定结束
    drop(listener);                                                 // 立即释放，交由 Axum 接管

    let _server_state = Arc::clone(&state);                         // 保留状态引用供服务生命周期
    let server_shutdown = Arc::clone(&shutdown);                    // 服务线程使用的退出标志
    std::thread::Builder::new().name("winhyperx-api".into()).spawn(move || { // 启动后端线程
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime"); // Tokio 运行时
        rt.block_on(async move {                                    // 异步服务主循环
            let listener = tokio::net::TcpListener::bind(&addr).await.expect("bind API port"); // 绑定端口
            let res = axum::serve(listener, app).await;             // 服务直到退出
            log::warn!("API serve exited: {res:?}");                // 记录异常退出
            server_shutdown.store(true, Ordering::Relaxed);         // 标记服务端结束
        });                                                         // block_on 结束
    }).expect("spawn API thread");                                  // 线程启动

    if !args.no_tray {                                              // 创建托盘图标与菜单
        tray::spawn(url.clone(), Arc::clone(&state), Arc::clone(&shutdown)).expect("spawn tray"); // 托盘线程
    }                                                               // 判断结束

    let background = args.tray_only;                                // 是否仅托盘启动（由 WinHub 托管传入 --tray-only）
    if let Err(e) = desktop::run(&url, "WinHyperX", !background, shutdown.clone()) { // 原生 UI 线程
        log::error!("Desktop window failed: {e}");                  // 记录错误
    }                                                               // 窗口运行结束
    log::info!("WinHyperX exited");                                 // 退出日志
}                                                                   // main 结束

/// 按 10 段增益反推预设名；与前端 PRESETS 保持一致，未命中则「自定义」。      // 启动同步真源时避免把已保存预设覆盖成「自定义」
fn preset_name(gains: &[f32]) -> &'static str {                      // 预设匹配
    const PRESETS: [(&str, [f32; EQ_BANDS]); 5] = [                  // 预设表
        ("平直", [0.0; EQ_BANDS]),                                  // 平直
        ("低音增强", [6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0]), // 低音
        ("人声清晰", [-2.0, -1.0, 0.0, 2.0, 3.0, 4.0, 2.0, 0.0, -1.0, -1.0]), // 人声
        ("竞技定位", [-2.0, -1.0, 0.0, 1.0, 1.0, 2.0, 3.0, 3.0, 2.0, 1.0]), // 竞技
        ("Harman 校正", [4.0, 3.0, 2.0, 0.0, -1.0, -1.0, 0.0, 1.0, 2.0, 1.0]), // Harman
    ];                                                              // 表结束
    if gains.len() != EQ_BANDS { return "自定义"; }                  // 段数不符
    for (name, values) in &PRESETS {                                // 逐个比对
        if gains.iter().zip(values.iter()).all(|(a, b)| (a - b).abs() < 0.01) { // 精确匹配
            return name;                                            // 返回预设名
        }                                                           // 判断结束
    }                                                               // 循环结束
    "自定义"                                                         // 未命中
}                                                                   // preset_name 结束

/// 构造 Axum 路由表。                                                  // 包含状态、设置、耳机控制、EQ 与内嵌静态资源
fn build_router(state: Arc<AppState>) -> Router {                    // 路由构造
    Router::new()                                                   // 空路由
        .route("/api/status", get(api_status))                      // 耳机实时状态
        .route("/api/settings", get(api_get_settings).put(api_put_settings)) // 全局设置
        .route("/api/headset", post(api_headset))                   // 耳机端硬件设置
        .route("/api/eq", get(api_get_eq).put(api_put_eq))          // EQ 设置
        .route("/api/eq/preset/save", put(api_save_preset))         // 保存当前曲线到指定预置
        .route("/api/eq/preset/reset", post(api_reset_preset))      // 恢复指定预置出厂设定
        .route("/api/eq/configure", post(api_configure_eq))         // 首次提权配置 APO
        .route("/api/driver/status", get(api_driver_status))        // 查询 DTS 驱动是否就绪
        .route("/api/driver/install", post(api_driver_install))     // 手动重试安装官方 DTS APO4 驱动
        .route("/api/refresh", post(api_refresh))                   // 立即刷新状态
        .route("/api/sim/battery", post(api_sim_battery))           // 模拟电量（仅模拟模式）
        .fallback(embedded::serve_asset)                            // 其余路径走内嵌静态资源
        .layer(axum::middleware::from_fn(|req: axum::extract::Request, next: axum::middleware::Next| async move {
            let mut resp = next.run(req).await;                     // 正常处理请求
            resp.headers_mut().insert(                              // 统一禁用缓存，保证轮询始终取到最新设备快照
                axum::http::header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("no-store"),   // 不缓存任何 API/静态响应
            );                                                      // 写入响应头
            resp                                                    // 返回响应
        }))                                                         // 无缓存中间件结束
        .layer(CorsLayer::new().allow_origin(Any).allow_methods(Any).allow_headers(Any)) // 本地允许跨域
        .with_state(state)                                          // 注入共享状态
}                                                                   // build_router 结束

/// GET /api/status                                                   // 返回耳机缓存快照
async fn api_status(State(state): State<Arc<AppState>>) -> Json<StatusDto> { // 处理器
    let dto = build_status(&state);                                  // 构建 DTO
    Json(dto)                                                        // 返回 DTO
}                                                                   // api_status 结束

/// GET /api/settings                                                 // 返回全局设置
async fn api_get_settings(State(state): State<Arc<AppState>>) -> Json<SettingsDto> { // 处理器
    let cfg = state.config.lock().unwrap();                         // 读取配置
    Json(SettingsDto {                                              // 构造 DTO
        low_battery_alert_percent: cfg.low_battery_alert_percent,   // 低电量阈值
    })                                                              // 返回
}                                                                   // api_get_settings 结束

/// PUT /api/settings                                                 // 更新低电量阈值（开机启动由 WinHub 统一管理）
async fn api_put_settings(                                          // 处理器
    State(state): State<Arc<AppState>>,                             // 共享状态
    Json(dto): Json<SettingsDto>,                                   // 请求体
) -> Json<ApiResult<Empty>> {                                       // 统一响应
    let mut cfg = state.config.lock().unwrap();                     // 配置写锁
    cfg.low_battery_alert_percent = dto.low_battery_alert_percent.min(100); // 阈值限幅，0 关闭
    drop(cfg);                                                      // 释放配置锁
    state.persist();                                                // 落盘
    Json(ApiResult::ok(Empty {}))                                   // 成功
}                                                                   // api_put_settings 结束

/// POST /api/headset                                                 // 写入耳机端设置并回读校验
async fn api_headset(                                               // 处理器
    State(state): State<Arc<AppState>>,                             // 共享状态
    Json(req): Json<HeadsetRequest>,                                // 请求体
) -> Json<ApiResult<StatusDto>> {                                   // 返回最新状态
    let _g = state.write_lock.lock().unwrap();                      // 与监听线程串行
    let mut ctrl = state.controller.lock().unwrap();                // 控制器写锁
    let mut changed = false;                                        // 本轮是否成功写入过耳机设置
    if let Some(timer) = req.sleep_timer {                          // 自动关机定时器
        let t = SleepTimer::from_hardware(timer);                   // 解码
        if let Err(e) = ctrl.set_sleep_timer(t) {                   // 写入硬件
            return Json(ApiResult::err(format!("设置自动关机失败: {e}"))); // 返回错误
        }                                                           // 判断结束
        state.config.lock().unwrap().headset.sleep_timer = t;       // 保存用于重连恢复
        changed = true;                                             // 标记已有用户显式写入
    }                                                               // 判断结束
    if let Some(on) = req.sidetone {                                // 侧音开关
        if let Err(e) = ctrl.set_sidetone(on) {                     // 写入硬件
            return Json(ApiResult::err(format!("设置侧音失败: {e}"))); // 返回错误
        }                                                           // 判断结束
        state.config.lock().unwrap().headset.sidetone = on;         // 保存
        changed = true;                                             // 标记已有用户显式写入
    }                                                               // 判断结束
    if let Some(on) = req.voice_prompts {                           // 语音提示开关
        if let Err(e) = ctrl.set_voice_prompts(on) {                // 写入硬件
            return Json(ApiResult::err(format!("设置语音提示失败: {e}"))); // 返回错误
        }                                                           // 判断结束
        state.config.lock().unwrap().headset.voice_prompts = on;    // 保存
        changed = true;                                             // 标记已有用户显式写入
    }                                                               // 判断结束
    let snap = ctrl.snapshot();                                     // 取得写入后的快照
    drop(ctrl);                                                     // 释放控制器锁
    if changed {                                                    // 仅成功写入后解除首次运行保护
        state.config.lock().unwrap().headset_initialized = true;    // 后续启动/重连才恢复用户设置
    }                                                               // 判断结束
    drop(_g);                                                       // 释放写锁
    publish_snapshot(&state, snap);                                 // 立即发布到只读快照
    state.persist();                                                // 落盘
    Json(ApiResult::ok(build_status(&state)))                       // 返回最新状态
}                                                                   // api_headset 结束

/// GET /api/eq                                                       // 返回 EQ/DTS 状态；无 NGENUITY 时自动处于独立模式
async fn api_get_eq(State(state): State<Arc<AppState>>) -> Json<EqDto> { // 处理器
    if !state.standalone_cli { eq::ensure_applied(); }              // 漂移守卫：第三方回写时自动恢复我们的 EQ/DTS
    Json(build_eq_dto(&state))                                      // 由后端模式构造
}                                                                   // api_get_eq 结束

/// 构造 EQ DTO：始终以 DTS APO4 真源为准；无驱动时明确标记 EQ 不可用，不再给假开关。 // GET 与 PUT 响应共用
fn build_eq_dto(state: &AppState) -> EqDto {                         // 辅助函数
    let cfg = state.config.lock().unwrap();                         // 读取配置
    let dts = if state.standalone_cli { eq::DtsState::default() } else { eq::read_state() }; // 诊断标记时跳过 APO
    let standalone = state.standalone_cli || !dts.available;        // 未装 DTS APO 时自动降级独立模式
    EqDto {                                                         // 构造 DTO
        enabled: if standalone { false } else { dts.eq_enabled },   // EQ 开关（无驱动恒为关）
        preamp_db: cfg.eq.preamp_db,                                // 兼容字段（DTS APO 不使用）
        gains_db: if standalone { vec![0.0; EQ_BANDS] } else { dts.gains_db.clone() }, // 10 段增益
        preset: if standalone { String::new() } else { cfg.eq.preset.clone() }, // 预设名（无驱动为空）
        dts_enabled: if standalone { false } else { dts.dts_enabled }, // 独立模式无 DTS Headphone:X
        dts_available: dts.available,                               // DTS APO 是否存在
        dts_authorized: dts.authorized,                             // 是否已授权写权限
        operating_mode: if standalone { "standalone".into() } else { dts.operating_mode }, // 当前运行模式
        standalone,                                                 // 自动降级标记
        presets: cfg.eq.effective_presets(),                        // 6 个预置当前有效设定（含用户保存修改）
        preset_defaults: default_presets(),                         // 6 个预置出厂初始设定
    }                                                               // 返回
}                                                                   // build_eq_dto 结束

/// PUT /api/eq                                                       // 直写 DTS APO4 真源并即时生效；无驱动时拒绝（不写本地假配置）
async fn api_put_eq(                                                // 处理器
    State(state): State<Arc<AppState>>,                             // 共享状态
    Json(dto): Json<EqDto>,                                         // 请求体
) -> Json<ApiResult<EqDto>> {                                       // 返回最新 EQ
    let gains: Vec<f32> = dto.gains_db.into_iter().take(EQ_BANDS).map(|g| g.clamp(-12.0, 12.0)).collect(); // 限幅
    let mut gains = gains;                                          // 可变长度
    gains.resize(EQ_BANDS, 0.0);                                    // 补齐 10 段
    if state.standalone_cli || !eq::read_state().available {        // 未检测到 DTS APO4 真源
        return Json(ApiResult::err("未检测到 NGENUITY DTS APO4 驱动，均衡器不可用（耳机 HID 控制仍正常）")); // 明确拒绝，避免假生效
    }                                                               // 判断结束
    let patch = eq::DtsPatch {                                      // 构造写入补丁
        eq_enabled: Some(dto.enabled),                              // EQ 开关
        gains_db: Some(gains.clone()),                              // 10 段增益
        dts_enabled: Some(dto.dts_enabled),                         // DTS 空间音效
    };                                                              // 补丁结束
    let applied = match eq::apply(&patch) {                         // 写 DTS APO 真源
        Ok(st) => st,                                               // 成功：取含端点 GUID 的最新状态
        Err(e) => return Json(ApiResult::err(format!("应用 DTS 音频设置失败: {e}"))), // 返回错误
    };                                                              // match 结束
    eq::set_intent(dto.enabled, gains.clone(), dto.dts_enabled, applied.endpoint_guid); // 登记用户意图供漂移守卫守护
    {                                                               // 作用域
        let mut cfg = state.config.lock().unwrap();                 // 配置写锁
        cfg.eq.enabled = dto.enabled;                               // 同步 EQ 开关
        cfg.eq.gains_db = gains;                                    // 同步增益
        cfg.eq.preset = dto.preset;                                 // 同步预设名
        cfg.eq.dts_enabled = Some(dto.dts_enabled);                 // 持久化 DTS 空间音效意图
        drop(cfg);                                                  // 释放
        state.persist();                                            // 落盘（同时清理旧版 audio_standalone 字段）
    }                                                               // 释放锁
    Json(ApiResult::ok(build_eq_dto(&state)))                       // 返回最新 EQ
}                                                                   // api_put_eq 结束

/// 归一化 10 段 EQ 增益（限幅 ±12 dB、长度不足补 0）。                    // 保存与写入共用
fn normalize_eq_gains(input: Vec<f32>) -> Vec<f32> {                // 归一化函数
    let mut gains: Vec<f32> = input.into_iter().take(EQ_BANDS).map(|g| g.clamp(-12.0, 12.0)).collect(); // 限幅
    gains.resize(EQ_BANDS, 0.0);                                    // 补齐 10 段
    gains                                                           // 返回
}                                                                   // normalize_eq_gains 结束

/// PUT /api/eq/preset/save                                           // 把当前 10 段曲线保存到指定预置，并同步 DTS APO 真源
async fn api_save_preset(                                           // 处理器
    State(state): State<Arc<AppState>>,                             // 共享状态
    Json(req): Json<PresetSaveRequest>,                             // 请求体
) -> Json<ApiResult<EqDto>> {                                       // 返回最新 EQ
    if default_preset_gains(&req.name).is_none() {                  // 未知预置拒绝
        return Json(ApiResult::err(format!("未知预置：{}", req.name))); // 返回错误
    }                                                               // 判断结束
    if state.standalone_cli || !eq::read_state().available {        // 未检测到 DTS APO4 真源
        return Json(ApiResult::err("未检测到 NGENUITY DTS APO4 驱动，均衡器不可用")); // 拒绝假保存
    }                                                               // 判断结束
    let gains = normalize_eq_gains(req.gains_db);                   // 归一化当前曲线
    let curr = eq::read_state();                                    // 读取当前 EQ/DTS 开关
    let patch = eq::DtsPatch {                                      // 构造写入补丁
        eq_enabled: Some(curr.eq_enabled),                          // 保持 EQ 开关
        gains_db: Some(gains.clone()),                              // 保存后的曲线同步生效
        dts_enabled: Some(curr.dts_enabled),                        // 保持 DTS 开关
    };                                                              // 补丁结束
    let applied = match eq::apply(&patch) {                         // 写 DTS APO 真源
        Ok(st) => st,                                               // 成功
        Err(e) => return Json(ApiResult::err(format!("保存预置失败: {e}"))), // 返回错误
    };                                                              // match 结束
    eq::set_intent(curr.eq_enabled, gains.clone(), curr.dts_enabled, applied.endpoint_guid); // 登记用户意图
    {                                                               // 作用域
        let mut cfg = state.config.lock().unwrap();                 // 配置写锁
        cfg.eq.presets.insert(req.name.clone(), gains.clone());     // 覆写预置定义（含「自定义」）
        cfg.eq.preset = req.name;                                   // 当前已保存为该预置
        cfg.eq.gains_db = gains;                                    // 同步当前增益
        cfg.eq.enabled = curr.eq_enabled;                           // 同步 EQ 开关
        cfg.eq.dts_enabled = Some(curr.dts_enabled);                // 同步 DTS 意图
        drop(cfg);                                                  // 释放
        state.persist();                                            // 落盘
    }                                                               // 释放锁
    Json(ApiResult::ok(build_eq_dto(&state)))                       // 返回最新 EQ
}                                                                   // api_save_preset 结束

/// POST /api/eq/preset/reset                                         // 恢复某个预置的出厂初始设定；当前生效时同步 DTS APO
async fn api_reset_preset(                                          // 处理器
    State(state): State<Arc<AppState>>,                             // 共享状态
    Json(req): Json<PresetResetRequest>,                            // 请求体
) -> Json<ApiResult<EqDto>> {                                       // 返回最新 EQ
    let Some(defaults) = default_preset_gains(&req.name) else {     // 查询出厂设定
        return Json(ApiResult::err(format!("未知预置：{}", req.name))); // 未知预置拒绝
    };                                                              // 判断结束
    let active = state.config.lock().unwrap().eq.preset == req.name; // 该预置是否当前生效
    if active && (state.standalone_cli || !eq::read_state().available) { // 生效中但无 DTS APO
        return Json(ApiResult::err("未检测到 NGENUITY DTS APO4 驱动，均衡器不可用")); // 拒绝
    }                                                               // 判断结束
    {                                                               // 作用域
        let mut cfg = state.config.lock().unwrap();                 // 配置写锁
        cfg.eq.presets.remove(&req.name);                           // 删除用户覆盖，回退出厂值
        drop(cfg);                                                  // 释放
        state.persist();                                            // 落盘
    }                                                               // 释放锁
    if active {                                                     // 当前生效则需要同步真源
        let curr = eq::read_state();                                // 当前 EQ/DTS 开关
        let patch = eq::DtsPatch {                                  // 构造恢复补丁
            eq_enabled: Some(curr.eq_enabled),                      // 保持 EQ 开关
            gains_db: Some(defaults.clone()),                       // 出厂 10 段
            dts_enabled: Some(curr.dts_enabled),                    // 保持 DTS 开关
        };                                                          // 补丁结束
        let applied = match eq::apply(&patch) {                     // 写 DTS APO 真源
            Ok(st) => st,                                           // 成功
            Err(e) => return Json(ApiResult::err(format!("重置预置失败: {e}"))), // 返回错误
        };                                                          // match 结束
        eq::set_intent(curr.eq_enabled, defaults.clone(), curr.dts_enabled, applied.endpoint_guid); // 登记意图
        let mut cfg = state.config.lock().unwrap();                 // 配置写锁
        cfg.eq.gains_db = defaults;                                 // 同步当前增益
        cfg.eq.enabled = curr.eq_enabled;                           // 同步 EQ 开关
        cfg.eq.dts_enabled = Some(curr.dts_enabled);                // 同步 DTS 意图
        drop(cfg);                                                  // 释放
        state.persist();                                            // 落盘
    }                                                               // 判断结束
    Json(ApiResult::ok(build_eq_dto(&state)))                       // 返回最新 EQ
}                                                                   // api_reset_preset 结束

/// POST /api/eq/configure                                            // 一次性授予当前用户对 DTS APO 键的写权限
async fn api_configure_eq(State(state): State<Arc<AppState>>) -> Json<ApiResult<Empty>> { // 处理器
    if state.standalone_cli || !eq::read_state().available {        // 未检测到 DTS APO
        return Json(ApiResult::err("未检测到 NGENUITY / DTS 驱动，无需授权")); // 返回提示
    }                                                               // 判断结束
    match eq::grant_access() {                                      // 先尝试直接授权（已具备写权限则成功）
        Ok(()) => Json(ApiResult::ok(Empty {})),                    // 直接成功
        Err(e) => {                                                 // 记录失败原因后再决定是否提权
            log::warn!("grant_access failed: {e}");                 // 日志
            match eq::elevate_grant() {                             // 权限不足：请求 UAC 提权一次
                Ok(()) => Json(ApiResult::ok(Empty {})),            // 已发起提权
                Err(err) => Json(ApiResult::err(err)),              // 用户取消或失败
            }                                                       // 提权分支结束
        }                                                           // 授权失败分支结束
    }                                                               // 判断结束
}                                                                   // api_configure_eq 结束

/// GET /api/driver/status                                            // 查询官方 DTS APO4 驱动是否就绪
async fn api_driver_status() -> Json<serde_json::Value> {           // 处理器
    Json(serde_json::json!({ "installed": driver::driver_ready() })) // 返回布尔状态
}                                                                   // api_driver_status 结束

/// POST /api/driver/install                                          // 手动重试安装驱动（首次启动失败时的兜底入口）
async fn api_driver_install(                                        // 处理器
    State(state): State<Arc<AppState>>,                             // 共享状态
) -> Json<ApiResult<Empty>> {                                       // 统一响应
    if state.standalone_cli {                                       // 诊断模式拒绝
        return Json(ApiResult::err("当前处于独立诊断模式，未启用 DTS 驱动")); // 返回提示
    }                                                               // 判断结束
    let result = tokio::task::spawn_blocking(|| driver::ensure_installed(false)) // 阻塞安装放入专用线程池
        .await                                                      // 等待完成
        .map_err(|e| e.to_string()).and_then(|r| r);                // 合并 JoinError 与安装错误
    match result {                                                  // 结果处理
        Ok(_msg) => Json(ApiResult::ok(Empty {})),                  // 安装完成或本就已就绪
        Err(e) => { log::warn!("手动安装 DTS 驱动失败: {e}"); Json(ApiResult::err(e)) } // 返回失败原因
    }                                                               // 匹配结束
}                                                                   // api_driver_install 结束

/// POST /api/refresh                                                 // 立即刷新耳机状态
async fn api_refresh(State(state): State<Arc<AppState>>) -> Json<ApiResult<StatusDto>> { // 处理器
    let _ = refresh_now(&state);                                    // 批量管道化刷新并发布快照
    Json(ApiResult::ok(build_status(&state)))                       // 返回
}                                                                   // api_refresh 结束

/// POST /api/sim/battery                                             // 仅模拟模式：设置模拟电量与充电态，便于验证低电量提醒
async fn api_sim_battery(                                           // 处理器
    State(state): State<Arc<AppState>>,                             // 共享状态
    Json(req): Json<serde_json::Value>,                             // 原始 JSON（battery_raw / charging）
) -> Json<ApiResult<StatusDto>> {                                   // 响应
    let mut ctrl = state.controller.lock().unwrap();                // 控制器锁
    if let Controller::Mock(c) = &mut *ctrl {                       // 仅模拟模式允许
        if let Some(v) = req.get("battery_raw").and_then(|v| v.as_u64()) { // 电量原始值
            c.transport_mut().battery_percent = v.min(100) as u8;   // 限幅
        }                                                           // 判断结束
        if let Some(v) = req.get("charging").and_then(|v| v.as_bool()) { // 充电态
            c.transport_mut().charging = v;                         // 设置
        }                                                           // 判断结束
        if let Some(v) = req.get("connected").and_then(|v| v.as_bool()) { // 连接态
            c.transport_mut().connected = v;                        // 设置
        }                                                           // 判断结束
        let _ = c.refresh();                                        // 同步快照
        let snap = c.snapshot();                                    // 取出快照
        drop(ctrl);                                                 // 释放锁
        publish_snapshot(&state, snap);                             // 发布只读快照
        return Json(ApiResult::ok(build_status(&state)));           // 返回状态
    }                                                               // 模拟分支结束
    drop(ctrl);                                                     // 释放锁
    Json(ApiResult::err("仅模拟模式支持此接口"))                       // 真机拒绝
}                                                                   // api_sim_battery 结束

/// 耳机状态监听线程：每 2 秒批量管道化刷新全部只读状态；每 60 秒全量同步配置； // 检测重连后延迟 2 秒恢复用户设置
fn spawn_monitor_thread(state: Arc<AppState>) {                     // 启动函数
    std::thread::Builder::new().name("winhyperx-monitor".into()).spawn(move || { // 命名线程
        let mut tick = 0usize;                                      // 循环计数
        let mut was_connected = state.snapshot.read().unwrap().connected; // 上次连接态（读独立快照，无 HID 开销）
        loop {                                                      // 常驻循环
            std::thread::sleep(Duration::from_secs(2));             // 2 秒一次，比原 5 秒更及时且单次仅约 200ms
            tick += 1;                                              // 计数加一
            // refresh_now 内部写锁与控制器锁在返回前必然释放，并发布只读快照 // 避免同线程重复加锁自死锁
            let snap = refresh_now(&state);                         // 批量刷新并发布快照
            let connected = snap.connected;                         // 取出当前连接态
            if connected && !was_connected {                        // 检测到新连接/开机
                let cfg = state.config.lock().unwrap().clone();     // 复制配置避免持锁睡眠
                if cfg.headset_initialized {                        // 仅用户显式改过设置才自动恢复
                    log::info!("Headset connected; restoring saved settings after 2s"); // 记录
                    std::thread::sleep(Duration::from_secs(2));     // 等待固件初始化完成（社区踩坑点）
                    let _g2 = state.write_lock.lock().unwrap();     // 重新获取锁
                    let mut ctrl2 = state.controller.lock().unwrap(); // 重新获取控制器
                    ctrl2.apply_saved(&cfg);                        // 恢复定时器/侧音/语音提示
                    let _ = ctrl2.refresh();                        // 同步缓存
                    let restored = ctrl2.snapshot();                // 取得恢复后快照
                    drop(ctrl2);                                    // 释放控制器锁
                    drop(_g2);                                      // 释放写锁
                    publish_snapshot(&state, restored);             // 发布恢复后快照
                } else {                                            // 首次运行：以硬件当前值为准同步配置
                    log::info!("Headset connected; adopting hardware settings without overwrite"); // 记录
                    let mut c = state.config.lock().unwrap();       // 配置写锁
                    c.headset.sleep_timer = snap.sleep_timer;       // 同步定时器
                    c.headset.voice_prompts = snap.voice_prompts;   // 同步语音提示
                    drop(c);                                        // 释放
                    state.persist();                                // 落盘
                }                                                   // 分支结束
            } else if tick % 30 == 0 {                              // 每 60 秒（2s × 30）持久化一次缓存状态
                let mut cfg = state.config.lock().unwrap();         // 配置锁
                cfg.headset.sleep_timer = snap.sleep_timer;         // 同步用户可能从耳机物理按键改过的定时器
                cfg.headset.voice_prompts = snap.voice_prompts;     // 同步语音提示
                drop(cfg);                                          // 释放
                state.persist();                                    // 落盘
            }                                                       // 分支结束
            was_connected = connected;                              // 更新连接态（无需再次加锁）
        }                                                           // 循环结束
    }).expect("spawn monitor thread");                              // 启动
}                                                                   // spawn_monitor_thread 结束

/// 低电量提醒线程：读取缓存电量与阈值，命中时弹 win11 Toast。                  // 不增加 HID 读取次数；单次提醒 + 60 秒防抖
fn spawn_battery_alert_thread(state: Arc<AppState>, shutdown: Arc<AtomicBool>) { // 启动函数
    std::thread::Builder::new().name("winhyperx-battery-alert".into()).spawn(move || { // 命名线程
        let mut alert_active = false;                               // 本轮低电量是否已提醒
        let mut last_alert = Instant::now() - Duration::from_secs(3600); // 首次可立即提醒
        while !shutdown.load(Ordering::Relaxed) {                   // 主循环
            std::thread::sleep(Duration::from_secs(2));             // 每 2 秒检查一次缓存
            let snap = state.snapshot.read().unwrap().clone();      // 读取独立只读快照（零 HID 开销）
            let threshold = state.config.lock().unwrap().low_battery_alert_percent; // 阈值
            let is_low = threshold > 0 && snap.connected && !snap.charging // 已连接、未充电且电量不高于阈值
                && snap.battery_percent <= threshold;               // 低电量判定
            if !is_low {                                            // 未命中：充电或回升后重新武装
                alert_active = false;                               // 重置本轮标记
                continue;                                           // 继续下一轮
            }                                                       // 判断结束
            if !alert_active && last_alert.elapsed() >= Duration::from_secs(60) { // 本轮未提醒且过冷却
                alert_active = true;                                // 标记已提醒
                last_alert = Instant::now();                        // 记录时刻
                let body = format!("{} 当前电量 {}%，低于提醒阈值 {}%，请及时充电。", // 正文
                    snap.model, snap.battery_percent, threshold);   // 设备名/电量/阈值
                log::info!("Low battery detected: {body}");         // 写日志便于验证
                tray::show_low_battery_balloon("WinHyperX 低电量提醒", &body); // 弹出任务栏 Toast
            }                                                       // 提醒判断结束
        }                                                           // 循环结束
    }).expect("spawn battery alert thread");                       // 启动
}                                                                   // spawn_battery_alert_thread 结束

/// 极简文件日志器：仅写 %APPDATA%\HyperXAlpha\winhyperx.log，不依赖 env_logger 减小单 EXE。 // 与 WinRazer 同策略
fn init_logger() {                                                  // 初始化函数
    let dir = Config::path().parent().map(std::path::Path::to_path_buf).unwrap_or_else(std::env::temp_dir); // 日志目录
    let _ = std::fs::create_dir_all(&dir);                          // 确保目录存在
    let log_path = dir.join("winhyperx.log");                       // 日志文件路径
    let _ = log::set_boxed_logger(Box::new(FileLogger(log_path)));  // 注册全局 logger
    log::set_max_level(log::LevelFilter::Info);                     // 记录 Info 及以上
}                                                                   // init_logger 结束

struct FileLogger(std::path::PathBuf);                              // 文件日志器

impl log::Log for FileLogger {                                      // Log trait 实现
    fn enabled(&self, _: &log::Metadata) -> bool { true }           // 全部级别允许
    fn log(&self, record: &log::Record) {                           // 写一行日志
        let line = format!("{} [{}] {}\n",                          // 行格式
            chrono_local_time(), record.level(), record.args());    // 时间/级别/内容
        use std::io::Write;                                         // Write trait
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.0) { // 追加打开
            let _ = f.write_all(line.as_bytes());                   // 写入
        }                                                           // 打开判断结束
    }                                                               // log 结束
    fn flush(&self) {}                                              // 无需缓冲
}                                                                   // impl 结束

/// 本地时间字符串（HH:MM:SS，避免引入 chrono 依赖）。                     // 用于日志行首
fn chrono_local_time() -> String {                                  // 时间函数
    use windows::Win32::System::SystemInformation::GetLocalTime;    // Win32 本地时间 API
    let st = unsafe { GetLocalTime() };                             // 直接返回 SYSTEMTIME
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)  // 格式化
}                                                                   // chrono_local_time 结束

/// 迁移清理：开机启动现由 WinHub 统一管理，删除旧版遗留的 HKCU Run 项。       // 不创建任何自启项
mod startup {                                                       // 清理模块
    use windows::core::PCWSTR;                                      // 宽字符指针
    use windows::Win32::{
        Foundation::WIN32_ERROR,                                    // 错误码
        System::Registry::{RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_ALL_ACCESS}, // 注册表 API
    };                                                              // 引入结束

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run"; // 自启键路径
    const LEGACY_NAME: &str = "WinHyperX";                          // 旧版自启项名

    /// 幂等删除旧自启项（不存在则忽略）。                                  // 避免与 WinHub 的统一自启重复
    pub fn clear_legacy() {                                         // 清理函数
        let mut key = HKEY::default();                              // 注册表句柄
        let path: Vec<u16> = RUN_KEY.encode_utf16().chain(std::iter::once(0)).collect(); // 键路径
        let opened = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()), None, KEY_ALL_ACCESS, &mut key) }; // 打开
        if opened != WIN32_ERROR(0) { return; }                     // 键不存在或无法打开：直接返回
        let name: Vec<u16> = LEGACY_NAME.encode_utf16().chain(std::iter::once(0)).collect(); // 值名
        unsafe { let _ = RegDeleteValueW(key, PCWSTR(name.as_ptr())); } // 删除旧项，忽略不存在
        unsafe { let _ = RegCloseKey(key); }                        // 关闭句柄
    }                                                               // clear_legacy 结束
}                                                                   // startup 模块结束
