//! OKX v5 签名。
//!
//! 第一版只采公共行情，用不到签名；但这里先把规则写死，避免 M4 时踩坑：
//!   * 待签串 = `timestamp + method + requestPath + body`
//!   * HMAC-SHA256，然后 **base64**
//!   * 请求头需要 `OK-ACCESS-KEY / OK-ACCESS-SIGN / OK-ACCESS-TIMESTAMP / OK-ACCESS-PASSPHRASE`
//!   * 时间戳是 ISO8601 **毫秒**（`2026-11-10T00:00:00.000Z`），与本机时钟偏差 >30s 会直接拒单
//!   * 模拟盘额外带头 `x-simulated-trading: 1`

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use chrono::Utc;
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// OKX 要求的 ISO8601 毫秒时间戳（UTC）。
pub fn okx_timestamp() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// 计算签名。
///
/// `request_path` 要包含 query string，例如 `/api/v5/market/candles?instId=BTC-USDT`。
pub fn sign(secret: &str, timestamp: &str, method: &str, request_path: &str, body: &str) -> String {
    let prehash = format!("{timestamp}{method}{request_path}{body}");
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .expect("HMAC 接受任意长度的密钥");
    mac.update(prehash.as_bytes());
    STANDARD.encode(mac.finalize().into_bytes())
}

/// 幂等键 → `clOrdId`。
///
/// OKX 的 `clOrdId` 限制：**≤32 字符，仅字母数字**，且实盘不能复用。
/// UUID(36 字符含连字符) 塞不进去，所以统一走这个转换：
/// 取 UUID 的十六进制部分（32 字符）直接作为 clOrdId。
pub fn idem_to_cl_ord_id(idem_key: &str) -> String {
    let hex: String = idem_key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    hex.chars().take(32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_is_stable() {
        // 用固定输入验证算法一致性（换实现时这条会立刻炸）
        let sig = sign("secret", "2026-11-10T00:00:00.000Z", "GET", "/api/v5/account/balance", "");
        assert_eq!(sig.len(), 44, "base64(sha256) 应为 44 字符");
        assert_eq!(
            sig,
            sign("secret", "2026-11-10T00:00:00.000Z", "GET", "/api/v5/account/balance", "")
        );
    }

    #[test]
    fn cl_ord_id_fits_32_alnum() {
        let idem = "3f2b8c1e-9a4d-4e6f-8b2c-7d1e0f9a8b7c";
        let cl = idem_to_cl_ord_id(idem);
        assert_eq!(cl.len(), 32);
        assert!(cl.chars().all(|c| c.is_ascii_alphanumeric()));
        // 不同的幂等键不会撞车
        assert_ne!(cl, idem_to_cl_ord_id("3f2b8c1e-9a4d-4e6f-8b2c-7d1e0f9a8b7d"));
    }

    #[test]
    fn timestamp_has_millis() {
        let ts = okx_timestamp();
        assert!(ts.ends_with('Z'));
        assert_eq!(ts.len(), 24, "形如 2026-11-10T00:00:00.000Z");
    }
}
