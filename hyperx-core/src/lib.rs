// SPDX-License-Identifier: GPL-2.0-or-later                      // 开源许可证声明
// HyperX Cloud Alpha Wireless 核心库：纯 Rust Windows HID 通信与状态管理。 // 由协议、传输、控制器与配置四层组成

pub mod protocol;                                                   // 0x21 供应商报文协议
pub mod hidwin;                                                     // Windows SetupAPI / hid.dll 传输
pub mod transport;                                                  // 传输抽象与模拟设备
pub mod controller;                                                 // 耳机状态与设置高层接口
pub mod config;                                                     // 配置持久化

pub use controller::{HeadsetSnapshot, HyperXController};            // 重新导出主要类型
pub use config::Config;                                             // 重新导出配置类型
