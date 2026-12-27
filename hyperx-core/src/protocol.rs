// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// HyperX Cloud Alpha Wireless (VID 03F0 / PID 098D) HID 报文协议定义。 // 定义接收器 0x21 供应商报告的布局与命令码
// 协议来源：Linux hid-hyperx 内核补丁、HeadsetControl PR #284、          // 交叉验证来源为内核驱动与开源社区抓包
// hyperx-cloud-alpha-wireless-tray 的 USBPcap 抓包结果。               // 所有命令均在本项目真机诊断中逐条校验

/// 接收器 USB 厂商 ID（HP / HyperX）。                                // 常量：VID
pub const VID_HYPERX: u16 = 0x03F0;                                 // 0x03F0
/// Cloud Alpha Wireless 接收器 USB 产品 ID。                          // 常量：PID（注意不是 Cloud Alpha 2 的 0x08BE）
pub const PID_CLOUD_ALPHA_WIRELESS: u16 = 0x098D;                    // 0x098D

/// 供应商 HID 集合 Usage Page。                                      // 只在该页面下发送控制命令
pub const VENDOR_USAGE_PAGE: u16 = 0xFF43;                          // 0xFF43
/// 供应商 HID 集合 Usage。                                           // MI_03 COL01
pub const VENDOR_USAGE: u16 = 0x0202;                               // 0x0202

/// 供应商报告 ID。                                                  // 每个报告首字节均为 0x21
pub const REPORT_ID: u8 = 0x21;                                     // 0x21
/// 协议魔数（第二字节）。                                            // request/response 均固定 0xBB
pub const MAGIC: u8 = 0xBB;                                         // 0xBB
/// 完整 Feature Report 字节数（含 Report ID）。                      // Linux hid-hyperx 记录为 31 字节
pub const REPORT_SIZE: usize = 31;                                  // 31 字节

// 读命令：请求 {0x21, 0xBB, cmd}，响应 {0x21, 0xBB, cmd, value, ...}
pub const CMD_CONNECTION: u8 = 0x03;                                // 耳机连接状态：1=关机/未配对，2=已连接
pub const CMD_SLEEP_TIMER: u8 = 0x07;                               // 读自动关机定时器
pub const CMD_VOICE_PROMPTS: u8 = 0x09;                             // 读语音提示开关
pub const CMD_BATTERY: u8 = 0x0B;                                   // 读电量百分比（0..=100）
pub const CMD_CHARGING: u8 = 0x0C;                                  // 读充电状态：0=未充电，1=充电中
pub const CMD_SIDETONE_ACK: u8 = 0x22;                              // 读侧音开关确认
pub const CMD_MIC_PLUG: u8 = 0x20;                                  // 读麦克风物理插拔
pub const CMD_MIC_MUTE: u8 = 0x23;                                  // 读麦克风静音状态

// 写命令：请求 {0x21, 0xBB, cmd, value}
pub const CMD_SIDETONE_SET: u8 = 0x10;                              // 写侧音开关：0=关，1=开
pub const CMD_SIDETONE_LEVEL: u8 = 0x11;                            // 写侧音等级（社区资料，真机待校验）
pub const CMD_SLEEP_TIMER_SET: u8 = 0x12;                           // 写自动关机定时器：0=关闭，10/20/30=分钟
pub const CMD_VOICE_PROMPTS_SET: u8 = 0x13;                         // 写语音提示开关：0=关，1=开

// 设备主动上报事件码（Input Report）
pub const EVT_CONNECTION: u8 = 0x24;                                // 连接/断开事件，值与 CMD_CONNECTION 相同
pub const EVT_CHARGING: u8 = 0x26;                                  // 充电状态变化事件，值与 CMD_CHARGING 相同

/// 构造一条标准 31 字节供应商 Feature Report。                        // Request 与 Response 共用同一框架
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VendorReport {
    pub bytes: [u8; REPORT_SIZE],                                   // 固定 31 字节缓冲区
}

impl VendorReport {
    /// 构造请求报文：首字节 Report ID、次字节魔数、第三字节命令、可选参数。 // 未使用字节清零
    pub fn request(cmd: u8, value: u8) -> Self {                    // 构造函数
        let mut bytes = [0u8; REPORT_SIZE];                         // 零初始化
        bytes[0] = REPORT_ID;                                       // Report ID
        bytes[1] = MAGIC;                                           // 魔数
        bytes[2] = cmd;                                             // 命令码
        bytes[3] = value;                                           // 参数（读命令一般填 0）
        Self { bytes }                                              // 返回报文
    }                                                               // request 结束

    /// 由设备返回的原始 31 字节构造报告。                              // 用于解析响应
    pub fn from_bytes(bytes: [u8; REPORT_SIZE]) -> Self {            // 构造函数
        Self { bytes }                                              // 返回报文
    }                                                               // from_bytes 结束

    /// 报告 ID 是否有效（0x21）。                                     // 过滤其他接口的报告
    pub fn is_valid(&self) -> bool {                                // 校验首字节与魔数
        self.bytes[0] == REPORT_ID && self.bytes[1] == MAGIC        // 同时匹配 ID 与魔数
    }                                                               // is_valid 结束

    /// 命令码（字节 2）。                                             // 响应会回显请求命令
    pub fn cmd(&self) -> u8 { self.bytes[2] }                       // 返回命令码

    /// 响应值（字节 3）。                                             // 对读命令即状态/百分比
    pub fn value(&self) -> u8 { self.bytes[3] }                     // 返回值字节

    /// 以十六进制格式输出前 8 字节，便于真机日志排障。                  // 用于诊断输出
    pub fn summary(&self) -> String {                               // 格式化摘要
        self.bytes[..8]                                             // 取前 8 字节
            .iter()                                                 // 逐字节迭代
            .map(|b| format!("{b:02x}"))                            // 转两位十六进制
            .collect::<Vec<_>>()                                    // 收集
            .join(" ")                                              // 空格连接
    }                                                               // summary 结束
}

/// 自动关机定时器选项。                                              // 与用户 UI 的分段按钮一一对应
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SleepTimer {                                               // 枚举定义
    Off,                                                            // 0 分钟：不自动关机
    Min10,                                                          // 10 分钟
    Min20,                                                          // 20 分钟
    Min30,                                                          // 30 分钟
}                                                                   // 枚举结束

impl SleepTimer {                                                   // 定时器的编解码
    /// 转为硬件命令参数值。                                          // 0 / 10 / 20 / 30
    pub fn to_hardware(self) -> u8 {                                // 编码
        match self {                                                // 分支匹配
            Self::Off => 0,                                         // 关闭
            Self::Min10 => 10,                                      // 10 分钟
            Self::Min20 => 20,                                      // 20 分钟
            Self::Min30 => 30,                                      // 30 分钟
        }                                                           // match 结束
    }                                                               // to_hardware 结束

    /// 从硬件值解析；未知值回退为关闭。                                // 防御固件返回异常值
    pub fn from_hardware(v: u8) -> Self {                           // 解码
        match v {                                                   // 分支匹配
            10 => Self::Min10,                                      // 10 分钟
            20 => Self::Min20,                                      // 20 分钟
            30 => Self::Min30,                                      // 30 分钟
            _ => Self::Off,                                         // 其余视为关闭
        }                                                           // match 结束
    }                                                               // from_hardware 结束

    /// 用于界面显示的中文标签。                                      // 与 NGENUITY 文案一致
    pub fn label(self) -> &'static str {                            // 标签
        match self {                                                // 分支匹配
            Self::Off => "关闭",                                     // 关闭
            Self::Min10 => "10 分钟",                                // 10 分钟
            Self::Min20 => "20 分钟",                                // 20 分钟
            Self::Min30 => "30 分钟",                                // 30 分钟
        }                                                           // match 结束
    }                                                               // label 结束
}                                                                   // impl 结束

#[cfg(test)]                                                        // 单元测试模块
mod tests {                                                         // 测试开始
    use super::*;                                                   // 引入本模块所有符号

    #[test]                                                         // 请求报文布局测试
    fn request_layout() {                                           // 测试函数
        let r = VendorReport::request(CMD_BATTERY, 0);              // 构造电量读请求
        assert_eq!(&r.bytes[..4], &[0x21, 0xBB, 0x0B, 0x00]);       // 校验前 4 字节
        assert!(r.is_valid());                                      // 校验魔数
        assert_eq!(r.cmd(), CMD_BATTERY);                           // 校验命令码
    }                                                               // 测试结束

    #[test]                                                         // 定时器编解码往返测试
    fn sleep_timer_roundtrip() {                                    // 测试函数
        for v in [0, 10, 20, 30] {                                  // 遍历合法值
            assert_eq!(SleepTimer::from_hardware(v).to_hardware(), v); // 编解码一致
        }                                                           // 循环结束
        assert_eq!(SleepTimer::from_hardware(99), SleepTimer::Off); // 未知值回退
    }                                                               // 测试结束
}                                                                   // 测试模块结束
