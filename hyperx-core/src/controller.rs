// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// 耳机高层控制器：将 0x21 命令封装为「连接 / 电量 / 充电 / 定时器 / 侧音 / 语音提示 / 麦克风」语义。 // 与 WinRazer MouseController 同构

use crate::protocol::*;                                             // 引入协议常量
use crate::transport::{HyperXTransport, TransportError};            // 引入传输抽象
use serde::{Deserialize, Serialize};                                // 序列化派生

/// 耳机当前完整快照（供 REST API 与 UI 渲染）。                         // 所有字段均为缓存值，避免频繁 HID 读取
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HeadsetSnapshot {                                        // 快照结构
    pub connected: bool,                                            // 耳机是否开机并已配对
    pub battery_percent: u8,                                        // 电量百分比 0..=100
    pub charging: bool,                                             // 是否正在充电
    pub sleep_timer: SleepTimer,                                    // 自动关机定时器
    pub sidetone: bool,                                             // 麦克风监听（侧音）开关
    pub voice_prompts: bool,                                        // 语音提示开关
    pub real_device: bool,                                          // 是否真机模式
    pub model: String,                                              // 型号展示名
}                                                                   // 结构体结束

impl Default for SleepTimer {                                       // 定时器默认值
    fn default() -> Self { Self::Min10 }                            // 默认 10 分钟
}                                                                   // impl 结束

/// 面向业务与服务端的高层控制器。                                       // T 可为 RealTransport 或 MockTransport
pub struct HyperXController<T: HyperXTransport> {                   // 泛型控制器
    transport: T,                                                   // 底层传输
    state: HeadsetSnapshot,                                         // 缓存快照
}                                                                   // 结构体结束

impl<T: HyperXTransport> HyperXController<T> {                      // 控制器实现
    /// 由任意传输构造控制器。                                          // 构造时根据传输类型设置型号
    pub fn new(transport: T) -> Self {                              // 构造函数
        let real_device = transport.is_real();                      // 真机标志
        let model = if real_device {                                // 型号文案
            "HyperX Cloud Alpha Wireless".to_string()               // 真机型号
        } else {                                                    // 模拟模式
            "HyperX Cloud Alpha Wireless (模拟)".to_string()        // 模拟标识
        };                                                          // 分支结束
        Self {                                                      // 构造
            transport,                                              // 保存传输
            state: HeadsetSnapshot { real_device, model, ..Default::default() }, // 初始快照
        }                                                           // 返回
    }                                                               // new 结束

    /// 取得当前缓存快照的克隆。                                         // 无 HID 开销
    pub fn snapshot(&self) -> HeadsetSnapshot {                     // 取值
        self.state.clone()                                          // 克隆
    }                                                               // snapshot 结束

    /// 取得底层传输的可变引用（诊断与模拟控制用）。                       // 供服务端 sim 端点使用
    pub fn transport_mut(&mut self) -> &mut T {                     // 可变引用
        &mut self.transport                                         // 返回
    }                                                               // transport_mut 结束

    /// 批量刷新一次只读状态（连接 / 电量 / 充电 / 定时器 / 语音提示）。       // 真机以管道化合并无线往返，从 359ms 降到 199ms
    /// 真机验证 0x20/0x22/0x23 无独立状态可读，侧音由配置记忆。              // 缺失项保留上次缓存值，避免闪烁
    pub fn refresh(&mut self) -> Result<(), TransportError> {        // 刷新方法
        let cmds = [                                                // 五条只读命令按固定下标排列
            CMD_CONNECTION,                                         // 0：连接状态 1=关机 2=已连接
            CMD_BATTERY,                                            // 1：电量百分比
            CMD_CHARGING,                                           // 2：充电状态
            CMD_SLEEP_TIMER,                                        // 3：自动关机定时器
            CMD_VOICE_PROMPTS,                                      // 4：语音提示开关
        ];                                                          // 命令表结束
        let vals = self.transport.query_batch(&cmds);               // 一次批量查询全部只读状态
        let connected = vals[0].unwrap_or(1) == 2;                  // 首条失败按未连接保守处理
        self.state.connected = connected;                           // 写入连接态
        if connected {                                              // 已连接才采纳耳机侧状态
            if let Some(v) = vals[1] {                              // 电量有效
                self.state.battery_percent = v.min(100);            // 限幅 0..=100
            }                                                       // 判断结束
            if let Some(v) = vals[2] {                              // 充电有效
                self.state.charging = v != 0;                       // 0=未充 1=充电中
            }                                                       // 判断结束
        } else {                                                    // 未连接
            self.state.charging = false;                            // 不显示充电态
        }                                                           // 分支结束
        if let Some(v) = vals[3] {                                  // 定时器有效
            self.state.sleep_timer = SleepTimer::from_hardware(v);  // 解码
        }                                                           // 判断结束
        if let Some(v) = vals[4] {                                  // 语音提示有效
            self.state.voice_prompts = v != 0;                      // 解码
        }                                                           // 判断结束
        Ok(())                                                      // 刷新完成
    }                                                               // refresh 结束

    /// 只读地从传输层取单条命令的响应值。                                // 不修改缓存
    fn read_cmd(&mut self, cmd: u8) -> Result<u8, TransportError> {  // 辅助函数
        Ok(self.transport.query(cmd)?.value())                      // 提取 value 字节
    }                                                               // read_cmd 结束

    /// 设置自动关机定时器并回读校验。                                    // 返回实际生效值
    pub fn set_sleep_timer(&mut self, timer: SleepTimer) -> Result<SleepTimer, TransportError> { // 设置器
        self.transport.write(CMD_SLEEP_TIMER_SET, timer.to_hardware())?; // 写入硬件
        std::thread::sleep(std::time::Duration::from_millis(20));   // 等待设备应用
        let got = SleepTimer::from_hardware(self.read_cmd(CMD_SLEEP_TIMER)?); // 回读校验
        self.state.sleep_timer = got;                               // 更新缓存
        Ok(got)                                                     // 返回实际值
    }                                                               // set_sleep_timer 结束

    /// 设置麦克风监听（侧音）开关。                                        // 真机：0x10=1 开启 + 0x11 设等级；0x10=0 关闭
    /// 耳机无独立侧音状态读命令，因此以写入成功作为状态依据。                   // 0x22 是 0x10 写命令的 ACK 通道，不是状态查询
    pub fn set_sidetone(&mut self, on: bool) -> Result<bool, TransportError> { // 设置器
        self.transport.write(CMD_SIDETONE_SET, u8::from(on))?;      // 写使能（开=1，关=0）
        if on {                                                     // 开启时写入默认等级 2（与原厂一致）
            self.transport.write(CMD_SIDETONE_LEVEL, 2)?;           // 0x11 设侧音等级
        }                                                           // 判断结束
        self.state.sidetone = on;                                   // 更新缓存
        Ok(on)                                                      // 返回状态
    }                                                               // set_sidetone 结束

    /// 设置语音提示开关并回读校验。                                      // 对应 NGENUITY Voice Prompts
    pub fn set_voice_prompts(&mut self, on: bool) -> Result<bool, TransportError> { // 设置器
        self.transport.write(CMD_VOICE_PROMPTS_SET, u8::from(on))?; // 写入硬件
        std::thread::sleep(std::time::Duration::from_millis(20));   // 等待设备应用
        let got = self.read_cmd(CMD_VOICE_PROMPTS)? != 0;           // 回读校验
        self.state.voice_prompts = got;                             // 更新缓存
        Ok(got)                                                     // 返回实际值
    }                                                               // set_voice_prompts 结束

    /// 连接/重连后恢复用户保存的全部耳机端设置。                          // 重连约 2 秒后调用，避免固件未就绪
    pub fn apply_saved(&mut self, timer: SleepTimer, sidetone: bool, voice_prompts: bool) { // 恢复函数
        let _ = self.set_sleep_timer(timer);                        // 恢复定时器
        let _ = self.set_sidetone(sidetone);                        // 恢复侧音
        let _ = self.set_voice_prompts(voice_prompts);              // 恢复语音提示
    }                                                               // apply_saved 结束
}                                                                   // impl 结束

#[cfg(test)]                                                        // 单元测试
mod tests {                                                         // 测试模块
    use super::*;                                                   // 引入符号
    use crate::transport::MockTransport;                            // 引入模拟传输

    #[test]                                                         // 刷新与设置往返测试
    fn refresh_and_set() {                                          // 测试函数
        let mut c = HyperXController::new(MockTransport::default()); // 构造控制器
        c.refresh().unwrap();                                       // 刷新
        assert_eq!(c.snapshot().battery_percent, 82);               // 电量
        assert!(c.snapshot().connected);                            // 连接
        c.set_sleep_timer(SleepTimer::Min30).unwrap();              // 设置 30 分钟
        c.set_sidetone(false).unwrap();                             // 关闭侧音
        c.set_voice_prompts(false).unwrap();                        // 关闭语音提示
        let s = c.snapshot();                                       // 取得快照
        assert_eq!(s.sleep_timer, SleepTimer::Min30);               // 校验定时器
        assert!(!s.sidetone);                                       // 校验侧音
        assert!(!s.voice_prompts);                                  // 校验语音提示
    }                                                               // 测试结束
}                                                                   // 测试模块结束
