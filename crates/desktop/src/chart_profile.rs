//! 按需记录原生图表绘制耗时，关闭窗口时一次写出，避免逐帧写文件干扰测量。
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::Duration,
};

#[derive(Serialize)]
struct Sample {
    tf: String,
    action: String,
    cpu_ms: f64,
    cache_hit: bool,
    bars: usize,
    left: f64,
    span: f64,
}
fn output() -> &'static Option<PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| std::env::var_os("BTCQ_CHART_PROFILE").map(PathBuf::from))
}
fn samples() -> &'static Mutex<Vec<Sample>> {
    static DATA: OnceLock<Mutex<Vec<Sample>>> = OnceLock::new();
    DATA.get_or_init(|| Mutex::new(Vec::new()))
}
pub fn record(
    tf: &str,
    action: &str,
    elapsed: Duration,
    cache_hit: bool,
    bars: usize,
    left: f64,
    span: f64,
) {
    if output().is_none() {
        return;
    }
    if let Ok(mut data) = samples().lock() {
        if data.len() < 20_000 {
            data.push(Sample {
                tf: tf.into(),
                action: action.into(),
                cpu_ms: elapsed.as_secs_f64() * 1000.0,
                cache_hit,
                bars,
                left,
                span,
            });
        }
    }
}
pub fn flush() {
    let Some(path) = output() else {
        return;
    };
    if let Ok(data) = samples().lock() {
        if let Ok(json) = serde_json::to_vec_pretty(&*data) {
            let _ = std::fs::write(path, json);
        }
    }
}
