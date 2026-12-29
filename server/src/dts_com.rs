// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// DTS APO4 官方 COM 控制通道：与 HyperX NGENUITY 2.39 同源同序实现。      // 位于 C:\Windows\System32\DTS\HP\APO4x\dtscnt64.dll
// 反汇编 NGenuity2Helper.exe (HeadsetDTSHeadset.cs) 得到真实链路：        // BindAPO → SetCurrentOperationMode → SetSFXGEQEnabled → SetSFXGEQBands
// InitializeSystem("") + GetEndpointFromDevice(GUID) + 关闭自动内容模式 +   // 显式 set_OpMode + 每个控件写入后 Sleep(10ms)

use std::ffi::c_void;                                              // COM 裸接口指针
use std::sync::{mpsc, Mutex, OnceLock};                            // 常驻 COM 工作线程通道与一次性初始化
use std::thread;                                                   // 控件间 10ms 节拍（NGENUITY 同源）
use std::time::Duration;                                           // 节拍时长
use windows::core::{BSTR, GUID};                                   // COM 字符串与 GUID
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED}; // COM 初始化（STA，与 NGENUITY C# 主线程一致）
use windows::Win32::System::Services::{                            // DTS 服务进程标识：服务重启后需重新激活 APO 链
    OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, CloseServiceHandle,
    SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_STATUS_PROCESS,
};

#[link(name = "ole32")]                                            // CoCreateInstance 位于 ole32.dll
extern "system" {                                                  // 裸 COM 创建函数
    #[link_name = "CoCreateInstance"]                              // 真实导出名
    fn com_create_instance(                                        // 声明
        rclsid: *const GUID,                                       // CLSID
        punkouter: *mut c_void,                                    // 聚合对象（固定为空）
        dwclscontext: u32,                                         // CLSCTX_INPROC_SERVER = 1
        riid: *const GUID,                                         // 请求的接口 IID
        ppv: *mut *mut c_void,                                     // 输出接口指针
    ) -> i32;                                                      // HRESULT
}                                                                  // 声明结束

/// DTS APO 控制器 coclass：{7766EC50-C2D3-466F-BC7A-9C339C5908A2}。      // NGENUITY BindAPO 使用同一 CLSID
const CLSID_DTS_APO_SYSTEM: GUID = GUID::from_values(
    0x7766ec50, 0xc2d3, 0x466f, [0xbc, 0x7a, 0x9c, 0x33, 0x9c, 0x59, 0x08, 0xa2],
);
/// IDTSAPOSystem：{7A00E0CA-5B10-4F6D-8C20-ED4A1A288F32}。                    // 系统级入口
const IID_DTS_APO_SYSTEM: GUID = GUID::from_values(
    0x7a00e0ca, 0x5b10, 0x4f6d, [0x8c, 0x20, 0xed, 0x4a, 0x1a, 0x28, 0x8f, 0x32],
);
/// IDTSAPOControlEnumerator2：{92D2EF95-D0F3-4823-8AA3-CA62D2DF4267}。        // NGENUITY 显式 QI 到此接口
const IID_CONTROL_ENUM2: GUID = GUID::from_values(
    0x92d2ef95, 0xd0f3, 0x4823, [0x8a, 0xa3, 0xca, 0x62, 0xd2, 0xdf, 0x42, 0x67],
);
/// IDTSEndpointInfo4：{35468599-8192-4F61-A766-91DB9EC5F9F2}。                // 端点 APO 总开关
const IID_ENDPOINT_INFO4: GUID = GUID::from_values(
    0x35468599, 0x8192, 0x4f61, [0xa7, 0x66, 0x91, 0xdb, 0x9e, 0xc5, 0xf9, 0xf2],
);
/// 目标耳机名称片段（FriendlyName 兜底匹配）。                                  // GUID 匹配优先
const HEADSET_MATCH: &str = "HyperX Cloud Alpha Wireless";
/// 支持 GEQ 的全部 DTS 运行模式（不含 APO4-Off 旁路模式）。                    // Windows 按音频流类别选择模式，必须全部同步
pub const EQ_MODES: &[&str] = &[                                   // 模式表
    "APO4-Music", "APO4-Movie", "APO4-Voice",                      // 媒体/电影/语音
    "APO4-Game1", "APO4-Game2", "APO4-Game3", "APO4-Custom Audio", // 游戏与自定义
];                                                                 // 模式表结束
/// 常驻 COM 工作线程发送端：与 NGENUITY 的 `_dtsApo`/`_endpoint1` 一样只初始化一次，
/// 每次调 EQ 复用同一 STA 连接，避免反复 InitializeSystem 触发 DTS 服务旧缓存异步回写。
static WORKER_TX: OnceLock<mpsc::Sender<(AudioApplySpec, mpsc::Sender<Result<ComApplyReport, String>>)>> = OnceLock::new(); // 常驻通道
/// 已完成 APOEnable 0→1 重载的 (DTS 服务 PID, 端点 GUID)。                    // 服务未重启时复用已装载的 APO 链，拖滑块不再产生 0.9s 卡顿与爆音
static APO_ACTIVATED: OnceLock<Mutex<Option<(u32, String)>>> = OnceLock::new(); // 激活记录

/// 查询 DtsHPXV2Apo4Service 当前进程 PID（用于识别服务重启）。                 // 读取失败返回 0，此时每次下发都做一次安全重载
fn dts_service_pid() -> u32 {                                       // 查询函数
    unsafe {                                                        // Win32 服务 API
        let Ok(mgr) = OpenSCManagerW(None, None, SC_MANAGER_CONNECT) else { return 0; }; // 连接服务管理器
        let Ok(svc) = OpenServiceW(mgr, windows::core::w!("DtsHPXV2Apo4Service"), SERVICE_QUERY_STATUS) else { // 打开 DTS 服务
            let _ = CloseServiceHandle(mgr);                         // 关闭管理器句柄
            return 0;                                                // 服务不存在
        };                                                          // 打开结束
        let mut buf = [0u8; std::mem::size_of::<SERVICE_STATUS_PROCESS>()]; // 状态缓冲区
        let mut needed = 0u32;                                      // 需要的字节数
        let pid = if QueryServiceStatusEx(svc, SC_STATUS_PROCESS_INFO, Some(&mut buf), &mut needed).is_ok()
            && buf.len() >= std::mem::size_of::<SERVICE_STATUS_PROCESS>() { // 查询成功
            let status = &*(buf.as_ptr() as *const SERVICE_STATUS_PROCESS); // 按结构体解析
            status.dwProcessId                                       // 返回服务进程 PID
        } else { 0 };                                               // 查询失败
        let _ = CloseServiceHandle(svc);                            // 关闭服务句柄
        let _ = CloseServiceHandle(mgr);                            // 关闭管理器句柄
        pid                                                         // 返回 PID
    }                                                               // unsafe 结束
}                                                                   // 查询函数结束

/// 当前 DTS 服务实例是否尚未完成 APOEnable 0→1 重载。                        // 冷启动/服务重启后第一次下发必须为 true
fn apo_needs_reload(service_pid: u32, endpoint_guid: &str) -> bool { // 判断函数
    let slot = APO_ACTIVATED.get_or_init(|| Mutex::new(None));      // 取激活记录
    let guard = slot.lock().unwrap_or_else(|e| e.into_inner());     // 加锁
    match guard.as_ref() {                                          // 已有记录
        Some((pid, guid)) if *pid == service_pid && service_pid != 0 && guid == endpoint_guid => false, // 同一服务实例且同端点已激活
        _ => true,                                                  // 首次或服务已重启：需重载
    }                                                               // 匹配结束
}                                                                   // 判断函数结束

/// 记录本次 DTS 服务实例已完成 APO 链重载。                                   // 拖动滑块时直接写控件，不再重复 0→1
fn mark_apo_activated(service_pid: u32, endpoint_guid: &str) {      // 记录函数
    let slot = APO_ACTIVATED.get_or_init(|| Mutex::new(None));      // 取激活记录
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner()); // 加锁
    *guard = Some((service_pid, endpoint_guid.to_string()));        // 写入当前服务实例
}                                                                   // 记录函数结束

/// 一次完整 NGENUITY 同源音频下发请求。                                        // 由 eq.rs 构造
#[derive(Clone, Debug)]
pub struct AudioApplySpec {                                        // 请求结构
    pub endpoint_guid: String,                                     // 音频端点 GUID（GetEndpointFromDevice）
    pub eq_enabled: bool,                                          // SFX:Eagle-GEQ Enable
    pub gains_db: Vec<f32>,                                        // 10 段 dB（写入时 ×10）
    pub dts_enabled: bool,                                         // true→APO4-Game2；false→APO4-Game1
}                                                                  // 结构结束

/// 一次批量下发的结果统计（供调用方决定是否启动后台补发）。                     // 不把瞬态失败包装成错误中断
#[derive(Clone, Debug, Default)]
pub struct ComApplyReport {                                        // 结果结构
    pub ok_modes: usize,                                           // 成功下发的模式数
    pub failed_modes: Vec<String>,                                 // 未下发的模式名
    pub errors: Vec<String>,                                       // 简明错误原因（日志用）
}                                                                  // 结构结束

impl ComApplyReport {                                              // 辅助方法
    pub fn complete(&self) -> bool {                               // 是否全部模式均已下发
        self.failed_modes.is_empty()                               // 无失败模式即完成
    }                                                              // complete 结束
}                                                                  // impl 结束

/// COM 接口指针的 RAII 包装：作用域结束自动 Release。                           // 防止任何错误分支泄漏引用
struct ComPtr(*mut c_void);                                        // 裸指针

impl ComPtr {                                                      // 方法
    /// 从 vtable 取出第 idx 个函数并调用（self 作为第一参数）。                 // idx=0 QI, 1 AddRef, 2 Release, ≥3 接口方法
    unsafe fn call<T>(&self, idx: usize) -> T {                    // 泛型函数指针
        let vtable = *(self.0 as *const *const *const c_void);     // 对象首 8 字节是 vtable 指针
        let slot = *vtable.add(idx);                               // 读取槽位
        std::mem::transmute_copy::<*const c_void, T>(&slot)        // 转成对应 extern "system" 函数指针
    }                                                              // call 结束

    /// QueryInterface 获取其它接口。                                            // 失败返回 Err(HRESULT)
    unsafe fn query(&self, iid: &GUID) -> Result<ComPtr, String> { // 查询函数
        let mut out = ComPtr(std::ptr::null_mut());                // 接收指针
        let f: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
            self.call(0);                                          // slot 0 = IUnknown::QueryInterface
        let hr = f(self.0, iid, &mut out.0);                       // 调用
        if hr < 0 { return Err(format!("QueryInterface 失败: {hr:#x}")); } // 失败
        if out.0.is_null() { return Err("QueryInterface 返回空指针".into()); } // 空指针
        Ok(out)                                                    // 返回新接口
    }                                                              // query 结束
}                                                                  // impl 结束

impl Drop for ComPtr {                                             // 析构
    fn drop(&mut self) {                                           // 释放
        if !self.0.is_null() {                                     // 非空才释放
            unsafe {                                               // 不安全块
                let f: unsafe extern "system" fn(*mut c_void) -> u32 = self.call(2); // slot 2 = Release
                f(self.0);                                         // 递减引用计数
            }                                                      // 不安全块结束
        }                                                           // 判断结束
    }                                                              // drop 结束
}                                                                  // impl 结束

/// 从 COM 返回的 BSTR 读取 UTF-16 字符串（BSTR 自身按长度前缀解引用）。           // 空指针时 Deref 返回空切片
fn read_bstr(bstr: &BSTR) -> String {                              // 读取函数
    String::from_utf16_lossy(bstr)                                 // 解码
}                                                                  // read_bstr 结束

/// NGENUITY BindAPO：InitializeSystem("") + GetEndpointFromDevice(device_id)。 // 空串参数让 DTS 服务按已注册 APO 初始化
unsafe fn connect_endpoint(guid: &str) -> Result<(ComPtr, Vec<(String, ComPtr)>), String> { // 连接函数
    let mut sys = ComPtr(std::ptr::null_mut());                    // IDTSAPOSystem
    let hr = com_create_instance(                                  // 创建 DTS 系统对象
        &CLSID_DTS_APO_SYSTEM, std::ptr::null_mut(), 1, &IID_DTS_APO_SYSTEM, &mut sys.0,
    );
    if hr < 0 { return Err(format!("创建 DTS 控制器失败: {hr:#x}")); } // 失败
    let path = BSTR::from("");                                     // NGENUITY 传空串而非 DLL 路径
    let init: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 = sys.call(4); // InitializeSystem
    let hr = init(sys.0, path.as_ptr());                           // 初始化所有 APO
    if hr < 0 { return Err(format!("InitializeSystem 失败: {hr:#x}")); } // 失败

    let mut enum_ptr = ComPtr(std::ptr::null_mut());               // IDTSEndpointEnumerator
    let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = sys.call(3); // EnumerateDTSEndpoints
    let hr = f(sys.0, &mut enum_ptr.0);                            // 枚举端点
    if hr < 0 { return Err(format!("EnumerateDTSEndpoints 失败: {hr:#x}")); } // 失败

    // 首选 NGENUITY 同源的 GetEndpointFromDevice（slot 5），按端点 GUID 精确匹配
    let mut target = ComPtr(std::ptr::null_mut());                 // IDTSEndpointInfo
    if !guid.is_empty() {                                          // 有 GUID 时精确查找
        let dev = BSTR::from(guid);                                // 设备 ID BSTR
        let f: unsafe extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32 =
            enum_ptr.call(5);                                      // GetEndpointFromDevice
        let _ = f(enum_ptr.0, dev.as_ptr(), &mut target.0);        // 查找
    }                                                              // 判断结束
    if target.0.is_null() {                                        // GUID 未命中时按 FriendlyName 兜底
        let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = enum_ptr.call(3); // Next
        loop {                                                     // 遍历端点
            let mut ep = ComPtr(std::ptr::null_mut());             // 当前端点
            let hr = f(enum_ptr.0, &mut ep.0);                     // 取下一个
            if hr < 0 || ep.0.is_null() { break; }                 // 结束
            let mut name = BSTR::default();                        // FriendlyName BSTR
            let g: unsafe extern "system" fn(*mut c_void, *mut BSTR) -> i32 = ep.call(3); // FriendlyName
            if g(ep.0, &mut name) == 0 && read_bstr(&name).contains(HEADSET_MATCH) {
                target = ep;                                       // 命中耳机
                break;                                             // 停止遍历
            }                                                      // 判断结束
        }                                                          // 循环结束
    }                                                              // 兜底结束
    if target.0.is_null() { return Err("未找到支持 DTS APO4 的耳机端点".into()); } // 无端点

    // 端点级 APO 总开关：IDTSEndpointInfo4::APOOnOff getter=15 / setter=16
    if let Ok(info4) = target.query(&IID_ENDPOINT_INFO4) {         // 查询 v4 接口
        let mut on = 0i32;                                         // 当前开关
        let f: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = info4.call(15); // APOOnOff getter
        if f(info4.0, &mut on) == 0 && on == 0 {                   // 关闭状态
            let f: unsafe extern "system" fn(*mut c_void, i32) -> i32 = info4.call(16); // APOOnOff setter
            let _ = f(info4.0, 1);                                 // 启用端点 APO
        }                                                          // 判断结束
    }                                                              // 判断结束

    let out = unsafe { enumerate_modes(&target)? };                // 列出支持 GEQ 的运行模式
    Ok((target, out))                                              // 返回端点与模式表
}                                                                  // unsafe 结束

/// 从已绑定端点列出支持 GEQ 的全部 DTS 运行模式（IDTSAPOOpModeEnumerator）。 // 初始化与每次下发共用
unsafe fn enumerate_modes(endpoint: &ComPtr) -> Result<Vec<(String, ComPtr)>, String> { // 枚举函数
    let mut modes = ComPtr(std::ptr::null_mut());                  // IDTSAPOOpModeEnumerator
    let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = endpoint.call(6); // GetOpModeEnumerator
    let hr = f(endpoint.0, &mut modes.0);                          // 获取模式枚举器
    if hr < 0 { return Err(format!("GetOpModeEnumerator 失败: {hr:#x}")); } // 失败

    let mut out = Vec::new();                                      // 收集 (模式名, 模式接口)
    loop {                                                         // 遍历所有模式
        let mut m = ComPtr(std::ptr::null_mut());                  // IDTSOperatingMode
        let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = modes.call(3); // Next
        let hr = f(modes.0, &mut m.0);                             // 下一个模式
        if hr < 0 || m.0.is_null() { break; }                      // 结束
        let mut b = BSTR::default();                               // 模式名 BSTR
        let f: unsafe extern "system" fn(*mut c_void, *mut BSTR) -> i32 = m.call(4); // Name getter
        if f(m.0, &mut b) == 0 {                                   // 读取成功
            let name = read_bstr(&b);                              // 解码
            if EQ_MODES.iter().any(|expect| name == format!("ApoOpMode:{expect}/APO4-Headphone")) {
                out.push((name, m));                               // 收录支持 GEQ 的模式
            }                                                      // 判断结束
        }                                                          // 判断结束
    }                                                              // 循环结束
    if out.is_empty() { return Err("未找到支持 GEQ 的 DTS 模式".into()); } // 无模式则报错
    Ok(out)                                                        // 返回模式表
}                                                                  // enumerate_modes 结束

/// 按 NGENUITY SetCurrentOperationModeControl 取得当前活动模式与 v2 控件枚举器。    // 每次写控件都重新获取，避免缓存枚举器在 APO 重建后失效
unsafe fn active_controls(endpoint: &ComPtr) -> Result<(ComPtr, ComPtr), String> { // 获取函数
    let get_mode: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        endpoint.call(9);                                          // IDTSEndpointInfo::_get_OpMode（槽 9）
    let mut mode = ComPtr(std::ptr::null_mut());                   // 当前活动模式
    let hr = get_mode(endpoint.0, &mut mode.0);                    // 实时读取活动模式
    if hr < 0 || mode.0.is_null() { return Err(format!("get_OpMode 失败: {hr:#x}")); } // 失败
    let get_ce: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32 =
        mode.call(3);                                              // IDTSOperatingMode::DTSAPOControlEnumerator（槽 3）
    let mut ce = ComPtr(std::ptr::null_mut());                     // 控件枚举器
    let hr = get_ce(mode.0, 0, &mut ce.0);                         // type 0 = 全量控件（含公开 EQ 控件）
    if hr < 0 || ce.0.is_null() { return Err(format!("DTSAPOControlEnumerator 失败: {hr:#x}")); } // 失败
    let ce2 = ce.query(&IID_CONTROL_ENUM2)?;                       // NGENUITY 显式 QI 到 v2
    Ok((mode, ce2))                                                // 返回活动模式与 v2 枚举器
}                                                                  // active_controls 结束

/// 读取单个控件当前值（IDTSAPOControl::_get_Value，vtable 槽 7）。                // 用于写入后回读校验
unsafe fn read_control(ce2: &ComPtr, name: &str) -> Option<i32> {  // 读取函数
    let bname = BSTR::from(name);                                  // 控件名 BSTR
    let mut ctrl = ComPtr(std::ptr::null_mut());                   // 控件接口
    let f: unsafe extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32 =
        ce2.call(4);                                               // GetControlFromName（槽 4）
    if f(ce2.0, bname.as_ptr(), &mut ctrl.0) < 0 || ctrl.0.is_null() { return None; } // 控件不存在
    let g: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = ctrl.call(7); // _get_Value
    let mut value = 0i32;                                          // 输出值
    if g(ctrl.0, &mut value) < 0 { return None; }                  // 读取失败
    Some(value)                                                    // 返回当前值
}                                                                  // read_control 结束

/// 按 NGENUITY「Turn APO On」同源时序执行一次 APOEnable 0→1 重载。              // 开机后控件已是 1，需先归零再置一才会触发服务装载 APO 链
/// 实测：0→1 之间需约 300ms、置 1 后需约 600ms 才能完成音频引擎挂链；           // 短节拍（60/120ms）不会激活
unsafe fn activate_apo(endpoint: &ComPtr) -> bool {                      // 激活函数
    let get_mode: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        endpoint.call(9);                                               // get_OpMode（当前活动模式）
    let mut mode = ComPtr(std::ptr::null_mut());                        // 当前活动模式
    if get_mode(endpoint.0, &mut mode.0) < 0 || mode.0.is_null() { return false; } // 读取失败
    let set_apo: unsafe extern "system" fn(*mut c_void, i32) -> i32 = mode.call(7); // APOEnable setter
    // 无论当前值是否为 0 都走完整 0→1 节拍：仅把 0 置 1 不会通知音频引擎挂链
    let _ = set_apo(mode.0, 0);                                         // 先关闭当前模式 APO
    thread::sleep(Duration::from_millis(300));                          // 等待 DTS 服务卸载旧 APO 实例
    let _ = set_apo(mode.0, 1);                                         // 再打开：触发服务装载 EFX 链
    thread::sleep(Duration::from_millis(600));                          // 等待音频引擎完成挂链
    true                                                                // 返回成功
}                                                                       // activate_apo 结束

/// 按 NGENUITY 真实节拍逐个写控件：每项都重取 OpMode 与控件枚举器，并即时回读校验。 // 杜绝 DTS 服务异步回写把新预设冲掉
unsafe fn write_mode(endpoint: &ComPtr, controls: &[(String, i32)]) -> Result<(), String> { // 写入函数
    let mut last_err = String::new();                              // 记录最后一个真正写入失败项
    let mut missing_eq = 0usize;                                   // GEQ 控件未就绪计数（瞬态失败需补发）
    for (name, value) in controls {                                // 逐项写入
        let mut written = false;                                   // 本控件是否写入并回读一致
        for attempt in 0..2 {                                      // 单次回读不一致时用全新枚举器重写一次
            let (mode, ce2) = active_controls(endpoint)?;          // 每项重新绑定当前活动模式（NGENUITY 同源）
            // NGENUITY SetCurrentOperationMode：先关自动内容模式，再确保模式级 APOEnable=1
            let mut auto = 0i32;                                   // 当前自动内容模式
            let f: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = mode.call(8); // AutoContentModeEnable getter
            if f(mode.0, &mut auto) == 0 && auto != 0 {            // 自动模式开启
                let f: unsafe extern "system" fn(*mut c_void, i32) -> i32 = mode.call(9); // AutoContentModeEnable setter
                let _ = f(mode.0, 0);                              // 关闭，防止按流类别重置 EQ
            }                                                      // 判断结束
            let mut enabled = 0i32;                                // 当前开关
            let f: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = mode.call(6); // APOEnable getter
            if f(mode.0, &mut enabled) == 0 && enabled == 0 {      // 关闭状态
                let f: unsafe extern "system" fn(*mut c_void, i32) -> i32 = mode.call(7); // APOEnable setter
                let _ = f(mode.0, 1);                              // 启用当前模式 APO
            }                                                      // 判断结束
            let bname = BSTR::from(name.as_str());                 // 控件名 BSTR
            let mut ctrl = ComPtr(std::ptr::null_mut());           // IDTSAPOControl
            let f: unsafe extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32 =
                ce2.call(4);                                       // GetControlFromName（槽 4；槽 3 是继承的 Next）
            let hr = f(ce2.0, bname.as_ptr(), &mut ctrl.0);        // 查找控件
            if hr < 0 || ctrl.0.is_null() {                        // 控件在当前模式未公开或瞬态不可用
                if name.contains("Eagle-GEQ") {                    // GEQ 缺失说明控件集尚未就绪
                    missing_eq += 1;                               // 累加缺失计数
                    if missing_eq == 1 { last_err = format!("{name} GetControlFromName={hr:#x} null={}", ctrl.0.is_null()); } // 首条诊断
                }                                                  // 判断结束
                break;                                             // TBHDX 仅 Game2 公开，跳过属正常
            }                                                      // 判断结束
            let f: unsafe extern "system" fn(*mut c_void, i32) -> i32 = ctrl.call(8); // Value setter
            let hr = f(ctrl.0, *value);                            // 写入控制值（实时通知 APO 并落盘）
            if hr < 0 { last_err = format!("写入 {name}={value} 失败（{hr:#x}）"); } // 记录失败
            thread::sleep(Duration::from_millis(10));              // NGENUITY SetCurrentOperationModeControl 每次写入后 Sleep(10)
            if read_control(&ce2, name) == Some(*value) {          // 立即回读确认控件确实接受新值
                written = true;                                    // 成功
                break;                                             // 进入下一控件
            }                                                      // 判断结束
            last_err = format!("{name}={value} 回读不一致");        // 记录回写冲突
            if attempt == 0 { thread::sleep(Duration::from_millis(30)); } // 等待 APO 完成重载
        }                                                          // 重试结束
        if !written && name.contains("Eagle-GEQ") && missing_eq == 0 { // GEQ 控件存在但始终未生效
            return Err(last_err);                                  // 触发外层整批重试
        }                                                          // 判断结束
    }                                                              // 循环结束
    if missing_eq > 0 {                                            // GEQ 控件整体未就绪
        return Err(format!("GEQ 控件集尚未就绪（缺失 {missing_eq} 项；{last_err}）")); // 需后台补发
    }                                                              // 判断结束
    if last_err.is_empty() { Ok(()) } else { Err(last_err) }       // 有真实写入失败则返回原因
}                                                                  // write_mode 结束

/// 回读活动模式的 GEQ 开关与 10 段增益，返回与期望值不符的控件名。 // 拦截 DTS 服务的延迟异步回写
unsafe fn geq_mismatches(endpoint: &ComPtr, controls: &[(String, i32)]) -> Vec<String> { // 校验函数
    let Ok((_, ce2)) = active_controls(endpoint) else { return vec!["active_controls 失败".into()]; }; // 绑定失败视为未就绪
    let mut bad = Vec::new();                                      // 不一致列表
    for (name, value) in controls.iter().filter(|(n, _)| n.contains("Eagle-GEQ")) { // 仅校验 GEQ 控件
        if read_control(&ce2, name) != Some(*value) {              // 回读值与期望不符
            bad.push(format!("{name} 期望 {value}"));              // 记录差异
        }                                                          // 判断结束
    }                                                              // 循环结束
    bad                                                            // 返回差异列表
}                                                                  // geq_mismatches 结束

/// 常驻 STA 工作线程：与 NGENUITY 一样只初始化一次 COM 与端点，之后复用同一连接下发。 // 避免每次会话触发服务旧缓存回写
type ApplyJob = (AudioApplySpec, mpsc::Sender<Result<ComApplyReport, String>>); // 任务类型
fn com_worker(rx: mpsc::Receiver<ApplyJob>) {                       // 工作线程入口
    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok(); // 仅初始化一次 STA COM
    let mut endpoint: Option<ComPtr> = None;                        // 常驻端点连接（NGENUITY _endpoint1）
    let mut bound_guid = String::new();                             // 当前绑定的端点 GUID
    for (spec, reply) in rx {                                       // 串行处理每次下发请求
        if endpoint.is_none() || bound_guid != spec.endpoint_guid { // 首次或端点变化时绑定
            endpoint = unsafe { connect_endpoint(&spec.endpoint_guid) }.ok().map(|(ep, _)| ep); // 初始化并绑定
            bound_guid = spec.endpoint_guid.clone();                // 记录绑定 GUID
        }                                                           // 判断结束
        let result = match &endpoint {                              // 复用常驻连接下发
            Some(ep) => match unsafe { apply_in_session(ep, &spec) } { // 按 NGENUITY 时序下发
                Ok(report) => Ok(report),                           // 下发成功
                Err(e) => { endpoint = None; Err(e) }               // 连接失效：下次重建端点
            },                                                      // 匹配结束
            None => Err("未找到支持 DTS APO4 的耳机端点".into()),    // 绑定失败
        };                                                          // 匹配结束
        let _ = reply.send(result);                                 // 回传结果给 HTTP 线程
    }                                                               // 循环结束
    if initialized { unsafe { CoUninitialize(); } }                 // 线程退出时反初始化
}                                                                   // com_worker 结束

/// 按 NGENUITY 完整时序在常驻 COM 连接上激活目标 OpMode 并下发 EQ。            // 入口
pub fn apply_like_ngenuity(spec: &AudioApplySpec) -> Result<ComApplyReport, String> { // 入口
    let tx = WORKER_TX.get_or_init(|| {                             // 首次调用启动常驻工作线程
        let (tx, rx) = mpsc::channel();                             // 请求通道
        thread::spawn(move || com_worker(rx));                      // 常驻 STA 线程
        tx                                                          // 返回发送端
    });                                                             // 初始化结束
    let (reply_tx, reply_rx) = mpsc::channel();                     // 本次请求回传通道
    tx.send((spec.clone(), reply_tx))                               // 投递任务
        .map_err(|e| format!("DTS COM 工作线程不可用: {e}"))?;       // 通道错误
    reply_rx.recv().map_err(|e| format!("DTS COM 工作线程未响应: {e}"))? // 等待结果
}                                                                   // apply_like_ngenuity 结束

/// 在已绑定的常驻端点上执行一次 NGENUITY 同源下发（无 InitializeSystem 重建）。 // 仅由工作线程调用
unsafe fn apply_in_session(endpoint: &ComPtr, spec: &AudioApplySpec) -> Result<ComApplyReport, String> { // 下发函数
    let result = (|| -> Result<ComApplyReport, String> {            // 作用域确保释放
        let modes = enumerate_modes(endpoint)?;                     // 列出当前端点的全部 EQ 模式
        // 按 NGENUITY ApplyEQBands: gained_int = (int)(gain_db * 100.0)，即 0.1 dB 刻度
        let mut controls: Vec<(String, i32)> = Vec::new();         // 待下发控件
        controls.push(("SFX:Eagle-GEQ Enable".into(), spec.eq_enabled as i32)); // EQ 开关
        for (i, g) in spec.gains_db.iter().take(10).enumerate() {  // 10 段增益
            let raw = (g.clamp(-15.0, 15.0) * 10.0).round() as i32; // dB → 0.1 dB（控件范围 ±150）
            controls.push((format!("SFX:Eagle-GEQ Band{i} Gain"), raw)); // 写入值
        }                                                          // 循环结束
        controls.push(("SFX:Eagle-TBHDX Enable".into(), spec.dts_enabled as i32)); // 空间音效（部分模式不公开，逐项容错）

        let mut report = ComApplyReport::default();                // 统计结果
        // NGENUITY SetCurrentOperationMode 先于 SetSFXGEQEnabled/SetSFXGEQBands：先激活目标 OpMode，
        // 随后必须在该模式上做 APOEnable 0→1 重载，最后才写控件；顺序颠倒会破坏音频引擎挂链
        let target_suffix = if spec.dts_enabled { "APO4-Game2" } else { "APO4-Game1" }; // 目标模式
        if let Some((_, active)) = modes.iter().find(|(n, _)| n.contains(target_suffix)) { // 查找目标模式
            unsafe {                                               // COM vtable 调用
                // NGENUITY SetCurrentOperationMode（IL_0083..IL_00ac）顺序：
                // 关 AutoContentModeEnable → 开 APOEnable → 无条件 set_OpMode → Sleep(10)
                let mut auto = 0i32;                               // 当前自动内容模式
                let g: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = active.call(8); // getter
                let s: unsafe extern "system" fn(*mut c_void, i32) -> i32 = active.call(9); // setter
                if g(active.0, &mut auto) == 0 && auto != 0 { let _ = s(active.0, 0); } // 关闭自动内容模式
                let mut apo = 0i32;                                // 当前模式级 APO 开关
                let g: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = active.call(6); // getter
                let s: unsafe extern "system" fn(*mut c_void, i32) -> i32 = active.call(7); // setter
                if g(active.0, &mut apo) == 0 && apo != 1 { let _ = s(active.0, 1); } // 确保模式级 APO 开启
                // 无条件 set_OpMode（IL_00ac），即使已是目标模式：触发 DTS 服务重新装载活动控件组
                let set: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                    endpoint.call(8);                              // set_OpMode
                let hr = set(endpoint.0, active.0);                // 始终激活目标模式（NGENUITY 关键时序）
                if hr < 0 { report.errors.push(format!("set_OpMode({target_suffix}) 失败: {hr:#x}")); }
                thread::sleep(Duration::from_millis(10));          // NGENUITY Sleep(10)
            }                                                      // unsafe 结束
        }                                                          // 判断结束
        // 冷启动或服务重启后：注册表与 COM 控件即使全是 1，音频引擎 APO 链仍可能处于未挂接状态；
        // 必须在目标模式上执行一次 APOEnable 0→1 重载（300ms off + 600ms on），此后写控件才真正进入音频流
        let service_pid = dts_service_pid();                       // 当前 DTS 服务进程 PID
        if (spec.eq_enabled || spec.dts_enabled)                   // 有音频处理需求才激活 APO 链
            && apo_needs_reload(service_pid, &spec.endpoint_guid) { // 同一服务实例只重载一次，拖滑块无额外延迟
            if !activate_apo(endpoint) {                           // 在目标模式执行 0→1 重载
                report.errors.push("APOEnable 0→1 重载未取得活动 OpMode".into()); // 记录诊断
            } else {                                               // 重载成功
                mark_apo_activated(service_pid, &spec.endpoint_guid); // 记录当前服务实例已激活
                log::info!("DTS APO 链已激活（服务 PID {service_pid}）"); // 便于排障
            }                                                      // 判断结束
        }                                                          // 判断结束

        // NGENUITY SetCurrentOperationModeControl 只对当前激活模式写控件；
        // 对非活动模式批量写会扰乱 DTS 服务的活动控件集，导致 EQ 听感失效
        if let Some((name, _)) = modes.iter().find(|(n, _)| n.contains(target_suffix)) {
            let mut last = String::new();                          // 最后一次错误
            let mut ok = false;                                    // 当前模式是否成功
            for attempt in 0..4 {                                  // InitializeSystem 后控件集可能异步加载，短退避重试
                match unsafe { write_mode(&endpoint, &controls) } { // 逐控件写入活动模式并即时回读
                    Ok(()) => { ok = true; break; }                // 成功即退出重试
                    Err(e) => { last = e; }                        // 记录错误
                }                                                  // match 结束
                if attempt < 3 { thread::sleep(Duration::from_millis(120)); } // 等待 DTS 服务完成控件集加载
            }                                                      // 重试结束
            // 常驻连接无会话重建，写入后短暂静置回读一次即可确认活动模式 GEQ 生效
            if ok {                                                // 批量写入已成功
                thread::sleep(Duration::from_millis(120));         // 等待 APO 应用系数
                let bad = unsafe { geq_mismatches(endpoint, &controls) }; // 回读活动模式 GEQ
                if !bad.is_empty() {                               // 回读不一致
                    last = format!("GEQ 回读不一致: {}", bad.join(", ")); // 记录差异
                    ok = false;                                    // 交给 eq.rs 兜底重发
                }                                                  // 判断结束
            }                                                      // 判断结束
            if ok { report.ok_modes += 1; }                        // 成功计数
            else {                                                 // 当前模式暂不可用
                report.failed_modes.push(name.clone());            // 记入待补发列表
                if report.errors.len() < 3 { report.errors.push(format!("{name}: {last}")); } // 保留前 3 条日志
            }                                                      // 失败分支结束
        }                                                          // 判断结束

        // 全部关闭时仅把 GEQ/TBHDX 控件归零并保持 APOEnable=1：
        // 避免在关闭→重新开启时反复卸载/挂载 APO 链导致下一次 EQ/DTS 未生效
        Ok(report)                                                 // 返回统计
    })();                                                          // 执行结束
    result                                                         // 返回结果
}                                                                  // apply_in_session 结束
