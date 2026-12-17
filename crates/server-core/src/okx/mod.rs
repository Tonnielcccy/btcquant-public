//! OKX 接入（v5）。
//!
//! 公共行情不需要 API Key；demo 模块仅支持模拟盘私有交易。
//! 桌面从系统凭据库交给本机交易服务，策略脚本不接触密钥。

pub mod demo;
pub mod rest;
pub mod sign;
pub mod ws;

pub use rest::{OkxRest, TickerRow};
pub use ws::{Sub, SubUpdate, WsEvent};
