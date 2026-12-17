//! BTCQuant 服务端共享库
//!
//! 职责：OKX 接入（REST + WS）、交易对象类型、PostgreSQL 存取、限流。
//! 设计约束见 `docs/backtest_event_model.md`：
//!   * 价格/数量一律 `Decimal`，绝不经过 f64
//!   * K 线时间戳是**开盘**时间，UTC
//!   * 产品属性动态获取，不写死

pub mod config;
pub mod db;
pub mod error;
pub mod okx;
pub mod ratelimit;
pub mod store;
pub mod symbols;
pub mod types;

pub use error::{AppError, Result};
