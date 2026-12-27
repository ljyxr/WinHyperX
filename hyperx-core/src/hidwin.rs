// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// Windows 原生 HID 传输层：SetupAPI 枚举 + hid.dll Feature/Interrupt 读写。 // 纯 Rust 绑定 Win32，无需驱动或第三方 DLL
// 精确定位 MI_03 COL01 供应商集合（UsagePage 0xFF43 / Usage 0x0202），      // 避免误操作 COL02 消费控制集合与 COM3 串口
// 不独占设备：以共享读写方式打开，允许 NGENUITY 与系统音频同时工作。          // 与雷云/NGENUITY 共存

use crate::protocol::{VID_HYPERX, VENDOR_USAGE, VENDOR_USAGE_PAGE}; // 引入 VID 与集合标识
use std::ffi::OsString;                                             // Windows 宽路径字符串
use std::os::windows::ffi::{OsStrExt, OsStringExt};                 // UTF-16 编解码扩展
use windows::core::{GUID, PCWSTR};                                  // GUID 与宽字符指针
use windows::Win32::Devices::DeviceAndDriverInstallation::{         // SetupAPI 枚举接口
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows::Win32::Devices::HumanInterfaceDevice::{                // hid.dll 能力查询与 Feature 读写
    HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetFeature, HidD_GetPreparsedData,
    HidD_GetProductString, HidD_SetFeature, HidP_GetCaps, HIDD_ATTRIBUTES, HIDP_CAPS,
    PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE, ERROR_IO_PENDING}; // 句柄、关闭与异步挂起码
use windows::Win32::Storage::FileSystem::{                          // CreateFileW / ReadFile / WriteFile
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_SHARE_MODE, OPEN_EXISTING,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResultEx, OVERLAPPED}; // 重叠 IO 与超时控制
use windows::Win32::System::Threading::{CreateEventW, ResetEvent}; // 重叠 IO 事件对象与重置

/// GUID_DEVINTERFACE_HID                                            // Windows HID 接口类 GUID
const GUID_DEVINTERFACE_HID: GUID = GUID::from_u128(0x4D1E55B2_F16F_11CF_88CB_001111000030); // 标准 GUID
const GENERIC_READ_WRITE: u32 = 0x8000_0000 | 0x4000_0000;          // GENERIC_READ | GENERIC_WRITE
const SHARE_READ_WRITE: FILE_SHARE_MODE = FILE_SHARE_MODE(1 | 2);    // FILE_SHARE_READ | FILE_SHARE_WRITE

/// 可安全移动到后台线程的 HANDLE 包装（单线程独占使用）。                 // 与 WinRazer 相同约束
#[repr(transparent)]                                                // 零开销内存布局
struct SendHandle(HANDLE);                                          // -newtype
unsafe impl Send for SendHandle {}                                  // 显式声明可 Move

/// 枚举到的一个 HID 接口及其能力。                                     // 用于筛选正确的供应商集合
#[derive(Clone, Debug)]
pub struct HidInterface {                                           // 接口描述
    pub path: OsString,                                             // CreateFileW 路径
    pub vid: u16,                                                   // USB VID
    pub pid: u16,                                                   // USB PID
    pub usage_page: u16,                                            // 顶层 Usage Page
    pub usage: u16,                                                 // 顶层 Usage
    pub input_len: u16,                                             // Input Report 字节数（含 Report ID）
    pub output_len: u16,                                            // Output Report 字节数
    pub feature_len: u16,                                           // Feature Report 字节数
    pub product: String,                                            // 硬件自报产品名
}                                                                   // 结构体结束

impl HidInterface {                                                 // 接口能力判定
    /// 是否为 Cloud Alpha Wireless 的供应商控制集合。                  // 同时校验 VID/PID 与 Usage
    pub fn is_vendor_collection(&self) -> bool {                    // 判定函数
        self.vid == VID_HYPERX                                      // VID 03F0
            && self.pid == 0x098D                                   // PID 098D（非 Alpha 2 的 08BE）
            && self.usage_page == VENDOR_USAGE_PAGE                 // 0xFF43
            && self.usage == VENDOR_USAGE                           // 0x0202
    }                                                               // 判定结束
}                                                                   // impl 结束

/// 读取 HID 设备自报的 iProduct 字符串。                               // 用于显示硬件型号
fn product_string(handle: HANDLE) -> String {                        // 工具函数
    let mut buf = [0u16; 256];                                      // UTF-16 缓冲
    if !unsafe { HidD_GetProductString(handle, buf.as_mut_ptr() as *mut core::ffi::c_void, 512) }.as_bool() { // 查询
        return String::new();                                       // 失败返回空串
    }                                                               // 判断结束
    let len = buf.iter().position(|&u| u == 0).unwrap_or(buf.len()); // 找到 NUL
    String::from_utf16_lossy(&buf[..len]).trim().to_string()        // 解码
}                                                                   // product_string 结束

/// 枚举当前系统全部 HyperX（VID 03F0）HID 接口。                        // 不独占任何设备
pub fn enumerate() -> Result<Vec<HidInterface>, String> {            // 返回接口列表
    let info = unsafe {                                             // 打开设备信息集
        SetupDiGetClassDevsW(
            Some(&GUID_DEVINTERFACE_HID),                           // HID 接口类
            PCWSTR::null(),                                         // 不限实例
            None,                                                   // 无窗口关联
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,                  // 仅当前连接设备
        )
    }
    .map_err(|e| format!("SetupDiGetClassDevsW: {e}"))?;            // 错误转换

    let mut result = Vec::new();                                    // 结果集合
    let mut index: u32 = 0;                                         // 枚举下标
    loop {                                                          // 逐个接口
        let mut iface = SP_DEVICE_INTERFACE_DATA {                  // 接口数据结构
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, // 结构体字节数
            ..Default::default()                                    // 清零
        };                                                          // 构造结束
        if unsafe { SetupDiEnumDeviceInterfaces(info, None, &GUID_DEVINTERFACE_HID, index, &mut iface) }.is_err() {
            break;                                                  // ERROR_NO_MORE_ITEMS：结束
        }                                                           // 判断结束
        index += 1;                                                 // 推进下标

        let mut required: u32 = 0;                                  // 详情缓冲长度
        unsafe {                                                    // 第一次查询长度
            let _ = SetupDiGetDeviceInterfaceDetailW(info, &iface, None, 0, Some(&mut required), None); // 第一次调用查询缓冲长度
        }                                                           // unsafe 结束
        if required == 0 {                                          // 长度无效
            continue;                                               // 跳过
        }                                                           // 判断结束
        let mut buf = vec![0u8; required as usize];                 // 分配详情缓冲
        let ptr = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W; // 转为结构体指针
        unsafe {                                                    // 填写 cbSize（x64 为 8）
            (*ptr).cbSize = if std::mem::size_of::<usize>() == 8 { 8 } else { 5 }; // 变长结构体头部大小（x64=8）
            if SetupDiGetDeviceInterfaceDetailW(info, &iface, Some(ptr), required, None, None).is_err() { // 取回设备路径
                continue;                                           // 获取失败跳过
            }                                                       // 判断结束
        }                                                           // unsafe 结束

        // 从变长结构体尾部读取以 NUL 结尾的 UTF-16 路径。                 // DevicePath 是 WCHAR[]
        let wide_ptr = unsafe { (*ptr).DevicePath.as_ptr() };       // 首字符指针
        let wide_len = unsafe {                                     // 计算长度
            let mut n = 0usize;                                     // 计数器
            while *wide_ptr.add(n) != 0 { n += 1; }                 // 扫描到 NUL
            n                                                       // 返回长度
        };                                                          // unsafe 结束
        let path = OsString::from_wide(unsafe { std::slice::from_raw_parts(wide_ptr, wide_len) }); // 构造 OsString
        if !path.to_string_lossy().to_ascii_uppercase().contains("VID_03F0") { // 只看 HyperX
            continue;                                               // 跳过其他厂商
        }                                                           // 过滤结束

        let wide: Vec<u16> = path.encode_wide().chain(std::iter::once(0)).collect(); // 转 UTF-16 空结尾
        let handle = unsafe {                                       // 零权限打开，仅查询能力
            CreateFileW(
                PCWSTR(wide.as_ptr()),                              // 设备路径
                0,                                                  // 不请求读写，避免争用
                SHARE_READ_WRITE,                                   // 共享
                None,                                               // 默认安全属性
                OPEN_EXISTING,                                      // 已存在
                FILE_FLAGS_AND_ATTRIBUTES(0),                       // 无特殊标志
                HANDLE::default(),                                  // 无模板
            )
        };                                                          // unsafe 结束
        let Ok(handle) = handle else { continue };                  // 打开失败跳过

        let mut attrs = HIDD_ATTRIBUTES::default();                 // 属性结构
        attrs.Size = std::mem::size_of::<HIDD_ATTRIBUTES>() as u32; // 大小
        let attr_ok = unsafe { HidD_GetAttributes(handle, &mut attrs) }.as_bool(); // 读取 VID/PID
        let (usage_page, usage, input_len, output_len, feature_len) = unsafe { // 解析报告描述符能力
            let mut ppd = PHIDP_PREPARSED_DATA::default();          // 预解析数据指针
            if HidD_GetPreparsedData(handle, &mut ppd).as_bool() {  // 取得预解析数据
                let mut caps = HIDP_CAPS::default();                // 能力结构
                let r = HidP_GetCaps(ppd, &mut caps);               // 读取能力
                HidD_FreePreparsedData(ppd);                        // 释放预解析数据
                if r.is_ok() {
                    (caps.UsagePage, caps.Usage, caps.InputReportByteLength, caps.OutputReportByteLength,
                     caps.FeatureReportByteLength)                  // 返回能力元组
                } else { (0, 0, 0, 0, 0) }                          // 能力读取失败
            } else { (0, 0, 0, 0, 0) }                              // 预解析失败
        };                                                          // unsafe 结束
        let product = product_string(handle);                       // 读取产品名
        unsafe { let _ = CloseHandle(handle); }                     // 关闭查询句柄

        if attr_ok {                                                // 属性有效
            result.push(HidInterface {                              // 收集接口
                path,                                               // 路径
                vid: attrs.VendorID,                                // VID
                pid: attrs.ProductID,                               // PID
                usage_page,                                         // Usage Page
                usage,                                              // Usage
                input_len,                                          // Input 长度
                output_len,                                         // Output 长度
                feature_len,                                        // Feature 长度
                product,                                            // 产品名
            });                                                     // push 结束
        }                                                           // 判断结束
    }                                                               // 循环结束
    unsafe { let _ = SetupDiDestroyDeviceInfoList(info); }          // 释放设备信息集
    Ok(result)                                                      // 返回列表
}                                                                   // enumerate 结束

/// 打开供应商控制接口的运行时句柄。                                    // 封装 Feature/Interrupt 读写
pub struct HidDevice {                                              // 设备句柄包装
    handle: SendHandle,                                             // Win32 HANDLE
    event: SendHandle,                                              // 复用的重叠 IO 事件句柄（避免每条命令创建/关闭内核对象）
    pub info: HidInterface,                                         // 对应的接口描述
}                                                                   // 结构体结束

impl HidDevice {                                                    // 设备读写方法
    /// 按供应商集合精确查找并打开设备。                                // 找不到返回 None
    pub fn open_vendor() -> Result<Option<Self>, String> {           // 构造函数
        let list = enumerate()?;                                    // 枚举全部 HyperX HID 接口
        let Some(info) = list.into_iter().find(|i| i.is_vendor_collection()) else { // 精确匹配 COL01
            return Ok(None);                                        // 未插入接收器
        };                                                          // 匹配结束
        let wide: Vec<u16> = info.path.encode_wide().chain(std::iter::once(0)).collect(); // 路径转 UTF-16
        let handle = unsafe {                                       // 共享读写打开
            CreateFileW(
                PCWSTR(wide.as_ptr()),                              // 设备路径
                GENERIC_READ_WRITE,                                 // 读写权限
                SHARE_READ_WRITE,                                   // 与其他软件共存
                None,                                               // 默认安全属性
                OPEN_EXISTING,                                      // 必须已存在
                FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0),  // 重叠 IO，支持读超时保护
                HANDLE::default(),                                  // 无模板
            )
        }
        .map_err(|e| format!("CreateFileW vendor interface: {e}"))?; // 错误转换
        let event = unsafe {                                        // 创建一次手动重置事件供全部重叠 IO 复用
            CreateEventW(None, true, false, None)                   // manual_reset=true，初始无信号
        }
        .map_err(|e| format!("CreateEventW HID IO: {e}"))?;          // 错误转换
        Ok(Some(Self { handle: SendHandle(handle), event: SendHandle(event), info })) // 返回设备
    }                                                               // open_vendor 结束

    /// 通过 HidD_SetFeature 写出一条 Feature Report（31 字节）。         // 对应 SET_FEATURE 控制传输
    pub fn set_feature(&self, data: &[u8]) -> Result<(), String> {   // 写 Feature
        if !unsafe { HidD_SetFeature(self.handle.0, data.as_ptr() as *mut core::ffi::c_void, data.len() as u32) }.as_bool() { // 发送 Feature 报告
            return Err(format!("HidD_SetFeature failed: {}", unsafe { windows::Win32::Foundation::GetLastError() }.0)); // 错误详情
        }                                                           // 判断结束
        Ok(())                                                      // 成功
    }                                                               // set_feature 结束

    /// 通过 HidD_GetFeature 读取一条 Feature Report（31 字节）。         // 对应 GET_FEATURE 控制传输
    pub fn get_feature(&self, data: &mut [u8]) -> Result<(), String> { // 读 Feature
        if !unsafe { HidD_GetFeature(self.handle.0, data.as_mut_ptr() as *mut core::ffi::c_void, data.len() as u32) }.as_bool() { // 读取 Feature 报告
            return Err(format!("HidD_GetFeature failed: {}", unsafe { windows::Win32::Foundation::GetLastError() }.0)); // 错误详情
        }                                                           // 判断结束
        Ok(())                                                      // 成功
    }                                                               // get_feature 结束

    /// 等待重叠 IO 完成；超时立即取消，防止拔出接收器时线程永久阻塞。         // 统一处理 WriteFile / ReadFile 的 ERROR_IO_PENDING
    fn finish_overlapped(
        &self,                                                      // 持有句柄
        ov: &mut OVERLAPPED,                                        // 本次 IO 的重叠结构
        res: windows::core::Result<()>,                             // WriteFile / ReadFile 的即时结果
        transferred: &mut u32,                                      // 实际传输字节数输出
        timeout_ms: u32,                                            // 等待上限（毫秒）
    ) -> Result<(), String> {                                       // 返回成功或可读错误
        match res {                                                 // 分支匹配
            Ok(()) => Ok(()),                                       // 同步完成
            Err(e) if e.code() == ERROR_IO_PENDING.into() => {      // 异步处理中
                let r = unsafe { GetOverlappedResultEx(self.handle.0, ov, transferred, timeout_ms, false) }; // 限时等待
                if let Err(err) = r {                               // 超时或失败
                    let _ = unsafe { CancelIoEx(self.handle.0, Some(ov)) }; // 取消挂起 IO，避免后续命令读到旧响应
                    return Err(format!("HID IO timeout/error ({timeout_ms}ms): {err}")); // 返回错误
                }                                                   // 失败判断结束
                Ok(())                                              // 完成
            }                                                       // 挂起分支结束
            Err(e) => Err(format!("HID IO failed: {e}")),           // 同步失败
        }                                                           // match 结束
    }                                                               // finish_overlapped 结束

    /// 通过 WriteFile 写出 OUTPUT/Interrupt 报告（31 字节）。             // 本机接收器 feat=0、in=out=31，实际通道为 Interrupt
    pub fn write_output_timeout(&self, data: &[u8], timeout_ms: u32) -> Result<usize, String> { // 写输出报告
        unsafe { let _ = ResetEvent(self.event.0); }                // 复用事件前清零信号，防止误判上次完成
        let mut ov = OVERLAPPED { hEvent: self.event.0, ..Default::default() }; // 绑定复用事件到重叠结构
        let mut written = 0u32;                                     // 实际写出字节数
        let res = unsafe { WriteFile(self.handle.0, Some(data), Some(&mut written), Some(&mut ov)) }; // 发起异步写
        self.finish_overlapped(&mut ov, res, &mut written, timeout_ms).map(|()| written as usize) // 限时等待并返回长度
    }                                                               // write_output_timeout 结束

    /// 通过 ReadFile 读取 INPUT/Interrupt 报告（带超时保护）。             // 对应 Linux hidraw read_timeout
    pub fn read_input_timeout(&self, data: &mut [u8], timeout_ms: u32) -> Result<usize, String> { // 读输入报告
        unsafe { let _ = ResetEvent(self.event.0); }                // 复用事件前清零信号
        let mut ov = OVERLAPPED { hEvent: self.event.0, ..Default::default() }; // 绑定复用事件
        let mut read = 0u32;                                        // 实际读取字节数
        let res = unsafe { ReadFile(self.handle.0, Some(data), Some(&mut read), Some(&mut ov)) }; // 发起异步读
        self.finish_overlapped(&mut ov, res, &mut read, timeout_ms).map(|()| read as usize) // 限时等待并返回长度
    }                                                               // read_input_timeout 结束
}                                                                   // impl 结束

impl Drop for HidDevice {                                           // 析构时关闭句柄
    fn drop(&mut self) {                                            // Drop trait
        unsafe { let _ = CloseHandle(self.event.0); }               // 关闭复用的 IO 事件句柄
        unsafe { let _ = CloseHandle(self.handle.0); }              // 关闭 Win32 设备句柄
    }                                                               // drop 结束
}                                                                   // impl Drop 结束
