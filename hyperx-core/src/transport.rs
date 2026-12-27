// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// 传输抽象层：隔离真机 HID 与可复现的模拟设备，便于服务端测试与 UI 验证。 // 与 WinRazer 的 RazerTransport 同构

use crate::hidwin::HidDevice;                                       // 真机 HID 句柄
use crate::protocol::*;                                             // 引入全部协议常量

/// 统一的传输错误类型（保留可读上下文，便于前端弹窗与日志定位）。          // 不引入 thiserror，保持单 EXE 精简
#[derive(Clone, Debug)]
pub struct TransportError(pub String);                              // 字符串错误包装

impl std::fmt::Display for TransportError {                         // 实现 Display
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { // 格式化
        write!(f, "{}", self.0)                                     // 输出内部消息
    }                                                               // fmt 结束
}                                                                   // impl 结束

impl std::error::Error for TransportError {}                        // 实现 Error trait

/// HID 传输trait：仅暴露「查询命令」与「写入命令」两个语义动作。            // 上层控制器不关心底层是 Feature 还是 Interrupt 报告
pub trait HyperXTransport: Send {                                   // trait 定义
    /// 发送读命令并等待设备返回对应命令的响应报告。                      // 返回完整的 31 字节报告
    fn query(&mut self, cmd: u8) -> Result<VendorReport, TransportError>; // 查询
    /// 发送写命令（可附带参数值）。                                    // 尽力写入，调用方可回读校验
    fn write(&mut self, cmd: u8, value: u8) -> Result<(), TransportError>; // 写入
    /// 是否为真实 HID 设备（模拟模式需要在 UI 标识）。                   // 布尔标志
    fn is_real(&self) -> bool;                                      // 类型查询
}                                                                   // trait 结束

/// 真机传输：通过 31 字节 Output/Input Interrupt Report 与接收器通信。      // 必须排空写命令 ACK，避免污染下一条查询
pub struct RealTransport {                                          // 真机实现
    device: HidDevice,                                              // 已打开的供应商集合句柄
    pending_ack: bool,                                              // 上次写命令的 ACK 是否已消费
}                                                                   // 结构体结束

impl RealTransport {                                                // 构造函数
    /// 打开 Cloud Alpha Wireless 接收器；未插入时返回 None。             // 不独占设备
    pub fn open() -> Result<Option<Self>, TransportError> {          // 构造函数
        let device = HidDevice::open_vendor().map_err(TransportError)?; // 打开供应商集合
        Ok(device.map(|device| Self { device, pending_ack: false })) // 包装为 Option
    }                                                               // open 结束

    /// 底层原始读写方法，供真机诊断命令使用。                             // 暴露原始字节便于抓包比对
    pub fn device(&self) -> &HidDevice {                             // 取得句柄引用
        &self.device                                                // 返回引用
    }                                                               // device 结束
}                                                                   // impl 结束

/// 真机 IO 超时上限（毫秒）：足以覆盖耳机无线电唤醒，又不会卡死后台线程。      // 与 HeadsetControl 的 2000ms 等价
const IO_TIMEOUT_MS: u32 = 1500;                                    // 1.5 秒
/// 写命令 ACK 短等待（毫秒）：实测 ACK 在 20ms 内到达；无 ACK 命令也不会久等。   // 0x10=0 关闭侧音不回 ACK
const ACK_WAIT_MS: u32 = 120;                                       // 120 毫秒

impl RealTransport {                                                // 真机内部辅助
    /// 排空上一条写命令可能残留的 ACK 包。                              // 防止 ACK 被当作下一条查询的响应
    fn drain_pending_ack(&mut self) {                                // 排空方法
        if !self.pending_ack { return; }                            // 无需排空
        self.pending_ack = false;                                   // 先清标记，避免重复排空
        let mut buf = [0u8; REPORT_SIZE];                           // 缓冲
        let _ = self.device.read_input_timeout(&mut buf, ACK_WAIT_MS); // 短等并丢弃 ACK（超时也忽略）
    }                                                               // drain_pending_ack 结束
}                                                                   // impl 结束

impl HyperXTransport for RealTransport {                            // 真机传输实现
    fn query(&mut self, cmd: u8) -> Result<VendorReport, TransportError> { // 查询流程
        self.drain_pending_ack();                                   // 先排空上一写命令 ACK
        let req = VendorReport::request(cmd, 0);                    // 构造 31 字节 Output Report
        self.device.write_output_timeout(&req.bytes, IO_TIMEOUT_MS).map_err(TransportError)?; // 写出请求
        for _ in 0..6 {                                             // 最多读 6 包，跳过主动事件与残留 ACK
            let mut resp = [0u8; REPORT_SIZE];                      // 31 字节 Input Report 缓冲
            let n = self.device.read_input_timeout(&mut resp, IO_TIMEOUT_MS).map_err(TransportError)?; // 限时读响应
            if n < 4 { continue; }                                  // 过短跳过
            let report = VendorReport::from_bytes(resp);            // 包装报告
            if report.is_valid() && report.cmd() == cmd {           // 匹配当前命令
                return Ok(report);                                  // 返回有效报告
            }                                                       // 匹配结束
        }                                                           // 循环结束
        Err(TransportError(format!("no matching response for cmd 0x{cmd:02x}"))) // 未匹配错误
    }                                                               // query 结束

    fn write(&mut self, cmd: u8, value: u8) -> Result<(), TransportError> { // 写入流程
        self.drain_pending_ack();                                   // 先排空上一写命令 ACK
        let req = VendorReport::request(cmd, value);                // 构造带参数的 31 字节 Output Report
        self.device.write_output_timeout(&req.bytes, IO_TIMEOUT_MS).map_err(TransportError)?; // 写出
        self.pending_ack = true;                                    // 标记可能有 ACK 待消费
        self.drain_pending_ack();                                   // 立即排空（0x10=0 无 ACK 时短超时后忽略）
        Ok(())                                                      // 成功
    }                                                               // write 结束

    fn is_real(&self) -> bool { true }                              // 真机标志
}                                                                   // impl 结束

/// 模拟传输：保存一份可复现的耳机状态，用于无硬件环境下的完整 UI 验证。      // 与 WinRazer --simulate 同定位
pub struct MockTransport {                                          // 模拟实现
    pub connected: bool,                                            // 连接状态
    pub battery_percent: u8,                                        // 电量百分比 0..=100
    pub charging: bool,                                             // 充电状态
    pub sleep_timer: u8,                                            // 自动关机分钟数
    pub sidetone: bool,                                             // 侧音开关
    pub sidetone_level: u8,                                         // 侧音等级（0x11）
    pub voice_prompts: bool,                                        // 语音提示开关
}                                                                   // 结构体结束

impl Default for MockTransport {                                    // 默认模拟状态
    fn default() -> Self {                                          // 默认值
        Self {                                                      // 填充
            connected: true,                                        // 已连接
            battery_percent: 82,                                    // 82% 电量
            charging: false,                                        // 未充电
            sleep_timer: 10,                                        // 10 分钟自动关机
            sidetone: true,                                         // 侧音开
            sidetone_level: 2,                                      // 侧音等级 2
            voice_prompts: true,                                    // 语音提示开
        }                                                           // 返回
    }                                                               // default 结束
}                                                                   // impl 结束

impl HyperXTransport for MockTransport {                            // 模拟实现
    fn query(&mut self, cmd: u8) -> Result<VendorReport, TransportError> { // 按命令返回模拟值
        let value = match cmd {                                     // 命令分支
            CMD_CONNECTION => if self.connected { 2 } else { 1 },   // 连接状态
            CMD_BATTERY => self.battery_percent.min(100),           // 电量百分比
            CMD_CHARGING => u8::from(self.charging),                // 充电
            CMD_SLEEP_TIMER => self.sleep_timer,                    // 定时器
            CMD_VOICE_PROMPTS => u8::from(self.voice_prompts),      // 语音提示
            CMD_SIDETONE_ACK => u8::from(self.sidetone),            // 侧音 ACK 通道
            _ => 0,                                                 // 未知命令返回 0
        };                                                          // match 结束
        Ok(VendorReport::from_bytes({                               // 构造响应报告
            let mut bytes = [0u8; REPORT_SIZE];                     // 零初始化
            bytes[0] = REPORT_ID;                                   // Report ID
            bytes[1] = MAGIC;                                       // 魔数
            bytes[2] = cmd;                                         // 回显命令
            bytes[3] = value;                                       // 返回值
            bytes                                                   // 返回数组
        }))                                                         // 包装结束
    }                                                               // query 结束

    fn write(&mut self, cmd: u8, value: u8) -> Result<(), TransportError> { // 修改模拟状态
        match cmd {                                                 // 命令分支
            CMD_SIDETONE_SET => self.sidetone = value != 0,         // 侧音开关
            CMD_SIDETONE_LEVEL => self.sidetone_level = value,      // 侧音等级
            CMD_SLEEP_TIMER_SET => self.sleep_timer = value,        // 定时器
            CMD_VOICE_PROMPTS_SET => self.voice_prompts = value != 0, // 语音提示
            _ => {}                                                 // 其余忽略
        }                                                           // match 结束
        Ok(())                                                      // 成功
    }                                                               // write 结束

    fn is_real(&self) -> bool { false }                             // 模拟标志
}                                                                   // impl 结束

#[cfg(test)]                                                        // 单元测试
mod tests {                                                         // 测试模块
    use super::*;                                                   // 引入符号

    #[test]                                                         // 模拟读电量测试
    fn mock_battery() {                                             // 测试函数
        let mut t = MockTransport::default();                       // 构造模拟设备
        let r = t.query(CMD_BATTERY).unwrap();                      // 读电量
        assert_eq!(r.value(), 82);                                  // 校验默认电量
    }                                                               // 测试结束

    #[test]                                                         // 模拟写回读测试
    fn mock_roundtrip() {                                           // 测试函数
        let mut t = MockTransport::default();                       // 构造模拟设备
        t.write(CMD_SLEEP_TIMER_SET, 30).unwrap();                  // 写定时器 30 分钟
        assert_eq!(t.query(CMD_SLEEP_TIMER).unwrap().value(), 30);  // 回读一致
        t.write(CMD_SIDETONE_SET, 0).unwrap();                      // 关闭侧音
        assert_eq!(t.query(CMD_SIDETONE_ACK).unwrap().value(), 0);  // 回读关闭
    }                                                               // 测试结束
}                                                                   // 测试模块结束
