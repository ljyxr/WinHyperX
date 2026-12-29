// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// DTS APO4 直连：与 HyperX NGENUITY 共用同一套注册表参数真源。              // 不再写 Equalizer APO（官方列为冲突软件）
// 真机链路：DtsHPXV2Apo4Service + HKLM\SOFTWARE\DTS\APO\{endpoint_guid}。    // EQ 与 DTS Headphone:X 参数均在此处实时生效

use crate::dts_com;                                                 // DTS APO4 官方 COM 实时控制通道
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};           // 后台补发线程去重与意图代次
use std::sync::{Arc, Mutex};                                        // 待补发期望值保护与退出标志
use std::thread;                                                    // 后台补发线程
use std::time::Duration;                                            // 补发退避间隔
use hyperx_core::config::{EQ_BANDS, EQ_FREQS};                     // 10 段频段数与展示频率表
use windows::core::PCWSTR;                                          // Win32 宽字符指针
use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree, WIN32_ERROR}; // 句柄与错误码
use windows::Win32::Security::{                                     // 安全描述符与令牌
    DACL_SECURITY_INFORMATION, GetTokenInformation, NO_INHERITANCE, TokenUser, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::Security::Authorization::{                      // ACL 编辑接口
    SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE,
    SE_REGISTRY_KEY, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows::Win32::System::Registry::{                             // 注册表读写与枚举
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_BINARY,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken}; // 当前进程令牌

/// 音频端点友好名称属性键（Windows Core Audio 标准属性）。                 // 用于按型号定位端点 GUID
const PKEY_DEVICE_FRIENDLY_NAME: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},6"; // 设备显示名
/// 目标耳机名称（与真机 MMDevices 中的友好名称完全一致）。                  // 避免误改其他 DTS 设备
const HEADSET_NAME: &str = "HyperX Cloud Alpha Wireless";           // 耳机型号名
/// MMDevices 渲染端点根键。                                              // 枚举所有输出端点
const MMDEVICES_RENDER: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render"; // 输出设备根
/// DTS APO4 全局参数根键。                                              // 每个端点 GUID 对应一个子键
const DTS_APO_ROOT: &str = r"SOFTWARE\DTS\APO";                      // DTS 参数根
/// 待补发到 COM 的最新期望音频状态（注册表已落盘，COM 瞬态不可用时由后台重试）。 // 始终代表用户最后一次操作
struct DesiredAudio {                                               // 期望状态
    spec: dts_com::AudioApplySpec,                                  // NGENUITY 同源完整下发请求
    synced: bool,                                                   // 是否已全部模式下发成功
}                                                                   // 结构结束
static DESIRED: Mutex<Option<DesiredAudio>> = Mutex::new(None);     // 全局期望值
static RETRY_ACTIVE: AtomicBool = AtomicBool::new(false);           // 后台补发线程运行标记
/// 用户真实意图（仅由 config.json 启动时或用户 PUT 更新）：漂移守卫唯一基准。 // 恢复过程绝不改写它，避免旧值回潮
static INTENT: Mutex<Option<(std::time::Instant, dts_com::AudioApplySpec)>> = Mutex::new(None); // 用户意图
static INTENT_GEN: AtomicU64 = AtomicU64::new(0);                   // 意图代次：防止看门狗拿旧意图覆盖新操作
static DRIFT_RECOVERING: AtomicBool = AtomicBool::new(false);       // 防止 GET 与后台看门狗并发恢复
static APPLY_BUSY: AtomicBool = AtomicBool::new(false);             // 阻止看门狗在 apply() 写注册表/COM 的中途误判漂移

/// DTS 参数块中的单条「名称=值」记录。                                     // 真机所有条目均为 kind=6（ASCII 字符串）
#[derive(Clone, Debug, PartialEq)]
struct Entry {                                                      // 参数条目
    name: String,                                                   // 参数名（UTF-16LE 存储）
    flag: u32,                                                      // 真机恒为 1（启用标记）
    kind: u8,                                                       // 真机恒为 6（字符串型）
    value: String,                                                  // 参数值（ASCII 字符串）
}                                                                   // 结构体结束

/// 对外暴露的 DTS 音频状态（供 /api/eq 返回）。                              // 全部来自真机注册表实时读取
#[derive(Clone, Debug)]
pub struct DtsState {                                               // 状态结构
    pub available: bool,                                            // 找到耳机对应的 DTS APO 键
    pub authorized: bool,                                           // 当前进程是否具有写权限
    pub apo_enabled: bool,                                          // APO4-Process Enable（总开关）
    pub dts_enabled: bool,                                          // SFX:Eagle-TBHDX Enable（空间音效）
    pub eq_enabled: bool,                                           // SFX:Eagle-GEQ Enable（均衡器）
    pub gains_db: Vec<f32>,                                         // 10 段 GEQ 增益（整数 dB）
    pub operating_mode: String,                                     // 当前 DTS 运行模式
    pub endpoint_guid: String,                                      // 匹配到的音频端点 GUID
}                                                                   // 结构体结束

impl Default for DtsState {                                         // 默认状态（无 DTS APO 环境）
    fn default() -> Self {                                          // 构造
        Self {                                                      // 字段
            available: false,                                       // 未找到
            authorized: false,                                      // 未授权
            apo_enabled: false,                                     // 未启用
            dts_enabled: false,                                     // 未启用
            eq_enabled: false,                                      // 未启用
            gains_db: vec![0.0; EQ_BANDS],                          // 平直
            operating_mode: String::new(),                          // 空模式
            endpoint_guid: String::new(),                           // 空 GUID
        }                                                           // 返回
    }                                                               // 构造结束
}                                                                   // impl 结束

/// 一次 DTS 音频写入（仅修改传入的 Some 字段）。                              // 便于开关与滑块独立提交
#[derive(Clone, Debug, Default)]
pub struct DtsPatch {                                               // 补丁结构
    pub dts_enabled: Option<bool>,                                  // DTS Headphone:X 开关
    pub eq_enabled: Option<bool>,                                   // 均衡器开关
    pub gains_db: Option<Vec<f32>>,                                 // 10 段增益
}                                                                   // 结构体结束

/// 把 UTF-8 字符串转为 NUL 结尾的 UTF-16 向量（供 Win32 API 使用）。           // 宽字符参数统一入口
fn wide(s: &str) -> Vec<u16> {                                      // 转换函数
    s.encode_utf16().chain(std::iter::once(0)).collect()            // 追加结尾 NUL
}                                                                   // wide 结束

/// 打开 64 位视图下的注册表键（只读或读写）。                                 // KEY_WOW64_64KEY 防止 32 位视图重定向
fn open_key(path: &str, access: u32) -> Option<HKEY> {              // 打开函数
    let name = wide(path);                                          // 路径转宽字符
    let mut key = HKEY::default();                                  // 接收句柄
    let flags = windows::Win32::System::Registry::REG_SAM_FLAGS(access | 0x100); // 附加 KEY_WOW64_64KEY
    let rc: WIN32_ERROR = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(name.as_ptr()), None, flags, &mut key) }; // 调用
    if rc.0 == 0 { Some(key) } else { None }                        // 成功返回句柄
}                                                                   // open_key 结束

/// 读取 REG_SZ 值。                                                       // 用于设备友好名称与运行模式
fn read_string(key: HKEY, name: &str) -> Option<String> {           // 读取函数
    let value_name = wide(name);                                    // 值名转宽字符
    let mut len = 0u32;                                             // 接收字节长度
    let rc = unsafe { RegQueryValueExW(key, PCWSTR(value_name.as_ptr()), None, None, None, Some(&mut len)) }; // 先查长度
    if rc.0 != 0 || len == 0 { return None; }                       // 失败或空值
    let mut buf = vec![0u8; len as usize];                          // 分配缓冲
    let rc = unsafe { RegQueryValueExW(key, PCWSTR(value_name.as_ptr()), None, None, Some(buf.as_mut_ptr()), Some(&mut len)) }; // 读取内容
    if rc.0 != 0 { return None; }                                   // 读取失败
    let units = (len / 2) as usize;                                 // UTF-16 码元数
    let s = String::from_utf16_lossy(&buf[..units * 2].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<u16>>()); // 转字符串
    Some(s.trim_end_matches('\0').to_string())                      // 去掉结尾 NUL
}                                                                   // read_string 结束

/// 读取 REG_BINARY 值。                                                   // 用于 DTS 参数块
fn read_binary(key: HKEY, name: &str) -> Option<Vec<u8>> {          // 读取函数
    let value_name = wide(name);                                    // 值名转宽字符
    let mut len = 0u32;                                             // 接收字节长度
    let rc = unsafe { RegQueryValueExW(key, PCWSTR(value_name.as_ptr()), None, None, None, Some(&mut len)) }; // 先查长度
    if rc.0 != 0 || len == 0 { return None; }                       // 失败或空值
    let mut buf = vec![0u8; len as usize];                          // 分配缓冲
    let rc = unsafe { RegQueryValueExW(key, PCWSTR(value_name.as_ptr()), None, None, Some(buf.as_mut_ptr()), Some(&mut len)) }; // 读取内容
    if rc.0 != 0 { return None; }                                   // 读取失败
    buf.truncate(len as usize);                                     // 截断到实际长度
    Some(buf)                                                       // 返回
}                                                                   // read_binary 结束

/// 写入 REG_BINARY 值。                                                   // 写回 DTS 参数块
fn write_binary(key: HKEY, name: &str, data: &[u8]) -> Result<(), String> { // 写入函数
    let value_name = wide(name);                                    // 值名转宽字符
    let rc = unsafe { RegSetValueExW(key, PCWSTR(value_name.as_ptr()), None, REG_BINARY, Some(data)) }; // 写二进制
    if rc.0 == 0 { Ok(()) } else { Err(format!("RegSetValueExW({name}) 失败: {}", rc.0)) } // 结果
}                                                                   // write_binary 结束

/// 解析 DTS APO4 参数块。                                                  // 格式：[u32 名称字节数][u32 flag][u32 值字节数][UTF-16LE 名称][u8 kind][ASCII 值]
fn parse_block(data: &[u8]) -> Vec<Entry> {                         // 解析函数
    let mut out = Vec::new();                                       // 结果列表
    let mut off = 0usize;                                           // 当前偏移
    while off + 12 <= data.len() {                                  // 至少有 12 字节头
        let name_bytes = u32::from_le_bytes(data[off..off + 4].try_into().unwrap()) as usize; // 名称字节数
        let flag = u32::from_le_bytes(data[off + 4..off + 8].try_into().unwrap()); // 标记
        let val_bytes = u32::from_le_bytes(data[off + 8..off + 12].try_into().unwrap()) as usize; // 值字节数
        off += 12;                                                  // 跳过头
        if name_bytes == 0 || name_bytes % 2 != 0 || name_bytes > 1024 || off + name_bytes + 1 + val_bytes > data.len() { // 合法性校验
            break;                                                  // 格式异常则停止
        }                                                           // 判断结束
        let units: Vec<u16> = data[off..off + name_bytes].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect(); // 解码 UTF-16LE 名称
        let name = String::from_utf16_lossy(&units);                // 参数名
        off += name_bytes;                                          // 跳过名称
        let kind = data[off];                                       // 类型标记（真机为 6）
        off += 1;                                                   // 跳过类型
        let value = String::from_utf8_lossy(&data[off..off + val_bytes]).into_owned(); // 参数值
        off += val_bytes;                                           // 跳过值
        out.push(Entry { name, flag, kind, value });                // 收录条目
    }                                                               // 循环结束
    out                                                             // 返回
}                                                                   // parse_block 结束

/// 序列化 DTS APO4 参数块（保持原条目顺序与类型）。                           // 与 parse_block 互为逆运算
fn build_block(entries: &[Entry]) -> Vec<u8> {                      // 构造块
    let mut out = Vec::new();                                       // 输出缓冲
    for e in entries {                                              // 逐条编码
        let name_u16: Vec<u16> = e.name.encode_utf16().collect();   // 名称转 UTF-16 码元
        let name_bytes = (name_u16.len() * 2) as u32;               // 名称字节数
        let val = e.value.as_bytes();                               // 值字节
        out.extend_from_slice(&name_bytes.to_le_bytes());           // 写名称长度
        out.extend_from_slice(&e.flag.to_le_bytes());               // 写 flag
        out.extend_from_slice(&(val.len() as u32).to_le_bytes());   // 写值长度
        for u in name_u16 { out.extend_from_slice(&u.to_le_bytes()); } // 写 UTF-16LE 名称
        out.push(e.kind);                                           // 写类型标记
        out.extend_from_slice(val);                                 // 写值
    }                                                               // 循环结束
    out                                                             // 返回
}                                                                   // build_block 结束

/// 就地更新某个参数值；不存在则在末尾追加一条标准条目。                         // 返回是否发生变化
fn set_value(entries: &mut Vec<Entry>, name: &str, value: &str) -> bool { // 更新函数
    if let Some(e) = entries.iter_mut().find(|e| e.name == name) {   // 查找已有条目
        if e.value == value { return false; }                        // 未变化
        e.value = value.to_string();                                // 更新值
        return true;                                                // 已变化
    }                                                               // 查找结束
    entries.push(Entry { name: name.to_string(), flag: 1, kind: 6, value: value.to_string() }); // 追加新条目
    true                                                            // 已变化
}                                                                   // set_value 结束

/// 读取某个参数值。                                                       // 简化查询
fn get_value<'a>(entries: &'a [Entry], name: &str) -> Option<&'a str> { // 查询函数
    entries.iter().find(|e| e.name == name).map(|e| e.value.as_str()) // 返回首次匹配
}                                                                   // get_value 结束

/// 把用户 dB 增益转换为 DTS GEQ 控件的 0.1 dB 整数字符串。                    // 实测：写 120 ≈ +12 dB、写 60 ≈ +6 dB
fn gain_str(g: f32) -> String {                                     // 格式化
    let tenths = (g.clamp(-12.0, 12.0) * 10.0).round() as i32;        // dB → 0.1 dB，限幅 ±120
    format!("{tenths}")                                             // 十进制整数字符串
}                                                                   // gain_str 结束

/// 把 DTS GEQ 控件的 0.1 dB 整数字符串还原为用户 dB。                         // 供 read_state 显示为界面 dB
fn gain_from_raw(v: &str) -> f32 {                                  // 解析函数
    let tenths = v.trim().parse::<f32>().unwrap_or(0.0);            // 读取整数刻度
    (tenths / 10.0).clamp(-12.0, 12.0)                              // 换算回 dB 并限幅
}                                                                   // gain_from_raw 结束

/// 根据音频端点友好名定位耳机对应的 DTS APO 键路径。                            // 返回 HKLM\SOFTWARE\DTS\APO\{GUID} 与 GUID
fn locate_apo_key() -> Option<(String, String)> {                   // 定位函数
    let root = open_key(MMDEVICES_RENDER, KEY_READ.0)?;             // 打开渲染端点根键
    let mut idx = 0u32;                                             // 枚举索引
    loop {                                                          // 遍历端点
        let mut buf = [0u16; 128];                                  // 子键名缓冲
        let mut len = buf.len() as u32;                             // 缓冲长度
        let rc = unsafe { RegEnumKeyExW(root, idx, Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) }; // 枚举
        if rc.0 != 0 { break; }                                     // 枚举结束
        idx += 1;                                                   // 下一个
        let guid = String::from_utf16_lossy(&buf[..len as usize]);  // GUID 字符串
        let prop_path = format!("{MMDEVICES_RENDER}\\{guid}\\Properties"); // 属性子键
        if let Some(pk) = open_key(&prop_path, KEY_READ.0) {        // 打开属性
            let friendly = read_string(pk, PKEY_DEVICE_FRIENDLY_NAME).unwrap_or_default(); // 友好名
            unsafe { let _ = RegCloseKey(pk); }                             // 关闭属性键
            if friendly.eq_ignore_ascii_case(HEADSET_NAME) {        // 命中耳机
                let apo = format!("{DTS_APO_ROOT}\\{guid}");        // DTS APO 子键路径
                if open_key(&apo, KEY_READ.0).is_some() {           // 确认 APO 已安装
                    return Some((apo, guid));                       // 返回结果
                }                                                   // 判断结束
            }                                                       // 判断结束
        }                                                           // 判断结束
    }                                                               // 循环结束
    unsafe { let _ = RegCloseKey(root); }                                   // 关闭根键
    None                                                            // 未找到
}                                                                   // locate_apo_key 结束

/// 读取当前 DTS APO 状态（EQ 开关、10 段增益、DTS 空间音效、授权状态）。         // 只读，无副作用
pub fn read_state() -> DtsState {                                   // 读取函数
    let mut st = DtsState::default();                               // 默认状态
    let Some((path, guid)) = locate_apo_key() else { return st; };  // 未找到则直接返回
    st.available = true;                                            // 标记已找到 APO
    st.endpoint_guid = guid;                                        // 记录端点
    if let Some(k) = open_key(&path, KEY_READ.0 | KEY_SET_VALUE.0) { // 尝试以写权限打开
        st.authorized = true;                                       // 具有写权限
        unsafe { let _ = RegCloseKey(k); }                                  // 关闭
    }                                                               // 判断结束
    let Some(k) = open_key(&path, KEY_READ.0) else { return st; };  // 只读打开
    let Some(curr) = read_binary(k, "DtsApoCurrOpMode") else {      // 当前运行模式
        unsafe { let _ = RegCloseKey(k); } return st;                       // 读取失败返回
    };                                                              // 读取结束
    let mode = get_value(&parse_block(&curr), "APO4-Operating Mode").unwrap_or("APO4-Game1").to_string(); // 模式名
    st.operating_mode = mode.clone();                               // 保存模式
    if let Some(g) = read_binary(k, "DtsApoGlobal") {               // 全局参数
        st.apo_enabled = get_value(&parse_block(&g), "APO4-Process Enable") == Some("1"); // APO 总开关
    }                                                               // 判断结束
    let mode_value = format!("ApoOpMode:{mode}/APO4-Headphone");    // 当前模式对应的参数块名
    if let Some(raw) = read_binary(k, &mode_value) {                // 读取参数块
        let entries = parse_block(&raw);                            // 解析
        st.eq_enabled = get_value(&entries, "SFX:Eagle-GEQ Enable") == Some("1"); // EQ 开关
        // NGENUITY 用 OpMode=APO4-Game2 表示 DTS 空间音效开启；Game1 不公开 TBHDX 控件
        st.dts_enabled = mode.contains("APO4-Game2")                 // 首选：当前运行模式为 Game2
            || get_value(&entries, "SFX:Eagle-TBHDX Enable") == Some("1"); // 兼容：旧版 TBHDX 注册表开关
        for i in 0..EQ_BANDS {                                      // 逐段读取增益
            let name = format!("SFX:Eagle-GEQ Band{i} Gain");       // 参数名
            let raw = get_value(&entries, &name).unwrap_or("0");     // 读取 0.1 dB 整数字符串
            st.gains_db[i] = gain_from_raw(raw);                    // 换算回 dB 并写回对应档位
        }                                                           // 循环结束
    }                                                               // 判断结束
    unsafe { let _ = RegCloseKey(k); }                                      // 关闭键
    st                                                              // 返回状态
}                                                                   // read_state 结束

/// 把旧版按 1 dB 写入的 GEQ 增益一次性迁移为 DTS 真实的 0.1 dB 刻度。           // 启动调用一次
/// 判定依据：旧值绝对值在 1..=12 且非 10 的倍数；新刻度下该范围仅代表 0.1..1.2 dB，界面不会写入
pub fn migrate_legacy_gains() -> bool {                              // 迁移函数
    let Some((path, _)) = locate_apo_key() else { return false; };  // 未找到 APO
    let Some(k) = open_key(&path, KEY_READ.0 | KEY_SET_VALUE.0) else { return false; }; // 无写权限则跳过
    let result = (|| -> Option<(bool, Vec<f32>, usize)> {           // 作用域确保关闭键
        let mut legacy = false;                                     // 是否为旧刻度
        let mut all: Vec<(String, Vec<Entry>)> = Vec::new();        // 缓存全部模式块
        for mode in dts_com::EQ_MODES {                             // 遍历全部模式
            let vn = format!("ApoOpMode:{mode}/APO4-Headphone");    // 参数块名
            let Some(raw) = read_binary(k, &vn) else { continue };  // 块不存在跳过
            let entries = parse_block(&raw);                        // 解析
            for i in 0..EQ_BANDS {                                  // 逐段检查
                let name = format!("SFX:Eagle-GEQ Band{i} Gain");   // 控件名
                if let Some(v) = get_value(&entries, &name).and_then(|s| s.parse::<i32>().ok()) {
                    if v.abs() >= 1 && v.abs() <= 12 && v % 10 != 0 { legacy = true; } // 命中旧刻度
                }                                                   // 判断结束
            }                                                       // 循环结束
            all.push((vn, entries));                                // 缓存
        }                                                           // 循环结束
        if !legacy { return None; }                                 // 新刻度无需迁移
        let mut controls: Vec<(String, i32)> = Vec::new();          // 待 COM 下发控件
        for (vn, mut entries) in all {                              // 逐模式迁移
            for i in 0..EQ_BANDS {                                  // 逐段 ×10
                let name = format!("SFX:Eagle-GEQ Band{i} Gain");   // 控件名
                if let Some(e) = entries.iter_mut().find(|e| e.name == name) { // 命中
                    let v = e.value.parse::<i32>().unwrap_or(0) * 10; // 1 dB → 0.1 dB 刻度
                    e.value = format!("{v}");                       // 写回条目
                    controls.push((name, v));                       // 记录下发值
                }                                                   // 判断结束
            }                                                       // 循环结束
            if let Err(err) = write_binary(k, &vn, &build_block(&entries)) { // 持久化
                log::warn!("DTS GEQ 刻度迁移写入 {vn} 失败: {err}"); // 记录失败
            }                                                       // 判断结束
        }                                                           // 循环结束
        let curr_raw = read_binary(k, "DtsApoCurrOpMode").unwrap_or_default(); // 当前模式
        let curr_parsed = parse_block(&curr_raw);                   // 解析当前模式块（延长借用生命周期）
        let curr_mode = get_value(&curr_parsed, "APO4-Operating Mode").unwrap_or("APO4-Game1").to_string(); // 模式名
        let curr_entries = parse_block(&read_binary(k, &format!("ApoOpMode:{curr_mode}/APO4-Headphone")).unwrap_or_default()); // 当前块
        let geq_on = get_value(&curr_entries, "SFX:Eagle-GEQ Enable") == Some("1"); // EQ 开关
        let gains: Vec<f32> = (0..EQ_BANDS).map(|i| {               // 读取迁移后的 10 段 dB
            gain_from_raw(get_value(&curr_entries, &format!("SFX:Eagle-GEQ Band{i} Gain")).unwrap_or("0")) // 换算为 dB
        }).collect();                                              // 收集
        Some((geq_on, gains, controls.len()))                        // 返回迁移结果
    })();                                                           // 执行结束
    unsafe { let _ = RegCloseKey(k); }                                      // 关闭键
    let Some((eq_enabled, gains_db, count)) = result else { return false; }; // 无需迁移
    log::info!("DTS GEQ 增益刻度已从 1 dB 迁移为 0.1 dB（{count} 个控件）"); // 日志
    let state = read_state();                                       // 读取迁移后状态
    let spec = dts_com::AudioApplySpec {                            // 构造 NGENUITY 同源下发请求
        endpoint_guid: state.endpoint_guid,                         // 端点 GUID
        eq_enabled,                                                 // EQ 开关
        gains_db,                                                   // 10 段 dB
        dts_enabled: state.dts_enabled,                             // DTS 空间音效
    };                                                              // 请求结束
    match dts_com::apply_like_ngenuity(&spec) {                     // 单次 COM 会话按 NGENUITY 时序下发
        Ok(report) => schedule_com_sync(spec, report.complete()),   // 登记并按需补发
        Err(e) => { log::warn!("DTS GEQ 迁移 COM 下发失败，将补发: {e}"); schedule_com_sync(spec, false); } // 重试
    }                                                               // match 结束
    true                                                            // 已迁移
}                                                                   // migrate_legacy_gains 结束

/// 标记最新期望值已同步，或启动一次后台补发（COM 控件集瞬态不可用时自动重试）。    // 失败不阻断前台操作
fn schedule_com_sync(spec: dts_com::AudioApplySpec, synced: bool) { // 调度函数
    {                                                               // 作用域释放锁后再启线程
        let mut desired = DESIRED.lock().unwrap_or_else(|e| e.into_inner()); // 取期望值锁
        *desired = Some(DesiredAudio { spec, synced });              // 覆盖为用户最新一次操作
    }                                                               // 释放锁
    if synced { return; }                                           // 已全部下发则无需补发
    if RETRY_ACTIVE.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return;                                                     // 已有补发线程在跑，它会读取最新期望值
    }                                                               // 去重结束
    thread::spawn(|| {                                              // 后台补发线程（不阻塞 HTTP）
        for delay_ms in [400, 1000, 2000, 4000, 8000] {             // 退避重试，覆盖 APO 重建窗口
            thread::sleep(Duration::from_millis(delay_ms));         // 等待窗口恢复
            let snapshot = {                                        // 取出当前期望值
                let desired = DESIRED.lock().unwrap_or_else(|e| e.into_inner()); // 加锁
                desired.as_ref().map(|d| (d.spec.clone(), d.synced)) // 克隆快照
            };                                                      // 释放锁
            let Some((spec, false)) = snapshot else { break; };     // 已同步或无期望值则退出
            match dts_com::apply_like_ngenuity(&spec) {             // NGENUITY 同源完整下发
                Ok(report) if report.complete() => {                // 全部成功
                    let mut desired = DESIRED.lock().unwrap_or_else(|e| e.into_inner()); // 加锁
                    if let Some(d) = desired.as_mut() { d.synced = true; } // 标记完成
                    log::info!("DTS APO COM sync complete across {} modes", report.ok_modes); // 日志
                    break;                                          // 退出重试
                }                                                   // 成功分支结束
                Ok(report) => log::warn!("DTS COM pending modes {:?}: {}", report.failed_modes, report.errors.join("; ")), // 部分模式仍不可用
                Err(e) => log::warn!("DTS COM retry failed: {e}"),  // 会话不可用
            }                                                       // match 结束
        }                                                           // 重试循环结束
        RETRY_ACTIVE.store(false, Ordering::Release);               // 释放补发标记
    });                                                             // 线程结束
}                                                                   // schedule_com_sync 结束

/// 将 EQ/DTS 目标值持久化到全部 7 个 DTS 模式并切换当前运行模式。    // 注册表先行与 COM 后兜底共用同一函数
fn persist_audio_registry(                                          // 持久化函数
    k: HKEY,                                                        // 可写 APO 键句柄
    eq_enabled: bool,                                               // EQ 开关
    gains_db: &[f32],                                               // 10 段 dB
    dts_enabled: bool,                                              // DTS:X 空间音效
) -> Result<(), String> {                                           // 返回写入错误
    // 确保 APO 总处理已开启：绝不做 0→1 切换（会让 DTS 服务把指针值写回该字段并导致音频链旁路）
    if let Some(g) = read_binary(k, "DtsApoGlobal") {               // 读取全局块
        let mut global = parse_block(&g);                           // 解析
        if set_value(&mut global, "APO4-Process Enable", "1") {     // 总开关原本异常
            write_binary(k, "DtsApoGlobal", &build_block(&global))?; // 修正为 "1"
        }                                                           // 判断结束
        if set_value(&mut global, "APO4-Auto Content Mode Enable", "0") { // 关闭自动内容模式（NGENUITY 同源）
            write_binary(k, "DtsApoGlobal", &build_block(&global))?; // 写回
        }                                                           // 判断结束
    }                                                               // 读取结束
    // Windows 会按音频流类别（音乐/电影/语音/游戏）切换 ApoOpMode，必须逐模式同步
    for mode in dts_com::EQ_MODES {                                 // 遍历全部支持 GEQ 的模式
        let mode_value = format!("ApoOpMode:{mode}/APO4-Headphone"); // 参数块名
        let Some(raw) = read_binary(k, &mode_value) else { continue }; // 块不存在时等待 COM 补建
        let mut entries = parse_block(&raw);                        // 解析
        let mut changed = false;                                    // 当前块变更标记
        changed |= set_value(&mut entries, "SFX:Eagle-GEQ Enable", if eq_enabled { "1" } else { "0" }); // EQ 开关
        for (i, g) in gains_db.iter().enumerate() {                 // 逐段写入
            let name = format!("SFX:Eagle-GEQ Band{i} Gain");       // 参数名
            changed |= set_value(&mut entries, &name, &gain_str(*g)); // 写 0.1 dB 刻度整数
        }                                                           // 循环结束
        if get_value(&entries, "SFX:Eagle-TBHDX Enable").is_some() { // 仅该模式公开 TBHDX 控件
            changed |= set_value(&mut entries, "SFX:Eagle-TBHDX Enable", if dts_enabled { "1" } else { "0" }); // 空间音效
        }                                                           // 判断结束
        if changed { write_binary(k, &mode_value, &build_block(&entries))?; } // 有变化才写回
    }                                                               // 循环结束
    // 同步当前运行模式指针：NGENUITY 的 DTS 开关实际切换 Game1↔Game2
    let target_mode = if dts_enabled { "APO4-Game2" } else { "APO4-Game1" }; // 目标模式
    if let Some(raw) = read_binary(k, "DtsApoCurrOpMode") {         // 读取当前模式块
        let mut entries = parse_block(&raw);                        // 解析
        if set_value(&mut entries, "APO4-Operating Mode", target_mode) { // 模式需要切换
            write_binary(k, "DtsApoCurrOpMode", &build_block(&entries))?; // 写回
        }                                                           // 判断结束
    }                                                               // 判断结束
    Ok(())                                                          // 写入完成
}                                                                   // persist_audio_registry 结束

/// 目标音频状态是否已经与真源注册表一致。                                // 用于判断 COM 下发是否被服务延迟回写覆盖
fn matches_state(curr: &DtsState, spec: &dts_com::AudioApplySpec) -> bool { // 比对函数
    curr.eq_enabled == spec.eq_enabled                              // EQ 开关一致
        && curr.dts_enabled == spec.dts_enabled                     // DTS 模式一致
        && curr.gains_db.len() == spec.gains_db.len()               // 段数一致
        && curr.gains_db.iter().zip(spec.gains_db.iter()).all(|(a, b)| (a - b).abs() < 0.05) // 10 段 0.1dB 内一致
}                                                                   // matches_state 结束

/// 将补丁写入全部 DTS 运行模式注册表，再按 NGENUITY 时序经官方 COM 激活并下发。   // 注册表持久化 + COM 实时通知 + 回写兜底
pub fn apply(patch: &DtsPatch) -> Result<DtsState, String> {        // 写入函数
    // 写入期间屏蔽漂移守卫，防止它在注册表刚改、COM 尚未下发完的窗口用旧意图把新设置拽回
    for _ in 0..100 {                                                // 最多等待其他 apply 完成 2 秒
        if !APPLY_BUSY.swap(true, Ordering::AcqRel) { break; }       // 取得占用标记
        thread::sleep(Duration::from_millis(20));                    // 等待在途下发结束
    }                                                                // 等待结束
    struct BusyGuard;                                                // RAII：任何返回路径都释放占用标记
    impl Drop for BusyGuard { fn drop(&mut self) { APPLY_BUSY.store(false, Ordering::Release); } } // 释放
    let _busy = BusyGuard;                                           // 持有至函数结束
    let (path, guid) = locate_apo_key().ok_or_else(|| "未检测到 HyperX Cloud Alpha Wireless 的 DTS APO 驱动，请先在 NGENUITY 中安装 DTS 音频驱动".to_string())?; // 定位
    let k = open_key(&path, KEY_READ.0 | KEY_SET_VALUE.0).ok_or_else(|| "DTS APO 键无写权限，请点击「授权音频控制」完成一次管理员授权".to_string())?; // 打开可写键
    let result = (|| -> Result<dts_com::AudioApplySpec, String> {   // 作用域用于确保关闭键；返回完整下发请求
        if let Some(gains) = &patch.gains_db {                      // 提前校验 10 段增益
            if gains.len() != EQ_BANDS { return Err(format!("均衡器需要 {EQ_BANDS} 段增益")); } // 段数校验
        }                                                           // 判断结束
        let curr = read_state();                                    // 读取当前真源状态（合并未变更字段）
        let eq_enabled = patch.eq_enabled.unwrap_or(curr.eq_enabled); // 最终 EQ 开关
        let gains_db = patch.gains_db.clone().unwrap_or(curr.gains_db); // 最终 10 段 dB
        let dts_enabled = patch.dts_enabled.unwrap_or(curr.dts_enabled); // 最终 DTS 开关
        let spec = dts_com::AudioApplySpec {                        // 构造 NGENUITY 同源请求
            endpoint_guid: guid.clone(),                            // 端点 GUID
            eq_enabled,                                             // EQ 开关
            gains_db: gains_db.clone(),                             // 10 段 dB
            dts_enabled,                                            // DTS 空间音效
        };                                                          // 请求结束
        // 在写任何真源之前先把本次目标登记为意图，避免看门狗读到中间态时按上一条旧意图恢复
        seed_last_applied(eq_enabled, gains_db.clone(), dts_enabled, guid.clone()); // 先登记意图
        persist_audio_registry(k, eq_enabled, &gains_db, dts_enabled)?; // 注册表先行持久化全部 7 模式
        Ok(spec)                                                    // 返回待 COM 下发请求
    })();                                                           // 执行结束
    unsafe { let _ = RegCloseKey(k); }                                      // 关闭键
    let spec = result?;                                             // 传播注册表写入错误
    let report = match dts_com::apply_like_ngenuity(&spec) {        // 常驻 COM 连接按 NGENUITY 时序下发
        Ok(report) => report,                                       // 统计结果
        Err(e) => {                                                 // COM 会话整体不可用
            log::warn!("DTS COM apply failed, will retry: {e}");    // 日志
            dts_com::ComApplyReport::default()                      // 空统计触发补发
        }                                                           // 失败分支结束
    };                                                              // match 结束
    if !report.complete() {                                         // 活动模式暂不可用
        log::warn!("DTS COM partially applied, pending {:?}: {}", report.failed_modes, report.errors.join("; ")); // 日志
    }                                                               // 判断结束
    // 用目标值再次校准注册表，确保 GET 与漂移守卫读到真值（常驻 COM 连接下服务不再异步刷回旧缓存）
    if let Some(k2) = open_key(&path, KEY_READ.0 | KEY_SET_VALUE.0) { // 重新打开可写键
        let _ = persist_audio_registry(k2, spec.eq_enabled, &spec.gains_db, spec.dts_enabled); // 兜底校准
        unsafe { let _ = RegCloseKey(k2); }                         // 关闭键
    }                                                               // 判断结束
    let synced = report.complete() && matches_state(&read_state(), &spec); // 校验最终真值
    schedule_com_sync(spec.clone(), synced);                        // 登记期望值并按需补发
    Ok(read_state())                                                // 返回最新注册表状态
}                                                                   // apply 结束

/// 漂移守卫：若 NGENUITY 或 DTS 服务回写覆盖了我们的 EQ/DTS，自动按最近一次期望值恢复。 // 由 GET /api/eq 低频调用
pub fn ensure_applied() {                                           // 守卫函数
    if DRIFT_RECOVERING.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return;                                                     // 已有恢复在进行，避免并发竞争
    }                                                               // 去重结束
    let result = ensure_applied_inner();                            // 执行实际校验与恢复
    DRIFT_RECOVERING.store(false, Ordering::Release);               // 释放恢复标记
    if let Err(e) = result { log::warn!("漂移守卫检查失败: {e}"); } // 仅记录，不影响前台操作
}                                                                   // ensure_applied 结束

/// 漂移守卫内部实现（调用方已持有去重标记）。                          // 返回注册表/恢复错误
fn ensure_applied_inner() -> Result<(), String> {                   // 内部函数
    let snapshot = {                                                // 取出用户真实意图与代次
        let guard = INTENT.lock().unwrap_or_else(|e| e.into_inner()); // 加锁
        guard.as_ref().map(|(t, s)| (t.elapsed(), s.clone()))       // 克隆快照与经过时长
    };                                                              // 释放锁
    let Some((elapsed, spec)) = snapshot else { return Ok(()); };   // 尚无下发记录
    if APPLY_BUSY.load(Ordering::Acquire) { return Ok(()); }        // 有下发正在进行，跳过本轮检查
    if elapsed < Duration::from_secs(2) { return Ok(()); }          // 避免与刚完成的下发重复竞争
    let gen = INTENT_GEN.load(Ordering::Acquire);                   // 记录当前意图代次
    let curr = read_state();                                        // 读取当前真源
    if matches_state(&curr, &spec) { return Ok(()); }               // 与用户意图一致则直接返回
    // 读注册表期间用户可能已提交新设定；若代次变化则放弃本次旧意图恢复
    if INTENT_GEN.load(Ordering::Acquire) != gen { return Ok(()); }
    log::info!("检测到 DTS EQ/DTS 状态漂移，自动按 WinHyperX 设定恢复"); // 日志
    let patch = DtsPatch {                                          // 构造恢复补丁
        eq_enabled: Some(spec.eq_enabled),                          // EQ 开关
        gains_db: Some(spec.gains_db),                              // 10 段增益
        dts_enabled: Some(spec.dts_enabled),                        // DTS 开关
    };                                                              // 补丁结束
    apply(&patch).map(|_| ())                                       // 静默恢复，不弹错误
}                                                                   // ensure_applied_inner 结束

/// 启动时把 config.json 中的用户意图登记为漂移守卫基准。              // 防止启动阶段被 NGENUITY 回放覆盖
pub fn seed_last_applied(eq_enabled: bool, gains_db: Vec<f32>, dts_enabled: bool, endpoint_guid: String) {
    let spec = dts_com::AudioApplySpec {                            // 完整 NGENUITY 同源下发请求
        endpoint_guid,                                              // 音频端点 GUID
        eq_enabled,                                                 // EQ 开关
        gains_db,                                                   // 10 段 dB
        dts_enabled,                                                // DTS:X 开关
    };                                                              // 请求结束
    *INTENT.lock().unwrap_or_else(|e| e.into_inner()) = Some((std::time::Instant::now(), spec)); // 写入用户意图
    INTENT_GEN.fetch_add(1, Ordering::AcqRel);                     // 递增代次，作废旧恢复流程
}                                                                   // seed_last_applied 结束

/// 用户 PUT 成功后登记新意图（漂移守卫据此检测并恢复）。              // 与 apply() 下发记录彻底分离
pub fn set_intent(eq_enabled: bool, gains_db: Vec<f32>, dts_enabled: bool, endpoint_guid: String) {
    seed_last_applied(eq_enabled, gains_db, dts_enabled, endpoint_guid); // 复用写入逻辑
}                                                                   // set_intent 结束

/// 后台每 2 秒校验 DTS 真源，托盘模式（UI 不轮询）也能防 NGENUITY 回写。 // 空闲时仅读注册表，开销极低
pub fn spawn_drift_watchdog(shutdown: Arc<AtomicBool>) {            // 启动看门狗
    thread::spawn(move || {                                         // 独立后台线程
        while !shutdown.load(Ordering::Relaxed) {                   // 未退出时循环
            thread::sleep(Duration::from_secs(2));                  // 2 秒间隔
            if shutdown.load(Ordering::Relaxed) { break; }          // 退出时立即停止
            ensure_applied();                                       // 有漂移才写 COM，无漂移仅读注册表
        }                                                           // 循环结束
    });                                                             // 线程结束
}                                                                   // spawn_drift_watchdog 结束

/// 为当前用户授予该 DTS APO 键的读写权限（须以管理员权限调用）。                 // 一次授权后 WinHyperX 普通权限即可免 UAC 实时调 EQ/DTS
pub fn grant_access() -> Result<(), String> {                       // 授权函数（已可写则幂等，否则补写 ACL）
    let (path, _) = locate_apo_key().ok_or("未检测到 DTS APO 键，无法授权")?; // 定位
    if read_state().authorized {                                    // 当前进程已具备写权限（Authenticated Users 默认可写）
        log::info!("DTS APO already writable; skipping ACL edit");  // 记录
        return Ok(());                                              // 直接成功
    }                                                               // 判断结束
    let key_path = wide(&path);                                     // 路径转宽字符
    let process = unsafe { GetCurrentProcess() };                   // 当前进程伪句柄
    let mut token = HANDLE::default();                              // 接收令牌
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.is_err() { // 打开令牌
        return Err("获取进程令牌失败".into());                      // 返回错误
    }                                                               // 判断结束
    let mut len = 0u32;                                             // 需要的缓冲长度
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut len) }; // 先查长度
    if len == 0 { return Err("获取用户 SID 长度失败".into()); }     // 失败
    let mut buf = vec![0u8; len as usize];                          // 分配缓冲
    unsafe { GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr() as *mut core::ffi::c_void), len, &mut len) }.map_err(|e| format!("获取用户 SID 失败: {e}"))?; // 读取令牌用户
    let user: TOKEN_USER = unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const TOKEN_USER) }; // 解析 TOKEN_USER
    let ea = EXPLICIT_ACCESS_W {                                    // 显式授权项
        grfAccessPermissions: KEY_READ.0 | KEY_SET_VALUE.0,         // 只读 + 写值
        grfAccessMode: GRANT_ACCESS,                                // 允许
        grfInheritance: NO_INHERITANCE,                             // 不继承
        Trustee: TRUSTEE_W {                                        // 受托人 = 当前用户 SID
            pMultipleTrustee: std::ptr::null_mut(),                 // 无多重受托人
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,          // 单受托人
            TrusteeForm: TRUSTEE_IS_SID,                            // 以 SID 指定
            TrusteeType: TRUSTEE_IS_USER,                           // 用户类型
            ptstrName: windows::core::PWSTR(user.User.Sid.0 as *mut u16), // SID 指针
        },                                                          // 受托人结束
    };                                                              // 授权项结束
    let mut new_acl = std::ptr::null_mut();                         // 接收新 DACL
    let rc = unsafe { SetEntriesInAclW(Some(&[ea]), None, &mut new_acl) }; // 合并现有 ACL 并追加授权
    if rc.0 != 0 { return Err(format!("构造 ACL 失败: {}", rc.0)); } // 失败
    let rc = unsafe { SetNamedSecurityInfoW(PCWSTR(key_path.as_ptr()), SE_REGISTRY_KEY, DACL_SECURITY_INFORMATION, None, None, Some(new_acl.cast_const()), None) }; // 写回 DACL
    unsafe { LocalFree(Some(HLOCAL(new_acl.cast()))) };              // 释放 ACL 内存
    if rc.0 == 0 { Ok(()) } else { Err(format!("设置注册表权限失败: {}", rc.0)) } // 结果
}                                                                   // grant_access 结束

/// 以管理员权限静默重启自身执行 `--grant-dts-acl`（仅授权一次）。              // SW_HIDE=0 不弹命令行，仅弹系统 UAC
pub fn elevate_grant() -> Result<(), String> {                      // 提权函数
    #[cfg(windows)]                                                 // 仅 Windows
    {
        #[link(name = "shell32")]                                   // ShellExecuteW 位于 shell32.dll
        extern "system" {                                           // 系统函数声明
            fn ShellExecuteW(hwnd: isize, operation: *const u16, file: *const u16, parameters: *const u16, directory: *const u16, show_cmd: i32) -> isize; // 声明
        }                                                           // 声明结束
        let exe = std::env::current_exe().map_err(|e| e.to_string())?; // 当前单 EXE 路径
        let op: Vec<u16> = "runas\0".encode_utf16().collect();      // 请求提权
        let file: Vec<u16> = wide(&exe.to_string_lossy());          // 程序路径
        let args: Vec<u16> = "--grant-dts-acl\0".encode_utf16().collect(); // 提权子命令
        let ret = unsafe { ShellExecuteW(0, op.as_ptr(), file.as_ptr(), args.as_ptr(), std::ptr::null(), 0) }; // 静默提权
        if ret <= 32 { return Err(format!("需要管理员授权音频控制（ShellExecuteW={ret}）")); } // 取消或失败
        Ok(())                                                      // 已发起提权
    }                                                               // Windows 结束
    #[cfg(not(windows))]                                            // 非 Windows
    { Err("DTS APO 仅支持 Windows".into()) }                        // 返回错误
}                                                                   // elevate_grant 结束

/// 常用 EQ 预设（直接复用 core 的唯一出厂表，避免测试与实现分叉）。           // 返回 10 段整数 dB 增益
#[cfg(test)]
pub fn preset_gains(name: &str) -> Option<Vec<f32>> {               // 预设函数
    hyperx_core::config::default_preset_gains(name)                 // 委托 core
}                                                                   // preset_gains 结束

/// 频段展示频率（仅用于 UI 标签，与 EQ_FREQS 同源）。                          // 保留导出供文档与测试
#[allow(dead_code)]
pub fn eq_frequencies() -> &'static [u32] {                         //  accessor
    &EQ_FREQS                                                       // 返回静态表
}                                                                   // eq_frequencies 结束

#[cfg(test)]                                                        // 单元测试
mod tests {                                                         // 测试模块
    use super::*;                                                   // 引入符号

    #[test]                                                         // 参数块编解码往返测试
    fn block_roundtrip() {                                          // 测试函数
        let entries = vec![                                         // 构造两条真实参数
            Entry { name: "APO4-Operating Mode".into(), flag: 1, kind: 6, value: "APO4-Game1".into() }, // 模式
            Entry { name: "SFX:Eagle-GEQ Band0 Gain".into(), flag: 1, kind: 6, value: "6".into() }, // 增益
        ];                                                          // 条目结束
        let raw = build_block(&entries);                            // 编码
        assert_eq!(parse_block(&raw), entries);                     // 解码一致
    }                                                               // 测试结束

    #[test]                                                         // 预设段数与限幅测试
    fn presets_length() {                                           // 测试函数
        for name in hyperx_core::config::PRESET_NAMES {             // 遍历全部 6 个预置（含自定义）
            let g = preset_gains(name).unwrap();                    // 查询
            assert_eq!(g.len(), EQ_BANDS);                          // 段数正确
            assert!(g.iter().all(|v| (-12.0..=12.0).contains(v)));  // 增益在范围内
        }                                                           // 循环结束
    }                                                               // 测试结束

    #[test]                                                         // GEQ 0.1 dB 刻度编解码测试
    fn gain_unit_conversion() {                                     // 测试函数
        assert_eq!(gain_str(6.0), "60");                            // +6 dB → 60
        assert_eq!(gain_str(-12.0), "-120");                        // -12 dB → -120
        assert_eq!(gain_str(20.0), "120");                          // 限幅 +12 dB
        assert_eq!(gain_from_raw("60"), 6.0);                       // 60 → +6 dB
        assert_eq!(gain_from_raw("-120"), -12.0);                   // -120 → -12 dB
        assert_eq!(gain_from_raw("bad"), 0.0);                      // 非法值回落平直
    }                                                               // 测试结束

    #[test]                                                         // DTS 参数块解析真机样本
    fn parse_real_sample() {                                        // 测试函数
        let mut raw = Vec::new();                                   // 构造样本
        for (name, value) in [("APO4-Process Enable", "1"), ("SFX:Eagle-TBHDX Enable", "0")] { // 两组
            let nb = (name.encode_utf16().count() * 2) as u32;      // 名称字节数
            raw.extend_from_slice(&nb.to_le_bytes());               // 写入
            raw.extend_from_slice(&1u32.to_le_bytes());             // flag
            raw.extend_from_slice(&(value.len() as u32).to_le_bytes()); // 值长度
            for u in name.encode_utf16() { raw.extend_from_slice(&u.to_le_bytes()); } // 名称
            raw.push(6);                                            // kind
            raw.extend_from_slice(value.as_bytes());                // 值
        }                                                           // 循环结束
        let entries = parse_block(&raw);                            // 解析
        assert_eq!(get_value(&entries, "APO4-Process Enable"), Some("1")); // 校验
        assert_eq!(get_value(&entries, "SFX:Eagle-TBHDX Enable"), Some("0")); // 校验
    }                                                               // 测试结束
}                                                                   // 测试模块结束
