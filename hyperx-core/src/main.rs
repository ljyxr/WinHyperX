// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// hyperx-core 命令行工具：真机 HID 枚举、逐命令诊断与自检。               // 用于确认本机 03F0:098D 的实际报文格式

use clap::{Parser, Subcommand};                                     // 命令行解析
use hyperx_core::controller::HyperXController;                      // 高层控制器（循环自检）
use hyperx_core::hidwin::{enumerate, HidDevice};                    // 枚举与打开
use hyperx_core::protocol::*;                                       // 协议常量
use hyperx_core::transport::RealTransport;                          // 真机传输

#[derive(Parser)]                                                   // CLI 定义
#[command(name = "hyperx-core", about = "HyperX Cloud Alpha Wireless HID diagnostics")] // 帮助信息
struct Cli {                                                        // 参数结构
    #[command(subcommand)]                                          // 子命令
    command: Commands,                                              // 子命令字段
}                                                                   // 结构体结束

#[derive(Subcommand)]                                               // 子命令枚举
enum Commands {                                                     // 枚举定义
    /// 枚举全部 HyperX HID 接口及报告长度                              // 不打开读写，纯查询
    Enumerate,                                                      // 枚举
    /// 逐条验证 0x21 命令的真机响应                                    // 打印每条命令的前 8 字节
    Diag,                                                           // 诊断
    /// 写入-回读-恢复闭环，确认写命令编码                                 // 会短暂改变耳机设置并恢复原值
    Verify,                                                         // 闭环校验
    /// 探测侧音开关与等级命令（0x10 / 0x11 / 0x22）                      // 会短暂改变耳机侧音并恢复
    Sidetone,                                                       // 侧音探测
    /// 连续循环刷新真机状态，用于验证长期轮询不阻塞                        // 每轮打印耗时
    Poll,                                                           // 循环自检
}                                                                   // 枚举结束

fn main() {                                                         // 入口
    env_logger::init();                                             // 初始化日志
    let cli = Cli::parse();                                         // 解析参数
    match cli.command {                                             // 分发子命令
        Commands::Enumerate => cmd_enumerate(),                     // 枚举
        Commands::Diag => cmd_diag(),                               // 诊断
        Commands::Verify => cmd_verify(),                           // 闭环校验
        Commands::Sidetone => cmd_sidetone(),                       // 侧音探测
        Commands::Poll => cmd_poll(),                               // 循环自检
    }                                                               // match 结束
}                                                                   // main 结束

/// 打印全部 HyperX HID 接口的 VID/PID、Usage 与报告长度。                // 用于确认正确的供应商集合
fn cmd_enumerate() {                                                // 枚举命令
    let list = enumerate().expect("enumerate HID interfaces");      // 枚举
    println!("HyperX HID interfaces: {}", list.len());              // 输出总数
    for (i, d) in list.iter().enumerate() {                         // 逐项打印
        println!(                                                   // 格式化输出
            "[{i}] vid={:04X} pid={:04X} usage={:04X}/{:04X} in={} out={} feat={} vendor={} product={}", // 表头
            d.vid, d.pid, d.usage_page, d.usage,                    // VID/PID/Usage
            d.input_len, d.output_len, d.feature_len,               // 报告长度
            d.is_vendor_collection(), d.product                     // 是否目标集合与产品名
        );                                                          // 输出结束
        println!("     {}", d.path.to_string_lossy());              // 设备路径
    }                                                               // 循环结束
}                                                                   // cmd_enumerate 结束

/// 逐条发送读命令并打印 Output Report -> Input Report 的真实响应。          // 确认命令码与值字节位置
fn cmd_diag() {                                                     // 诊断命令
    let dev = HidDevice::open_vendor().expect("open vendor HID collection") // 打开目标集合
        .expect("HyperX Cloud Alpha Wireless dongle not found");    // 未找到提示
    println!("Opened: usage={:04X}/{:04X} in={} out={} feat={} product={}", // 打印能力
        dev.info.usage_page, dev.info.usage,                        // Usage
        dev.info.input_len, dev.info.output_len, dev.info.feature_len, // 报告长度
        dev.info.product);                                          // 产品名
    for cmd in [CMD_CONNECTION, CMD_BATTERY, CMD_CHARGING, CMD_SLEEP_TIMER, // 只读命令列表
                CMD_VOICE_PROMPTS, CMD_SIDETONE_ACK, CMD_MIC_PLUG, CMD_MIC_MUTE] { // 继续列表
        let req = VendorReport::request(cmd, 0);                    // 构造 31 字节请求
        match dev.write_output_timeout(&req.bytes, 1500) {          // 写 Output Report
            Ok(_) => {}                                             // 成功
            Err(e) => { println!("cmd 0x{cmd:02x} write ERR: {e}"); continue; } // 失败打印并继续
        }                                                           // 判断结束
        let mut buf = [0u8; REPORT_SIZE];                           // 响应缓冲
        match dev.read_input_timeout(&mut buf, 1500) {              // 限时读 Input Report
            Ok(n) => {                                              // 成功
                let r = VendorReport::from_bytes(buf);              // 包装
                println!("cmd 0x{cmd:02x} read {n}B -> {}", r.summary()); // 打印前 8 字节
            }                                                       // 成功分支
            Err(e) => println!("cmd 0x{cmd:02x} read ERR: {e}"),    // 失败打印
        }                                                           // 判断结束
    }                                                               // 循环结束
}                                                                   // cmd_diag 结束

/// 向真机发送一条 31 字节 Output Report。                              // 返回是否写出成功
fn send(dev: &HidDevice, cmd: u8, value: u8) -> bool {               // 辅助函数
    let req = VendorReport::request(cmd, value);                    // 构造请求
    dev.write_output_timeout(&req.bytes, 1500).is_ok()              // 写出
}                                                                   // send 结束

/// 发送读命令并返回响应的 value 字节（字节 3）。                         // 跳过写命令 ACK 与主动事件包，失败返回 None
fn read(dev: &HidDevice, cmd: u8) -> Option<u8> {                    // 辅助函数
    let req = VendorReport::request(cmd, 0);                        // 构造请求
    dev.write_output_timeout(&req.bytes, 1500).ok()?;               // 写出
    for _ in 0..6 {                                                 // 最多读 6 包，过滤无关响应
        let mut buf = [0u8; REPORT_SIZE];                           // 缓冲
        let n = dev.read_input_timeout(&mut buf, 1500).ok()?;       // 读取
        if n < 4 { continue; }                                      // 过短跳过
        let r = VendorReport::from_bytes(buf);                      // 包装
        if r.is_valid() && r.cmd() == cmd {                         // 匹配当前命令
            return Some(r.value());                                 // 返回 value
        }                                                           // 匹配结束
        println!("    [skip] {}", r.summary());                     // 打印被跳过的包，便于分析协议
    }                                                               // 循环结束
    None                                                            // 未匹配
}                                                                   // read 结束

/// 发送写命令并排空设备返回的 ACK 包（打印摘要便于分析）。                  // 防止 ACK 污染下一条读命令
fn send_drain(dev: &HidDevice, cmd: u8, value: u8) {                 // 辅助函数
    let req = VendorReport::request(cmd, value);                    // 构造请求
    if dev.write_output_timeout(&req.bytes, 1500).is_err() {        // 写出
        println!("    write 0x{cmd:02x}={value} FAILED");           // 打印失败
        return;                                                     // 返回
    }                                                               // 判断结束
    let mut buf = [0u8; REPORT_SIZE];                               // ACK 缓冲
    match dev.read_input_timeout(&mut buf, 1500) {                  // 读取 ACK
        Ok(n) => println!("    write 0x{cmd:02x}={value} ACK {n}B: {}", VendorReport::from_bytes(buf).summary()), // 打印 ACK
        Err(e) => println!("    write 0x{cmd:02x}={value} ACK ERR: {e}"), // 打印超时
    }                                                               // 判断结束
}                                                                   // send_drain 结束

/// 探测侧音开关（0x10）与等级（0x11）对 0x22 状态的影响。                  // 结束后恢复侧音为关闭态
fn cmd_sidetone() {                                                 // 探测命令
    let dev = HidDevice::open_vendor().expect("open vendor HID collection") // 打开设备
        .expect("HyperX Cloud Alpha Wireless dongle not found");    // 未找到提示
    let orig = read(&dev, CMD_SIDETONE_ACK).unwrap_or(0xff);        // 原始 0x22
    println!("sidetone 0x22 orig=0x{orig:02x}");                    // 打印原值
    for (cmd, val) in [(CMD_SIDETONE_SET, 0u8), (CMD_SIDETONE_SET, 1), // 依次测试开关与等级
                       (CMD_SIDETONE_LEVEL, 0), (CMD_SIDETONE_LEVEL, 1), (CMD_SIDETONE_LEVEL, 64)] { // 继续列表
        send_drain(&dev, cmd, val);                                 // 写并排空 ACK
        println!("      -> 0x22=0x{:02x}", read(&dev, CMD_SIDETONE_ACK).unwrap_or(0xff)); // 读状态
    }                                                               // 循环结束
    // 恢复：按原值若为 2 则保持等级 2 开启，否则关闭侧音                 // 尽量还原用户听感
    send_drain(&dev, CMD_SIDETONE_SET, if orig != 0 { 1 } else { 0 }); // 恢复使能
    if orig != 0 { send_drain(&dev, CMD_SIDETONE_LEVEL, orig); }    // 恢复等级
    println!("restored -> 0x22=0x{:02x}", read(&dev, CMD_SIDETONE_ACK).unwrap_or(0xff)); // 校验恢复
}                                                                   // cmd_sidetone 结束

/// 连续刷新真机缓存，打印每轮耗时，定位偶发 HID 阻塞。                     // 不改变任何耳机设置
fn cmd_poll() {                                                     // 循环自检
    let t = RealTransport::open().expect("open vendor HID")         // 打开真机
        .expect("HyperX Cloud Alpha Wireless dongle not found");    // 缺失提示
    let mut ctrl = HyperXController::new(t);                        // 构造控制器
    for i in 1..=12 {                                               // 连续 12 轮
        let start = std::time::Instant::now();                      // 起点
        let r = ctrl.refresh();                                     // 刷新
        println!("poll {i:02}: {:?} elapsed={:?}", r.map(|_| ()), start.elapsed()); // 输出
    }                                                               // 循环结束
}                                                                   // cmd_poll 结束

/// 写入-回读-恢复闭环，确认自动关机/语音提示/侧音的真实编码。               // 结束后把耳机设置恢复为测试前的值
fn cmd_verify() {                                                   // 校验命令
    let dev = HidDevice::open_vendor().expect("open vendor HID collection") // 打开设备
        .expect("HyperX Cloud Alpha Wireless dongle not found");    // 未找到提示

    // 自动关机定时器：0x12 写 -> 0x07 读
    let orig_timer = read(&dev, CMD_SLEEP_TIMER).unwrap();          // 原值
    println!("timer orig=0x{orig_timer:02x}");                      // 打印
    send(&dev, CMD_SLEEP_TIMER_SET, 30);                            // 写 30 分钟
    println!("  write 0x12=30 -> read 0x07=0x{:02x}", read(&dev, CMD_SLEEP_TIMER).unwrap_or(0xff)); // 回读
    send(&dev, CMD_SLEEP_TIMER_SET, orig_timer);                    // 恢复
    println!("  restore -> 0x07=0x{:02x}", read(&dev, CMD_SLEEP_TIMER).unwrap_or(0xff)); // 校验恢复

    // 语音提示：0x13 写 -> 0x09 读
    let orig_vp = read(&dev, CMD_VOICE_PROMPTS).unwrap();           // 原值
    println!("voice_prompts orig=0x{orig_vp:02x}");                 // 打印
    let vp_test = if orig_vp == 0 { 1 } else { 0 };                 // 反向值
    send(&dev, CMD_VOICE_PROMPTS_SET, vp_test);                     // 写反向值
    println!("  write 0x13={vp_test} -> read 0x09=0x{:02x}", read(&dev, CMD_VOICE_PROMPTS).unwrap_or(0xff)); // 回读
    send(&dev, CMD_VOICE_PROMPTS_SET, orig_vp);                     // 恢复
    println!("  restore -> 0x09=0x{:02x}", read(&dev, CMD_VOICE_PROMPTS).unwrap_or(0xff)); // 校验恢复

    // 侧音：0x10 写 -> 0x22 读（确认值编码）
    let orig_st = read(&dev, CMD_SIDETONE_ACK).unwrap();            // 原值
    println!("sidetone ack orig=0x{orig_st:02x}");                  // 打印
    send(&dev, CMD_SIDETONE_SET, 0);                                // 写 0
    let st0 = read(&dev, CMD_SIDETONE_ACK).unwrap_or(0xff);         // 回读
    println!("  write 0x10=0 -> read 0x22=0x{st0:02x}");            // 打印
    send(&dev, CMD_SIDETONE_SET, 1);                                // 写 1
    let st1 = read(&dev, CMD_SIDETONE_ACK).unwrap_or(0xff);         // 回读
    println!("  write 0x10=1 -> read 0x22=0x{st1:02x}");            // 打印
    let restore = if st0 == orig_st { 0 } else { 1 };               // 选出恢复值
    send(&dev, CMD_SIDETONE_SET, restore);                          // 恢复
    println!("  restore 0x10={restore} -> 0x22=0x{:02x}", read(&dev, CMD_SIDETONE_ACK).unwrap_or(0xff)); // 校验恢复
}                                                                   // cmd_verify 结束
