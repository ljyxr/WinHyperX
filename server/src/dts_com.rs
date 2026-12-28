// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// DTS APO4 官方 COM 控制通道（与 HyperX NGENUITY 同一套实时接口）。           // 位于 C:\Windows\System32\DTS\HP\APO4x\dtscnt64.dll
// 直接修改注册表不会通知 audiodg 内已加载的 dtsapo64.dll；                  // 通过本模块写控制值才能即时进入音频链并同步落盘

use std::ffi::c_void;                                              // COM 裸接口指针
use windows::core::{BSTR, GUID};                                   // COM 字符串与 GUID
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED}; // COM 初始化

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

/// DTS APO 控制器 coclass：{7766EC50-C2D3-466F-BC7A-9C339C5908A2}。          // 由 dtscnt64.dll 注册
const CLSID_DTS_APO_SYSTEM: GUID = GUID::from_values(
    0x7766ec50, 0xc2d3, 0x466f, [0xbc, 0x7a, 0x9c, 0x33, 0x9c, 0x59, 0x08, 0xa2],
);
/// IDTSAPOSystem：{7A00E0CA-5B10-4F6D-8C20-ED4A1A288F32}。                    // 系统级入口
const IID_DTS_APO_SYSTEM: GUID = GUID::from_values(
    0x7a00e0ca, 0x5b10, 0x4f6d, [0x8c, 0x20, 0xed, 0x4a, 0x1a, 0x28, 0x8f, 0x32],
);
/// IDTSEndpointInfo4：{35468599-8192-4F61-A766-91DB9EC5F9F2}。                // 端点 APO 总开关
const IID_ENDPOINT_INFO4: GUID = GUID::from_values(
    0x35468599, 0x8192, 0x4f61, [0xa7, 0x66, 0x91, 0xdb, 0x9e, 0xc5, 0xf9, 0xf2],
);
/// dtsapo64.dll 的绝对路径（InitializeSystem 参数）。                          // NGENUITY 传入同一路径
const APO_DLL: &str = r"C:\Windows\System32\DTS\HP\APO4x\dtsapo64.dll";
/// 目标耳机名称片段（按 FriendlyName 匹配）。                                  // 避免误改其他 DTS 设备
const HEADSET_MATCH: &str = "HyperX Cloud Alpha Wireless";

/// COM 接口指针的 RAII 包装：作用域结束自动 Release。                           // 防止任何错误分支泄漏引用
struct ComPtr(*mut c_void);                                         // 裸指针

impl ComPtr {                                                       // 方法
    /// 从 vtable 取出第 idx 个函数并调用（自实现轻量 COM 分派）。                 // idx=0 QI, 1 AddRef, 2 Release, ≥3 接口方法
    unsafe fn call<T>(&self, idx: usize) -> T {                     // 泛型函数指针
        let vtable = *(self.0 as *const *const *const c_void);      // 对象首 8 字节是 vtable 指针
        let slot = *vtable.add(idx);                                // 读取槽位
        std::mem::transmute_copy::<*const c_void, T>(&slot)         // 转成对应 extern "system" 函数指针
    }                                                               // call 结束

    /// QueryInterface 获取其它接口。                                            // 失败返回 Err(HRESULT)
    unsafe fn query(&self, iid: &GUID) -> Result<ComPtr, String> {  // 查询函数
        let mut out = ComPtr(std::ptr::null_mut());                 // 接收指针
        let f: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
            self.call(0);                                           // slot 0 = IUnknown::QueryInterface
        let hr = f(self.0, iid, &mut out.0);                        // 调用
        if hr < 0 { return Err(format!("QueryInterface 失败: {hr:#x}")); } // 失败
        if out.0.is_null() { return Err("QueryInterface 返回空指针".into()); } // 空指针
        Ok(out)                                                     // 返回新接口
    }                                                               // query 结束
}                                                                   // impl 结束

impl Drop for ComPtr {                                              // 析构
    fn drop(&mut self) {                                            // 释放
        if !self.0.is_null() {                                      // 非空才释放
            unsafe {                                                // 不安全块
                let f: unsafe extern "system" fn(*mut c_void) -> u32 = self.call(2); // slot 2 = Release
                f(self.0);                                          // 递减引用计数
            }                                                       // 不安全块结束
        }                                                           // 判断结束
    }                                                               // drop 结束
}                                                                   // impl 结束

/// 从 COM 返回的 BSTR 读取 UTF-16 字符串（BSTR 自身按长度前缀解引用）。           // 空指针时 Deref 返回空切片
fn read_bstr(bstr: &BSTR) -> String {                               // 读取函数
    String::from_utf16_lossy(bstr)                                  // 解码
}                                                                   // read_bstr 结束

/// 一次 COM 会话：持有 DTS 系统、目标端点与当前运行模式。                         // 仅存活于 apply_controls 内
struct Session {                                                    // 会话结构
    mode: ComPtr,                                                   // IDTSOperatingMode（当前模式）
}                                                                   // 结构结束

/// 连接到本机 DTS APO4，并定位耳机端点的当前运行模式。                            // 与 NGENUITY 初始化流程一致
fn connect(mode_name: &str) -> Result<Session, String> {            // 连接函数
    unsafe {                                                        // COM 调用均为 unsafe
        let mut sys = ComPtr(std::ptr::null_mut());                 // IDTSAPOSystem
        let hr = com_create_instance(                               // 创建 DTS 系统对象
            &CLSID_DTS_APO_SYSTEM, std::ptr::null_mut(), 1, &IID_DTS_APO_SYSTEM, &mut sys.0,
        );
        if hr < 0 { return Err(format!("创建 DTS 控制器失败: {hr:#x}")); } // 失败
        let path = BSTR::from(APO_DLL);                             // APO DLL 路径 BSTR
        let init: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 = sys.call(4); // InitializeSystem
        let hr = init(sys.0, path.as_ptr());                        // 初始化所有 APO
        if hr < 0 { return Err(format!("InitializeSystem 失败: {hr:#x}")); } // 失败

        let mut enum_ptr = ComPtr(std::ptr::null_mut());            // IDTSEndpointEnumerator
        let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = sys.call(3); // EnumerateDTSEndpoints
        let hr = f(sys.0, &mut enum_ptr.0);                         // 枚举端点
        if hr < 0 { return Err(format!("EnumerateDTSEndpoints 失败: {hr:#x}")); } // 失败

        let target = loop {                                         // 遍历所有端点
            let mut ep = ComPtr(std::ptr::null_mut());              // IDTSEndpointInfo
            let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = enum_ptr.call(3); // Next
            let hr = f(enum_ptr.0, &mut ep.0);                      // 取下一个
            if hr < 0 { return Err(format!("枚举 DTS 端点失败: {hr:#x}")); } // 失败
            if ep.0.is_null() { return Err("未找到支持 DTS APO4 的耳机端点".into()); } // 结束
            let mut name = BSTR::default();                         // FriendlyName BSTR（Drop 自动释放）
            let f: unsafe extern "system" fn(*mut c_void, *mut BSTR) -> i32 = ep.call(3); // FriendlyName
            if f(ep.0, &mut name) == 0 {                            // 读取成功
                let friendly = read_bstr(&name);                    // 解码（丢弃 BSTR 时释放）
                if friendly.contains(HEADSET_MATCH) { break ep; }   // 命中耳机
            }                                                       // 判断结束
        };                                                          // 循环结束

        // 端点级 APO 总开关：确保 APOOnOff=1，否则所有控件写入都不会进入音频链
        if let Ok(info4) = target.query(&IID_ENDPOINT_INFO4) {      // 查询 v4 接口
            let mut on = 0i32;                                      // 当前开关
            let f: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = info4.call(15); // APOOnOff getter
            if f(info4.0, &mut on) == 0 && on == 0 {                // 关闭状态
                let f: unsafe extern "system" fn(*mut c_void, i32) -> i32 = info4.call(16); // APOOnOff setter
                let _ = f(info4.0, 1);                              // 启用端点 APO
            }                                                       // 判断结束
        }                                                           // 判断结束

        let mut modes = ComPtr(std::ptr::null_mut());               // IDTSAPOOpModeEnumerator
        let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = target.call(6); // GetOpModeEnumerator
        let hr = f(target.0, &mut modes.0);                         // 获取模式枚举器
        if hr < 0 { return Err(format!("GetOpModeEnumerator 失败: {hr:#x}")); } // 失败

        let expected = format!("ApoOpMode:{mode_name}/APO4-Headphone"); // 期望模式名
        let mut found = None;                                       // 命中的模式
        loop {                                                      // 遍历所有模式
            let mut m = ComPtr(std::ptr::null_mut());               // IDTSOperatingMode
            let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = modes.call(3); // Next
            let hr = f(modes.0, &mut m.0);                          // 下一个模式
            if hr < 0 || m.0.is_null() { break; }                   // 结束
            let mut b = BSTR::default();                            // 模式名 BSTR
            let f: unsafe extern "system" fn(*mut c_void, *mut BSTR) -> i32 = m.call(4); // Name getter
            if f(m.0, &mut b) == 0 {                                // 读取成功
                let name = read_bstr(&b);                           // 解码
                if name == expected { found = Some(m); break; }     // 命中当前模式
            }                                                       // 判断结束
        }                                                           // 循环结束
        let mode = found.ok_or_else(|| format!("未找到 DTS 模式 {expected}"))?; // 必须命中
        // 模式级 APO 总开关：APOEnable getter=slot6 / setter=slot7
        let mut enabled = 0i32;                                     // 当前状态
        let f: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = mode.call(6); // APOEnable getter
        if f(mode.0, &mut enabled) == 0 && enabled == 0 {           // 关闭状态
            let f: unsafe extern "system" fn(*mut c_void, i32) -> i32 = mode.call(7); // APOEnable setter
            let _ = f(mode.0, 1);                                   // 启用当前模式 APO
        }                                                           // 判断结束
        Ok(Session { mode })                                        // 返回会话
    }                                                               // unsafe 结束
}                                                                   // connect 结束

/// 通过官方 COM 控件接口写入一组 DTS 参数（即时生效并同步持久化到注册表）。         // 返回首个失败项
fn set_controls(session: &Session, controls: &[(String, i32)]) -> Result<(), String> { // 写入函数
    unsafe {                                                        // COM 调用
        let mut ce = ComPtr(std::ptr::null_mut());                  // IDTSAPOControlEnumerator
        let f: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32 =
            session.mode.call(3);                                   // DTSAPOControlEnumerator(type=0)
        let hr = f(session.mode.0, 0, &mut ce.0);                   // type 0 = 全量控件（含公开 EQ 控件）
        if hr < 0 { return Err(format!("DTSAPOControlEnumerator 失败: {hr:#x}")); } // 失败
        for (name, value) in controls {                             // 逐项写入
            let bname = BSTR::from(name.as_str());                  // 控件名 BSTR
            let mut ctrl = ComPtr(std::ptr::null_mut());            // IDTSAPOControl
            let f: unsafe extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32 =
                ce.call(4);                                         // GetControlFromName
            let hr = f(ce.0, bname.as_ptr(), &mut ctrl.0);          // 查找控件
            if hr < 0 || ctrl.0.is_null() {                         // 控件不存在或未公开
                return Err(format!("DTS 控件 {name} 不可用（{hr:#x}）")); // 报错
            }                                                       // 判断结束
            let f: unsafe extern "system" fn(*mut c_void, i32) -> i32 = ctrl.call(8); // Value setter
            let hr = f(ctrl.0, *value);                             // 写入控制值（实时通知 APO 并落盘）
            if hr < 0 { return Err(format!("写入 DTS 控件 {name}={value} 失败: {hr:#x}")); } // 失败
        }                                                           // 循环结束
        Ok(())                                                      // 成功
    }                                                               // unsafe 结束
}                                                                   // set_controls 结束

/// 将 EQ / DTS 控件写入 NGENUITY 同源 COM 通道。                                  // 在调用线程初始化 COM，退出时反初始化
pub fn apply_controls(mode_name: &str, controls: &[(String, i32)]) -> Result<(), String> { // 入口
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok(); // 初始化 MTA COM
    let result = (|| -> Result<(), String> {                         // 作用域确保释放
        let session = connect(mode_name)?;                          // 连接目标端点与模式
        set_controls(&session, controls)                            // 写入全部控件
    })();                                                           // 执行结束
    if initialized { unsafe { CoUninitialize(); } }                 // 反初始化（RPC_E_CHANGED_MODE 时不调用）
    result                                                          // 返回结果
}                                                                   // apply_controls 结束
