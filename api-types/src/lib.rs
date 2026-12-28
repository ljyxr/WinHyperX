// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// 前后端共享 DTO（Lean 类型定义，避免前端手写 JSON 字段出错）。             // 与 WinRazer api-types 同构

use serde::{Deserialize, Serialize};                                // 序列化派生
use std::collections::BTreeMap;                                     // 预置增益表

/// 耳机实时状态 DTO。                                                  // GET /api/status 返回
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StatusDto {                                              // 状态结构
    pub connected: bool,                                            // 已连接/已开机
    pub battery_percent: u8,                                        // 电量百分比
    pub charging: bool,                                             // 充电中
    pub sleep_timer: u8,                                            // 自动关机分钟数（0/10/20/30）
    pub sidetone: bool,                                             // 侧音开关
    pub voice_prompts: bool,                                        // 语音提示开关
    pub simulated: bool,                                            // 是否模拟模式
    pub real_device: bool,                                          // 是否真机模式
    pub model: String,                                              // 型号展示名
    pub smart_state: String,                                        // 保留字段：连接态文案
}                                                                   // 结构体结束

/// 综合设置 DTO。                                                      // GET/PUT /api/settings
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SettingsDto {                                            // 设置结构
    pub low_battery_alert_percent: u8,                              // 低电量提醒百分比（0 关闭）
}                                                                   // 结构体结束

/// 耳机端设置写入请求。                                                 // POST /api/headset
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HeadsetRequest {                                         // 请求结构
    pub sleep_timer: Option<u8>,                                    // 自动关机分钟数
    pub sidetone: Option<bool>,                                     // 侧音开关
    pub voice_prompts: Option<bool>,                                // 语音提示开关
}                                                                   // 结构体结束

/// 均衡器设置 DTO。                                                     // GET/PUT /api/eq
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EqDto {                                                  // EQ 结构
    pub enabled: bool,                                              // 是否启用
    pub preamp_db: f32,                                             // 预放大 dB
    pub gains_db: Vec<f32>,                                         // 10 段增益 dB
    pub preset: String,                                             // 预设名称
    #[serde(default)]                                               // DTS Headphone:X 空间音效开关（与 NGENUITY 同步）
    pub dts_enabled: bool,                                          // SFX:Eagle-TBHDX Enable
    #[serde(default)]                                               // 只读：是否检测到 DTS APO4 驱动
    pub dts_available: bool,                                        // DTS APO 是否存在
    #[serde(default)]                                               // 只读：是否已授权写入 DTS APO 注册表键
    pub dts_authorized: bool,                                       // 免 UAC 写权限状态
    #[serde(default)]                                               // 只读：当前 DTS 运行模式
    pub operating_mode: String,                                     // 如 APO4-Game1
    #[serde(default)]                                               // 只读：是否处于不依赖 NGENUITY 驱动的独立模式
    pub standalone: bool,                                           // true=本地配置/HID 独立运行，不加载 DTS APO4
    #[serde(default)]                                               // 只读：6 个预置当前有效 10 段增益（含用户保存的修改）
    pub presets: BTreeMap<String, Vec<f32>>,                        // UI 点击预置/显示保存状态用
    #[serde(default)]                                               // 只读：6 个预置出厂初始 10 段增益
    pub preset_defaults: BTreeMap<String, Vec<f32>>,                // UI「重置」用
}                                                                   // 结构体结束

/// 保存某个预置的当前增益。                                             // PUT /api/eq/preset/save
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PresetSaveRequest {                                      // 保存请求
    pub name: String,                                               // 预置名（含「自定义」）
    pub gains_db: Vec<f32>,                                         // 要保存的 10 段 dB
}                                                                   // 结构体结束

/// 重置某个预置为出厂初始设定。                                         // POST /api/eq/preset/reset
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PresetResetRequest {                                     // 重置请求
    pub name: String,                                               // 预置名（含「自定义」）
}                                                                   // 结构体结束

/// 统一 API 包装（成功返回 data，失败返回 error 文案）。                    // 前端统一处理
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiResult<T> {                                           // 包装结构
    pub ok: bool,                                                   // 是否成功
    #[serde(skip_serializing_if = "Option::is_none")]                // 成功时省略错误字段
    pub error: Option<String>,                                      // 错误信息
    #[serde(skip_serializing_if = "Option::is_none")]                // 失败时省略数据字段
    pub data: Option<T>,                                            // 业务数据
}                                                                   // 结构体结束

impl<T> ApiResult<T> {                                              // 构造辅助
    pub fn ok(data: T) -> Self {                                    // 成功构造
        Self { ok: true, error: None, data: Some(data) }             // 返回
    }                                                               // ok 结束
    pub fn err(msg: impl Into<String>) -> Self {                    // 失败构造
        Self { ok: false, error: Some(msg.into()), data: None }      // 返回
    }                                                               // err 结束
}                                                                   // impl 结束

/// 空响应体（用于只需表达成功/失败的写操作）。                              // 与 WinRazer Empty 同义
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Empty {}                                                 // 空结构
