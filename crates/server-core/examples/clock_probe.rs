//! Read-only clock diagnostics using the same REST client as the paper service.
use chrono::Utc;
use server_core::okx::OkxRest;
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let base = std::env::var("OKX_REST_BASE")
        .unwrap_or_else(|_| server_core::config::DEFAULT_OKX_REST_BASE.into());
    let rest = OkxRest::new(base)?;
    for sequence in 1..=20 {
        let before = Utc::now().timestamp_millis();
        let start = Instant::now();
        let sample = rest.system_time_sample().await?;
        let server = sample.server_ms;
        let rtt = sample.received.duration_since(sample.sent).as_millis() as i64;
        let after = Utc::now().timestamp_millis();
        println!(
            "{}",
            serde_json::json!({"sample":sequence,"before_ms":before,
            "after_ms":after,"server_ms":server,"rtt_monotonic_ms":rtt,
            "quota_wait_ms":sample.sent.duration_since(start).as_millis(),
            "rtt_utc_ms":after-before,"estimated_offset_ms":server+rtt/2-after})
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(())
}
