//! 固定窗口限流器。
//!
//! OKX 的限频是**按 endpoint 独立**的（例如 K 线 40 次/2s，下单 60 次/2s per uid）。
//! 不做全局限流的话，回补历史会稳定收到 429，而且 429 之后继续打会被拉黑。

use std::time::Duration;

use tokio::sync::Mutex;
use tokio::time::Instant;

#[derive(Debug)]
pub struct RateLimiter {
    limit: u32,
    window: Duration,
    state: Mutex<State>,
}

#[derive(Debug)]
struct State {
    window_start: Instant,
    used: u32,
}

impl RateLimiter {
    pub fn new(limit: u32, window: Duration) -> Self {
        Self {
            limit,
            window,
            state: Mutex::new(State {
                window_start: Instant::now(),
                used: 0,
            }),
        }
    }

    /// 取得一个配额，必要时等待。
    pub async fn acquire(&self) {
        loop {
            let sleep_for = {
                let mut st = self.state.lock().await;
                let elapsed = st.window_start.elapsed();
                if elapsed >= self.window {
                    st.window_start = Instant::now();
                    st.used = 0;
                }
                if st.used < self.limit {
                    st.used += 1;
                    return;
                }
                self.window.saturating_sub(elapsed)
            };
            // 多等一点点，避免同一毫秒内所有等待者一起醒来又一起失败
            tokio::time::sleep(sleep_for + Duration::from_millis(5)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn limits_within_window() {
        let rl = RateLimiter::new(3, Duration::from_millis(100));
        let start = Instant::now();
        for _ in 0..3 {
            rl.acquire().await;
        }
        assert!(start.elapsed() < Duration::from_millis(90), "前 3 次不应等待");
        rl.acquire().await;
        assert!(start.elapsed() >= Duration::from_millis(95), "第 4 次必须等到下一个窗口");
    }
}
