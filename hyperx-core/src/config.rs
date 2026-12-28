// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// HyperXAlpha 全局配置：独立存放于 %APPDATA%\HyperXAlpha\config.json，不接触 WinRazer 配置。 // 与 WinRazer 相同持久化策略

use crate::protocol::SleepTimer;                                    // 自动关机定时器类型
use serde::{Deserialize, Serialize};                                // 序列化派生
use std::collections::BTreeMap;                                     // 预置覆盖表（按名称有序）
use std::path::PathBuf;                                             // 路径类型

/// 10 段 EQ 的增益数组（dB，索引 0..10 对应 31Hz..16kHz）。               // 通过 DTS APO4 生效，独立模式下保存在本地配置
pub const EQ_BANDS: usize = 10;                                     // 频段数量
/// 10 段均衡器中心频率（Hz），与 NGENUITY 常用 10 段布局一致。             // 用于生成 PK Filter
pub const EQ_FREQS: [u32; EQ_BANDS] = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000]; // 频率表
/// 单个频段允许的最大增益（dB）。                                        // UI 滑块 ±12 dB
pub const EQ_MAX_GAIN: f32 = 12.0;                                  // 增益上限
/// 预置名称表（「自定义」与内置预置同级，用户保存的曲线存放在 presets 覆盖表中）。 // 前后端与 API 共用
pub const PRESET_NAMES: [&str; 6] = [                                // 6 个预置
    "平直", "低音增强", "人声清晰", "竞技定位", "Harman 校正", "自定义", // 顺序即 UI 展示顺序
];                                                                  // 表结束

/// 某个预置的出厂初始 10 段 dB 设定；未知名称返回 None。                   // 「重置」据此恢复
pub fn default_preset_gains(name: &str) -> Option<Vec<f32>> {       // 查询函数
    let g: [f32; EQ_BANDS] = match name {                           // 匹配名称
        "平直" => [0.0; EQ_BANDS],                                  // 无修饰
        "低音增强" => [6.0, 5.0, 4.0, 2.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0], // 强调双音腔低频
        "人声清晰" => [-2.0, -1.0, 0.0, 2.0, 3.0, 4.0, 2.0, 0.0, -1.0, -1.0], // 人声突出
        "竞技定位" => [-2.0, -1.0, 0.0, 1.0, 1.0, 2.0, 3.0, 3.0, 2.0, 1.0], // 脚步声定位
        "Harman 校正" => [4.0, 3.0, 2.0, 0.0, -1.0, -1.0, 0.0, 1.0, 2.0, 1.0], // 近似 Harman 曲线
        "自定义" => [0.0; EQ_BANDS],                                // 自定义出厂为平直
        _ => return None,                                           // 未知预置
    };                                                              // 匹配结束
    Some(g.to_vec())                                                // 返回副本
}                                                                   // default_preset_gains 结束

/// 全部预置的出厂初始设定表。                                            // 供 GET /api/eq 下发给前端
pub fn default_presets() -> BTreeMap<String, Vec<f32>> {            // 构造函数
    PRESET_NAMES.iter().filter_map(|n| default_preset_gains(n).map(|g| (n.to_string(), g))).collect() // 收集
}                                                                   // default_presets 结束

/// 全局配置结构。                                                     // 字段均带 serde default，兼容旧版本文件
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {                                                 // 配置结构
    #[serde(default = "version_one")]                               // 缺省配置版本 1
    pub version: u32,                                               // 结构版本号
    #[serde(default = "default_low_battery")]                       // 缺省低电量阈值 20%
    pub low_battery_alert_percent: u8,                              // 0=关闭提醒，1..=100=百分比
    #[serde(default)]                                               // 用户是否显式修改过耳机端设置（未改过则不覆盖硬件）
    pub headset_initialized: bool,                                  // 首次运行保护标记
    #[serde(default)]                                               // 耳机端保存的设置
    pub headset: HeadsetSettings,                                   // 自动关机/侧音/语音提示
    #[serde(default)]                                               // EQ 配置
    pub eq: EqSettings,                                             // 10 段 EQ 参数（DTS APO4 / 独立模式共用）
}                                                                   // 结构体结束

fn version_one() -> u32 { 1 }                                       // 默认版本
fn default_low_battery() -> u8 { 20 }                               // 默认低电量提醒 20%

/// 耳机端硬件设置（重连后自动恢复）。                                    // 仅包含确实由 0x21 命令控制的项
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HeadsetSettings {                                        // 耳机设置
    #[serde(default)]                                               // 缺省 10 分钟
    pub sleep_timer: SleepTimer,                                    // 自动关机定时器
    #[serde(default)]                                               // 缺省关闭侧音
    pub sidetone: bool,                                             // 麦克风监听
    #[serde(default = "yes")]                                       // 缺省开启语音提示
    pub voice_prompts: bool,                                        // 语音提示
}                                                                   // 结构体结束

fn yes() -> bool { true }                                           // 布尔默认值 true

impl Default for HeadsetSettings {                                  // 默认耳机设置
    fn default() -> Self {                                          // 默认值
        Self { sleep_timer: SleepTimer::Min10, sidetone: false, voice_prompts: true } // 填充
    }                                                               // default 结束
}                                                                   // impl 结束

/// 10 段均衡器配置。                                                   // 保存增益、预放大与预设名
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EqSettings {                                             // EQ 配置
    #[serde(default)]                                               // 是否启用 EQ
    pub enabled: bool,                                              // 关时输出空配置
    #[serde(default = "default_preamp")]                            // 缺省 -6 dB 防削波
    pub preamp_db: f32,                                             // 预放大增益
    #[serde(default = "default_gains")]                             // 缺省 10 段全 0
    pub gains_db: Vec<f32>,                                         // 10 个频段的增益
    #[serde(default = "default_preset")]                            // 缺省预设名
    pub preset: String,                                             // 当前预设名（平直/低音/人声/竞技/自定义）
    #[serde(default)]                                               // 用户显式设定过的 DTS:X 开关；None 表示沿用驱动当前值
    pub dts_enabled: Option<bool>,                                  // 持久化 DTS Headphone:X，防止重启或 NGENUITY 回放覆盖
    #[serde(default)]                                               // 用户对预置的覆盖值（含「自定义」保存的曲线）
    pub presets: BTreeMap<String, Vec<f32>>,                        // 键为预置名，值为 10 段 dB；未覆盖项用出厂默认
}                                                                   // 结构体结束

fn default_preamp() -> f32 { -6.0 }                                 // 默认预放大 -6 dB
fn default_gains() -> Vec<f32> { vec![0.0; EQ_BANDS] }              // 默认平直
fn default_preset() -> String { "平直".to_string() }                // 默认预设名

impl Default for EqSettings {                                       // 默认 EQ
    fn default() -> Self {                                          // 默认值
        Self {                                                      // 填充
            enabled: false,                                         // EQ 默认关
            preamp_db: default_preamp(),                            // 预放大
            gains_db: default_gains(),                              // 10 段增益
            preset: default_preset(),                               // 预设名
            dts_enabled: None,                                      // 首次启动沿用驱动当前 DTS 状态
            presets: BTreeMap::new(),                               // 尚无用户保存的预置修改
        }                                                           // 返回
    }                                                               // default 结束
}                                                                   // impl 结束

impl EqSettings {                                                   // EQ 辅助方法
    /// 归一化增益数组长度，防止旧配置缺段或多段导致越界。                   // 保证恰好 10 段
    pub fn normalized_gains(&self) -> Vec<f32> {                    // 归一化
        let mut gains = vec![0.0f32; EQ_BANDS];                     // 创建 10 段全 0
        for (i, g) in self.gains_db.iter().take(EQ_BANDS).enumerate() { // 拷贝已有频段
            gains[i] = g.clamp(-EQ_MAX_GAIN, EQ_MAX_GAIN);          // 限幅
        }                                                           // 循环结束
        gains                                                       // 返回
    }                                                               // normalized_gains 结束

    /// 某个预置当前生效的 10 段 dB（用户保存值优先，否则出厂默认）。         // 未知预置返回 None
    pub fn preset_gains(&self, name: &str) -> Option<Vec<f32>> {     // 查询函数
        let fallback = default_preset_gains(name)?;                 // 未知预置直接拒绝
        let raw = match self.presets.get(name) {                    // 查找用户覆盖
            Some(v) if v.len() == EQ_BANDS => v.clone(),            // 长度正确则采用
            _ => fallback,                                          // 否则回退出厂值
        };                                                          // 匹配结束
        Some(raw.into_iter().map(|g| g.clamp(-EQ_MAX_GAIN, EQ_MAX_GAIN)).collect()) // 限幅
    }                                                               // preset_gains 结束

    /// 全部 6 个预置当前生效的设定表（供 GET /api/eq 下发前端）。            // 含「自定义」与用户保存值
    pub fn effective_presets(&self) -> BTreeMap<String, Vec<f32>> { // 构造函数
        PRESET_NAMES.iter().filter_map(|n| self.preset_gains(n).map(|g| (n.to_string(), g))).collect() // 收集
    }                                                               // effective_presets 结束
}                                                                   // impl 结束

impl Default for Config {                                           // 默认配置
    fn default() -> Self {                                          // 默认值
        Self {                                                      // 填充
            version: 1,                                             // 版本 1
            low_battery_alert_percent: default_low_battery(),       // 20% 提醒
            headset_initialized: false,                             // 首次运行不覆盖硬件
            headset: HeadsetSettings::default(),                    // 默认耳机设置
            eq: EqSettings::default(),                              // 默认 EQ
        }                                                           // 返回
    }                                                               // default 结束
}                                                                   // impl 结束

impl Config {                                                       // 配置持久化
    /// 配置文件路径：%APPDATA%\HyperXAlpha\config.json。                // 与 WinRazer 分离
    pub fn path() -> PathBuf {                                      // 路径函数
        let base = std::env::var("APPDATA")                         // 读取 APPDATA 环境变量
            .map(PathBuf::from)                                     // 转为 PathBuf
            .unwrap_or_else(|_| std::env::temp_dir());              // 缺失回退临时目录
        base.join("HyperXAlpha").join("config.json")                // 拼接路径
    }                                                               // path 结束

    /// 读取配置；文件缺失或损坏时返回默认配置。                           // 不因配置问题阻断启动
    pub fn load() -> Self {                                         // 加载
        std::fs::read_to_string(Self::path())                       // 读取文本
            .ok()                                                   // 失败转 None
            .and_then(|s| serde_json::from_str(&s).ok())            // 解析 JSON
            .unwrap_or_default()                                    // 回退默认
    }                                                               // load 结束

    /// 原子写入配置（先写临时文件再重命名）。                             // 避免断电导致配置半截
    pub fn save(&self) -> Result<(), String> {                      // 保存
        let path = Self::path();                                    // 目标路径
        if let Some(dir) = path.parent() {                          // 取得父目录
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?; // 确保目录存在
        }                                                           // 判断结束
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?; // 序列化
        let tmp = path.with_extension("json.tmp");                  // 临时文件
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;     // 写临时文件
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;   // 原子替换
        Ok(())                                                      // 成功
    }                                                               // save 结束

    /// 旧版 Equalizer APO 配置文件路径（保留兼容，当前不再使用）。          // 仅用于旧配置迁移参考
    #[allow(dead_code)]
    pub fn eq_file() -> PathBuf {                                   // 路径函数
        Self::path().parent().map(std::path::Path::to_path_buf)      // 取得配置目录
            .unwrap_or_else(std::env::temp_dir)                      // 异常回退临时目录
            .join("eq.txt")                                          // 拼接 EQ 文件名
    }                                                               // eq_file 结束
}                                                                   // impl 结束

#[cfg(test)]                                                        // 单元测试
mod tests {                                                         // 测试模块
    use super::*;                                                   // 引入符号

    #[test]                                                         // 默认配置校验
    fn defaults() {                                                 // 测试函数
        let c = Config::default();                                  // 构造默认配置
        assert_eq!(c.low_battery_alert_percent, 20);                // 低电量阈值
        assert_eq!(c.headset.sleep_timer, SleepTimer::Min10);       // 定时器
        assert_eq!(c.eq.normalized_gains().len(), EQ_BANDS);        // EQ 段数
    }                                                               // 测试结束
}                                                                   // 测试模块结束
