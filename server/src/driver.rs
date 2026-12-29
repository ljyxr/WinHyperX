// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// 首次启动自动检测并安装 HyperX 官方 DTS APO4 音频驱动。             // 载荷来自 NGENUITY MSIX 内已签名的 Assets\Native\AudioDTS
// 驱动由 3 个 INF 组成，与 NGENUITY 完全相同顺序通过 pnputil 安装：    // ext → service → apo4x
// 无需先安装或运行 NGENUITY；仅在缺失驱动时请求一次 UAC 授权。         // 已安装时零开销、零弹窗

use flate2::read::GzDecoder;                                       // gzip 解压（flate2 已在依赖中）
use std::fs::{self, File};                                         // 释放驱动文件到磁盘
use std::io::{Read, Write};                                        // 读取 tar.gz 与写入载荷
use std::os::windows::process::CommandExt;                         // Command::creation_flags（隐藏控制台）
use std::path::{Path, PathBuf};                                    // 路径处理
use std::process::Command;                                         // 调用系统 pnputil / sc
use std::thread;                                                   // 等待驱动安装完成
use std::time::{Duration, Instant};                                // 轮询超时控制
use windows::Win32::Foundation::HANDLE;                            // 进程令牌句柄
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY}; // 管理员权限检测
use windows::Win32::System::Services::{OpenSCManagerW, OpenServiceW, StartServiceW, CloseServiceHandle, SC_MANAGER_CONNECT, SERVICE_START}; // 直接启动 DTS 服务
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken}; // 当前进程与令牌打开

/// 内嵌的官方 DTS APO4 驱动包（tar.gz，含 3 组 INF/CAT + DLL + 服务 + 各型号 OEM 配置）。 // 约 3.8 MB
const DRIVER_GZ: &[u8] = include_bytes!("../../driver/audio_dts.tar.gz"); // 编译期内嵌进单 EXE
/// 驱动安装顺序：OEM 扩展 → DTS 服务 → APO4x 音频处理组件。              // 与 NGENUITY setupapi.dev.log 完全一致
const INF_ORDER: &[&str] = &[                                      // 安装顺序表
    "dtshpxv2_hyperx_ext.inf",                                     // 设备 OEM 参数扩展
    "dtshpxv2apo4xservice.inf",                                    // DtsHPXV2Apo4Service 服务
    "dtsapo4xhpxv2x64.inf",                                        // APO4x 音频效果组件
];                                                                 // 顺序表结束
/// 驱动安装后的系统目录（用于快速判断驱动文件是否已就位）。               // %windir%\system32\DTS\HP\APO4x
const SYSTEM_APO4: &str = r"C:\Windows\System32\DTS\HP\APO4x";     // 系统驱动目录
/// 隐藏子窗口标志：CREATE_NO_WINDOW，避免安装驱动时弹出 cmd 黑框。        // 用户要求启动时无命令行窗口
const CREATE_NO_WINDOW: u32 = 0x0800_0000;                         // Win32 进程创建标志

/// 驱动解压后的本地缓存目录。                                          // 与单 EXE 一同维护，失败可安全删除重建
pub fn driver_dir() -> PathBuf {                                   // 目录函数
    let base = std::env::var_os("LOCALAPPDATA")                    // 优先读取 LOCALAPPDATA
        .map(PathBuf::from)                                        // 转为路径
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows\Temp"));     // 兜底临时目录
    base.join("HyperXAlpha").join("driver").join("AudioDTS")       // 拼接驱动目录
}                                                                   // 目录函数结束

/// 当前进程是否已获得管理员提权。                                      // pnputil 安装驱动必须具备管理员权限
pub fn is_elevated() -> bool {                                     // 提权检测
    unsafe {                                                       // Win32 API
        let mut token = HANDLE::default();                         // 令牌句柄
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() { return false; } // 打开失败视为非管理员
        let mut elevation = TOKEN_ELEVATION::default();            // 提权状态结构
        let mut len = 0u32;                                        // 输出长度
        let ok = GetTokenInformation(                              // 查询令牌提权状态
            token,                                                 // 当前进程令牌
            TokenElevation,                                        // 查询类型：是否提权
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),  // 接收缓冲区
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,         // 缓冲区大小
            &mut len,                                              // 实际写入长度
        ).is_ok() && elevation.TokenIsElevated != 0;               // 读取成功且为提升令牌
        ok                                                         // 返回结果
    }                                                               // unsafe 结束
}                                                                   // 提权检测结束

/// 驱动核心文件是否已存在于系统目录。                                  // 快速判定，避免每次做昂贵的注册表枚举
fn system_driver_present() -> bool {                               // 系统文件检测
    Path::new(SYSTEM_APO4).join("dtscnt64.dll").is_file()          // COM 控制器
        && Path::new(SYSTEM_APO4).join("dtsapo64.dll").is_file()   // APO 音频处理 DLL
        && Path::new(SYSTEM_APO4).join("DtsHPXV2Apo4Service.exe").is_file() // DTS 服务程序
}                                                                   // 检测结束

/// EQ/DTS 驱动是否完整可用：系统文件就位 + 耳机端点 APO 注册表键已生成。    // 作为是否需要自动安装的唯一判据
pub fn driver_ready() -> bool {                                    // 就绪检测
    system_driver_present() && crate::eq::read_state().available   // 文件与端点注册缺一不可
}                                                                   // 就绪检测结束

/// 将内嵌 tar.gz 解压到 %LOCALAPPDATA%\HyperXAlpha\driver\AudioDTS。   // 内容幂等，载荷变化才重新释放
fn extract_driver() -> Result<PathBuf, String> {                   // 解压函数
    let dir = driver_dir();                                        // 目标目录
    let marker = dir.join(".payload_size");                        // 载荷版本标记（记录 gzip 字节数）
    let expected = DRIVER_GZ.len().to_string();                    // 当前内嵌载荷指纹
    if marker.is_file()                                            // 标记已存在
        && fs::read_to_string(&marker).unwrap_or_default().trim() == expected // 且版本一致
        && dir.join("dtsapo4xhpxv2x64.inf").is_file() {            // 关键 INF 存在
        return Ok(dir);                                            // 直接复用缓存
    }                                                               // 判断结束
    let _ = fs::remove_dir_all(&dir);                              // 版本变化时清理旧缓存
    fs::create_dir_all(&dir).map_err(|e| format!("创建驱动缓存目录失败: {e}"))?; // 新建目录
    let mut tar = GzDecoder::new(DRIVER_GZ);                       // gzip 解码器
    let mut raw = Vec::new();                                      // 完整 tar 字节
    tar.read_to_end(&mut raw).map_err(|e| format!("解压驱动载荷失败: {e}"))?; // 解压
    let mut off = 0usize;                                          // tar 块偏移
    while off + 512 <= raw.len() {                                 // 逐块扫描 512 字节头
        let header = &raw[off..off + 512];                         // 当前块头
        if header.iter().all(|&b| b == 0) { break; }               // 全零块表示 tar 结束
        let cstr = |slice: &[u8]| -> String {                      // 读取定长零结尾字符串
            let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len()); // 找结尾
            String::from_utf8_lossy(&slice[..end]).to_string()     // 转字符串
        };                                                         // 闭包结束
        let name = cstr(&header[0..100]);                          // 文件名（ustar 标准短名）
        let prefix = cstr(&header[345..500]);                      // 可选目录前缀
        let full = if prefix.is_empty() { name } else { format!("{prefix}/{name}") }; // 合并完整路径
        let size = usize::from_str_radix(cstr(&header[124..136]).trim(), 8).unwrap_or(0); // 八进制文件大小
        let kind = header[156];                                    // 条目类型：'0'=普通文件，'5'=目录
        off += 512;                                                // 跳过头块
        if off + size > raw.len() { return Err("驱动包 tar 数据截断".into()); } // 防越界
        let data = &raw[off..off + size];                          // 文件内容
        off += (size + 511) / 512 * 512;                           // 按 512 对齐跳过数据与填充
        if kind != b'0' { continue; }                              // 仅提取普通文件
        let rel = full.trim_start_matches('/');                    // 去掉前导斜杠
        if !rel.starts_with("AudioDTS/") || rel.contains("..") { continue; } // 安全校验：仅允许 AudioDTS 内路径
        let target = dir.join(rel.trim_start_matches("AudioDTS/")); // 映射到缓存目录
        if let Some(parent) = target.parent() { fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?; } // 建父目录
        let mut f = File::create(&target).map_err(|e| format!("写入 {} 失败: {e}", target.display()))?; // 创建文件
        f.write_all(data).map_err(|e| format!("写入 {} 失败: {e}", target.display()))?; // 写内容
    }                                                               // 循环结束
    fs::write(&marker, expected).map_err(|e| format!("写入驱动标记失败: {e}"))?; // 记录版本
    Ok(dir)                                                        // 返回解压目录
}                                                                   // 解压函数结束

/// 隐藏窗口执行一条系统命令并返回 stdout/stderr 合并输出。              // 用于 pnputil 与 sc，不弹黑框
fn run_hidden(program: &str, args: &[&str]) -> Result<String, String> { // 执行函数
    let output = Command::new(program)                             // 构造子进程
        .args(args)                                                // 传入参数
        .creation_flags(CREATE_NO_WINDOW)                          // 不显示控制台窗口
        .output()                                                  // 捕获输出
        .map_err(|e| format!("启动 {program} 失败: {e}"))?;         // 启动错误
    let text = format!("{}{}",                                     // 合并输出
        String::from_utf8_lossy(&output.stdout),                   // 标准输出
        String::from_utf8_lossy(&output.stderr));                  // 标准错误
    if output.status.success() { Ok(text) }                        // 成功返回文本
    else { Err(format!("{program} {} 失败({}): {}", args.join(" "), output.status, text.trim())) } // 失败带诊断
}                                                                   // 执行函数结束

/// 以管理员权限安装 3 个官方 INF 并触发设备重新枚举。                  // 仅在提权子进程中调用
fn install_elevated(dir: &Path) -> Result<(), String> {             // 安装函数
    for inf in INF_ORDER {                                         // 按 NGENUITY 顺序逐个安装
        let path = dir.join(inf);                                  // INF 完整路径
        if !path.is_file() { return Err(format!("驱动包缺少 {inf}")); } // 载荷完整性检查
        let arg = path.to_string_lossy().into_owned();             // 转命令行字符串
        match run_hidden("pnputil", &["-a", &arg, "-i"]) {          // 添加并立即安装驱动
            Ok(out) => log::info!("DTS 驱动安装 {inf}: {}", out.lines().next().unwrap_or("ok").trim()), // 成功
            // 259 = ERROR_NO_MORE_ITEMS：驱动已在存储中且当前没有需要更新的设备，属幂等成功
            Err(e) if e.contains("exit code: 259") => log::info!("DTS 驱动 {inf} 已就位，无需重复安装"), // 幂等
            Err(e) => return Err(e),                                // 其他错误如实上报
        }                                                           // 匹配结束
    }                                                               // 循环结束
    unsafe {                                                       // 通过 SCM API 启动服务，避免外部控制台命令与黑框
        if let Ok(mgr) = OpenSCManagerW(None, None, SC_MANAGER_CONNECT) { // 连接服务管理器
            if let Ok(svc) = OpenServiceW(mgr, windows::core::w!("DtsHPXV2Apo4Service"), SERVICE_START) { // 打开服务
                let _ = StartServiceW(svc, None);                   // 启动（已在运行时返回 ALREADY_RUNNING，忽略）
                let _ = CloseServiceHandle(svc);                    // 关闭服务句柄
            }                                                       // 判断结束
            let _ = CloseServiceHandle(mgr);                        // 关闭管理器句柄
        }                                                           // 判断结束
    }                                                               // unsafe 结束
    // 触发 PnP 重新枚举，让已将耳机端点挂上 DTS APO4；比重启 Audiosrv 更温和、不会中断其他音频
    let _ = run_hidden("pnputil", &["/scan-devices"]);              // 扫描新硬件
    for _ in 0..12 {                                               // 最多等待 6 秒让 APO 注册表块生成
        if driver_ready() { return Ok(()); }                       // 已就绪即返回
        thread::sleep(Duration::from_millis(500));                 // 等待枚举完成
    }                                                               // 等待结束
    Err("驱动已安装但耳机端点 APO 尚未就绪，请重新插拔耳机或重启音频服务".into()) // 超时诊断
}                                                                   // 安装函数结束

/// 以管理员权限重启自身执行隐藏的 `--install-dts-driver` 子命令。       // SW_HIDE=0，仅弹系统 UAC，无 cmd 黑框
fn elevate_install() -> Result<(), String> {                       // 提权函数
    #[link(name = "shell32")]                                      // ShellExecuteW 位于 shell32.dll
    extern "system" {                                              // 系统函数声明
        fn ShellExecuteW(hwnd: isize, operation: *const u16, file: *const u16, parameters: *const u16, directory: *const u16, show_cmd: i32) -> isize; // 声明
    }                                                              // 声明结束
    let exe = std::env::current_exe().map_err(|e| e.to_string())?; // 当前单 EXE 路径
    let op: Vec<u16> = "runas\0".encode_utf16().collect();         // 请求管理员授权
    let file: Vec<u16> = exe.to_string_lossy().encode_utf16().chain(Some(0)).collect(); // 可执行文件宽字符
    let args: Vec<u16> = "--install-dts-driver\0".encode_utf16().collect(); // 安装子命令参数
    let ret = unsafe { ShellExecuteW(0, op.as_ptr(), file.as_ptr(), args.as_ptr(), std::ptr::null(), 0) }; // 静默提权
    if ret <= 32 { return Err(format!("需要管理员授权安装 DTS 驱动（ShellExecuteW={ret}）")); } // 用户取消或失败
    Ok(())                                                         // 已发起提权
}                                                                   // 提权函数结束

/// 确保 EQ/DTS 驱动已安装；缺失时自动解压官方载荷并提权安装。           // 已安装时仅做极轻的文件存在性检查
pub fn ensure_installed(force: bool) -> Result<String, String> {   // 入口函数
    if !force && driver_ready() { return Ok("已安装".into()); }    // 驱动已就绪，零开销返回
    let dir = extract_driver()?;                                   // 释放内嵌驱动包
    if is_elevated() {                                             // 当前已是管理员
        install_elevated(&dir)?;                                   // 直接静默安装
        return Ok("DTS APO4 驱动安装完成".into());                 // 返回结果
    }                                                               // 判断结束
    elevate_install()?;                                            // 拉起一次 UAC 提权子进程
    let deadline = Instant::now() + Duration::from_secs(45);       // 给用户 UAC 确认与安装留足时间
    while Instant::now() < deadline {                              // 轮询驱动状态
        if driver_ready() { return Ok("DTS APO4 驱动安装完成".into()); } // 安装成功
        thread::sleep(Duration::from_millis(500));                 // 半秒间隔
    }                                                               // 轮询结束
    Err("DTS 驱动安装未完成（UAC 可能被取消），可在设置中点击「安装音频驱动」重试".into()) // 超时诊断
}                                                                   // 入口函数结束

/// 首次启用时自动检查并安装驱动：仅在真机模式下执行。                  // 已安装时仅做轻量检测；缺失时请求一次 UAC 并等待完成
pub fn auto_install_on_startup(enabled: bool) {                    // 启动钩子
    if !enabled { return; }                                        // 模拟/诊断模式跳过
    match ensure_installed(false) {                                // 执行检测/按需安装
        Ok(msg) => log::info!("DTS APO4 驱动检测: {msg}"),          // 已就绪或安装成功
        Err(e) => log::warn!("DTS APO4 首次自动安装未完成: {e}"),   // 用户取消 UAC 或安装失败，不阻断软件启动
    }                                                              // 匹配结束
}                                                                   // 启动钩子结束
