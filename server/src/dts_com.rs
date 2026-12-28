// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// DTS APO4 官方 COM 控制通道：与 HyperX NGENUITY 2.39 同源同序实现。      // 位于 C:\Windows\System32\DTS\HP\APO4x\dtscnt64.dll
// 反汇编 NGenuity2Helper.exe (HeadsetDTSHeadset.cs) 得到真实链路：        // BindAPO → SetCurrentOperationMode → SetSFXGEQEnabled → SetSFXGEQBands
// InitializeSystem("") + GetEndpointFromDevice(GUID) + 关闭自动内容模式 +   // 显式 set_OpMode + 每个控件写入后 Sleep(10ms)

use std::ffi::c_void;                                              // COM 裸接口指针
use std::sync::Mutex;                                              // 串行化 COM 会话，避免并发 InitializeSystem 竞争
use std::thread;                                                   // 控件间 10ms 节拍（NGENUITY 同源）
use std::time::Duration;                                           // 节拍时长
use windows::core::{BSTR, GUID};                                   // COM 字符串与 GUID
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED}; // COM 初始化（STA，与 NGENUITY C# 主线程一致）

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
/// 全局 COM 锁：任何时刻只允许一个 DTS APO 会话初始化与下发。                   // 防止前台写入与后台补发互相打断
static COM_LOCK: Mutex<()> = Mutex::new(());                       // 静态锁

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

    let mut modes = ComPtr(std::ptr::null_mut());                  // IDTSAPOOpModeEnumerator
    let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = target.call(6); // GetOpModeEnumerator
    let hr = f(target.0, &mut modes.0);                            // 获取模式枚举器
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
    Ok((target, out))                                              // 返回端点与模式表
}                                                                  // unsafe 结束

/// 向单个模式写入一组控件（NGENUITY SetCurrentOperationModeControl / SetAllOperationModeControl）。 // 逐项容错 + 10ms 节拍
unsafe fn write_mode(mode: &ComPtr, controls: &[(String, i32)]) -> Result<(), String> { // 写入函数
    // NGENUITY SetCurrentOperationMode：先关闭 Auto Content Mode，再确保模式级 APOEnable=1
    let mut auto = 0i32;                                           // 当前自动内容模式
    let f: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = mode.call(8); // AutoContentModeEnable getter
    if f(mode.0, &mut auto) == 0 && auto != 0 {                    // 自动模式开启
        let f: unsafe extern "system" fn(*mut c_void, i32) -> i32 = mode.call(9); // AutoContentModeEnable setter
        let _ = f(mode.0, 0);                                      // 关闭，防止按流类别重置 EQ
    }                                                              // 判断结束
    let mut enabled = 0i32;                                        // 当前开关
    let f: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = mode.call(6); // APOEnable getter
    if f(mode.0, &mut enabled) == 0 && enabled == 0 {              // 关闭状态
        let f: unsafe extern "system" fn(*mut c_void, i32) -> i32 = mode.call(7); // APOEnable setter
        let _ = f(mode.0, 1);                                      // 启用当前模式 APO
    }                                                              // 判断结束

    let mut ce = ComPtr(std::ptr::null_mut());                     // IDTSAPOControlEnumerator
    let f: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32 =
        mode.call(3);                                              // DTSAPOControlEnumerator(type=0)
    let hr = f(mode.0, 0, &mut ce.0);                              // type 0 = 全量控件（含公开 EQ 控件）
    if hr < 0 { return Err(format!("DTSAPOControlEnumerator 失败: {hr:#x}")); } // 失败
    let ce2 = ce.query(&IID_CONTROL_ENUM2)?;                       // NGENUITY 显式 QI 到 v2
    let mut last_err = String::new();                              // 记录最后一个真正写入失败项
    let mut missing_eq = 0usize;                                   // GEQ 控件未就绪计数（瞬态失败需补发）
    for (name, value) in controls {                                // 逐项写入
        let bname = BSTR::from(name.as_str());                     // 控件名 BSTR
        let mut ctrl = ComPtr(std::ptr::null_mut());               // IDTSAPOControl
        let f: unsafe extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32 =
            ce2.call(4);                                           // IDTSAPOControlEnumerator2::GetControlFromName（槽 4；槽 3 是继承的 Next）
        let hr = f(ce2.0, bname.as_ptr(), &mut ctrl.0);            // 查找控件
        if hr < 0 || ctrl.0.is_null() {                            // 控件在当前模式未公开或瞬态不可用
            if name.contains("Eagle-GEQ") {                        // GEQ 缺失说明控件集尚未就绪
                missing_eq += 1;                                   // 累加缺失计数
                if missing_eq == 1 { last_err = format!("{name} GetControlFromName={hr:#x} null={}", ctrl.0.is_null()); } // 首条诊断
            }                                                      // 判断结束
            continue;                                              // TBHDX 仅 Game2 公开，其它模式跳过属正常
        }                                                          // 判断结束
        let f: unsafe extern "system" fn(*mut c_void, i32) -> i32 = ctrl.call(8); // Value setter
        let hr = f(ctrl.0, *value);                                // 写入控制值（实时通知 APO 并落盘）
        if hr < 0 { last_err = format!("写入 {name}={value} 失败（{hr:#x}）"); } // 记录失败
        thread::sleep(Duration::from_millis(10));                  // NGENUITY SetCurrentOperationModeControl 每次写入后 Sleep(10)
    }                                                              // 循环结束
    if missing_eq > 0 {                                            // GEQ 控件整体未就绪
        return Err(format!("GEQ 控件集尚未就绪（缺失 {missing_eq} 项；{last_err}）")); // 需后台补发
    }                                                              // 判断结束
    if last_err.is_empty() { Ok(()) } else { Err(last_err) }       // 有真实写入失败则返回原因
}                                                                  // write_mode 结束

/// 按 NGENUITY 完整时序在单次 COM 会话内激活并下发全部 EQ 模式与目标 OpMode。   // 入口
pub fn apply_like_ngenuity(spec: &AudioApplySpec) -> Result<ComApplyReport, String> { // 入口
    let _guard = COM_LOCK.lock().unwrap_or_else(|e| e.into_inner()); // 串行化所有 COM 会话
    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok(); // 初始化 STA COM（NGENUITY 同源）
    let result = (|| -> Result<ComApplyReport, String> {            // 作用域确保释放
        let (endpoint, modes) = unsafe { connect_endpoint(&spec.endpoint_guid) }?; // 绑定端点（一次会话）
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
        // 再写控件；否则末尾切换模式会让 APO 重载旧控件值，把刚下发的 EQ 冲掉
        let target_suffix = if spec.dts_enabled { "APO4-Game2" } else { "APO4-Game1" }; // 目标模式
        if let Some((_, active)) = modes.iter().find(|(n, _)| n.contains(target_suffix)) { // 查找目标模式
            unsafe {                                               // COM vtable 调用
                let get: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                    endpoint.call(9);                              // get_OpMode
                let mut current = std::ptr::null_mut();            // 当前模式指针
                let same = get(endpoint.0, &mut current) == 0 && current == active.0; // 是否已激活
                if !same {                                         // 需要切换
                    let set: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                        endpoint.call(8);                          // set_OpMode
                    let hr = set(endpoint.0, active.0);            // 先激活目标模式（NGENUITY 关键时序）
                    if hr < 0 { report.errors.push(format!("set_OpMode({target_suffix}) 失败: {hr:#x}")); }
                    thread::sleep(Duration::from_millis(10));      // NGENUITY Sleep(10)
                }                                                  // 判断结束
            }                                                      // unsafe 结束
        }                                                          // 判断结束

        // NGENUITY SetCurrentOperationModeControl 只对当前激活模式写控件；
        // 对非活动模式批量写会扰乱 DTS 服务的活动控件集，导致 EQ 听感失效
        if let Some((name, mode)) = modes.iter().find(|(n, _)| n.contains(target_suffix)) {
            let mut last = String::new();                          // 最后一次错误
            let mut ok = false;                                    // 当前模式是否成功
            for attempt in 0..4 {                                  // InitializeSystem 后控件集可能异步加载，短退避重试
                match unsafe { write_mode(mode, &controls) } {     // 写入活动模式
                    Ok(()) => { ok = true; break; }                // 成功即退出重试
                    Err(e) => { last = e; }                        // 记录错误
                }                                                  // match 结束
                if attempt < 3 { thread::sleep(Duration::from_millis(120)); } // 等待 DTS 服务完成控件集加载
            }                                                      // 重试结束
            if ok { report.ok_modes += 1; }                        // 成功计数
            else {                                                 // 当前模式暂不可用
                report.failed_modes.push(name.clone());            // 记入待补发列表
                if report.errors.len() < 3 { report.errors.push(format!("{name}: {last}")); } // 保留前 3 条日志
            }                                                      // 失败分支结束
        }                                                          // 判断结束

        // NGENUITY SetSFXGEQEnabled / SetAPOEnabled：EQ 与空间音效均关时关闭模式级 APOEnable
        if !spec.eq_enabled && !spec.dts_enabled {                 // 全部关闭
            if let Some((_, active)) = modes.iter().find(|(n, _)| n.contains(target_suffix)) {
                unsafe {                                           // COM vtable 调用
                    let f: unsafe extern "system" fn(*mut c_void, i32) -> i32 = active.call(7); // APOEnable setter
                    let _ = f(active.0, 0);                        // 关闭 APO（与 NGENUITY 一致）
                }                                                  // unsafe 结束
            }                                                      // 判断结束
        }                                                          // 判断结束
        Ok(report)                                                 // 返回统计
    })();                                                          // 执行结束
    if initialized { unsafe { CoUninitialize(); } }                // 反初始化（RPC_E_CHANGED_MODE 时不调用）
    result                                                         // 返回结果
}                                                                  // apply_like_ngenuity 结束
