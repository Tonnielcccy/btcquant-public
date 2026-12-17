//! Authenticated OKX REST. The credential environment is immutable per client.
use chrono::Utc;
use reqwest::{Client, Method};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub struct TimeReading {
    pub now_ms: i64,
    /// None means invalid: now_ms is retained only for display and archives.
    pub uncertainty_ms: Option<u64>,
    pub rate: f64,
}

#[cfg(test)]
mod shared_clock_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
    #[tokio::test]
    async fn shared_clock_survives_recalibration_and_blocks_writes_when_invalid() {
        let now = Arc::new(AtomicI64::new(1_000_000));
        let valid = Arc::new(AtomicBool::new(true));
        let (n, v) = (now.clone(), valid.clone());
        let client = DemoClient::for_test("http://127.0.0.1:9".into()).with_time_source(Arc::new(
            move || TimeReading {
                now_ms: n.load(Ordering::SeqCst),
                uncertainty_ms: v.load(Ordering::SeqCst).then_some(200),
                rate: 1.09,
            },
        ));
        let mut clone = client.clone();
        // This must succeed without issuing a separate HTTP calibration request.
        clone.calibrate().await.unwrap();
        now.store(1_030_000, Ordering::SeqCst);
        assert_eq!(client.now_ms(), clone.now_ms());
        assert_eq!(client.now_ms(), 1_030_000);
        valid.store(false, Ordering::SeqCst);
        assert!(!client.clock_ready());
        assert!(clone.calibrate().await.is_err());
        let error = clone
            .place_order(serde_json::json!({"clOrdId":"must-not-send"}), 1_031_000)
            .await
            .unwrap_err();
        assert!(!error.uncertain);
        assert!(error.message.contains("未发送"));
        assert_eq!(client.now_ms(), 1_030_000);
    }
}
pub type TimeSource = Arc<dyn Fn() -> TimeReading + Send + Sync>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Environment {
    #[default]
    Demo,
    Live,
}
impl Environment {
    pub fn execution(self) -> &'static str {
        match self {
            Self::Demo => "okx_demo",
            Self::Live => "okx_live",
        }
    }
    pub fn header(self) -> &'static str {
        match self {
            Self::Demo => "1",
            Self::Live => "0",
        }
    }
}

#[derive(Clone, Deserialize)]
pub struct Credentials {
    key: String,
    secret: String,
    passphrase: String,
    #[serde(default = "global")]
    region: String,
    #[serde(default)]
    pub environment: Environment,
}
fn global() -> String {
    "global".into()
}
impl Credentials {
    pub fn validate(&self) -> Result<(), String> {
        if self.key.trim().is_empty()
            || self.secret.is_empty()
            || self.passphrase.is_empty()
            || self.key.len() > 256
            || self.secret.len() > 512
            || self.passphrase.len() > 512
        {
            return Err("请填写完整的 API Key、Secret Key 和 Passphrase".into());
        }
        if !matches!(self.region.as_str(), "global" | "us" | "eea") {
            return Err("账户区域无效".into());
        }
        Ok(())
    }
    pub fn load() -> Result<Self, String> {
        let keys = [
            "BTCQ_OKX_DEMO_KEY",
            "BTCQ_OKX_DEMO_SECRET",
            "BTCQ_OKX_DEMO_PASSPHRASE",
        ];
        let values: Vec<_> = keys.iter().map(std::env::var).collect();
        let credentials = if values.iter().any(Result::is_ok) {
            Self {
                key: values[0].as_ref().map_err(|_| "缺少模拟盘 Key")?.clone(),
                secret: values[1].as_ref().map_err(|_| "缺少模拟盘 Secret")?.clone(),
                passphrase: values[2]
                    .as_ref()
                    .map_err(|_| "缺少模拟盘 Passphrase")?
                    .clone(),
                region: std::env::var("BTCQ_OKX_DEMO_REGION").unwrap_or_else(|_| global()),
                environment: Environment::Demo,
            }
        } else {
            stored_credentials()?
        };
        if credentials.environment != Environment::Demo {
            return Err("旧模拟盘配置不能用于实盘，请在账户管理中明确选择实盘账户".into());
        }
        if credentials.key.trim().is_empty()
            || credentials.secret.is_empty()
            || credentials.passphrase.is_empty()
        {
            return Err("模拟盘凭据不完整，请重新配置".into());
        }
        Ok(credentials)
    }
}
#[cfg(windows)]
fn stored_credentials() -> Result<Credentials, String> {
    use windows_sys::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };
    let name: Vec<u16> = "BTCq/OKX/Demo\0".encode_utf16().collect();
    let mut raw: *mut CREDENTIALW = std::ptr::null_mut();
    unsafe {
        if CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) == 0 {
            return Err("尚未配置 OKX 模拟盘，请点击「配置 OKX」".into());
        }
        if (*raw).CredentialBlob.is_null()
            || (*raw).CredentialBlobSize == 0
            || (*raw).CredentialBlobSize > 2560
        {
            CredFree(raw.cast());
            return Err("模拟盘凭据为空或长度无效，请重新配置".into());
        }
        let bytes =
            std::slice::from_raw_parts((*raw).CredentialBlob, (*raw).CredentialBlobSize as usize);
        let parsed =
            serde_json::from_slice(bytes).map_err(|_| "模拟盘凭据格式错误，请重新配置".to_string());
        CredFree(raw.cast());
        parsed
    }
}
#[cfg(not(windows))]
fn stored_credentials() -> Result<Credentials, String> {
    Err("请在桌面内连接 OKX 模拟账户".into())
}

#[derive(Clone)]
pub struct DemoClient {
    http: Client,
    credentials: Credentials,
    base: String,
    pub ws_public: String,
    anchor_ms: i64,
    calibrated: Option<Instant>,
    uncertainty_ms: u64,
    time_source: Option<TimeSource>,
}
#[derive(Debug)]
pub struct DemoError {
    pub message: String,
    pub uncertain: bool,
}
pub fn order_result_unknown(code: &str) -> bool {
    code.is_empty()
        || !code.bytes().all(|b| b.is_ascii_digit())
        || matches!(code, "50004" | "50071" | "51054" | "51149")
}
impl std::fmt::Display for DemoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl DemoClient {
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(base: String) -> Self {
        Self {
            http: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap(),
            credentials: Credentials {
                key: "test-key".into(),
                secret: "test-secret".into(),
                passphrase: "test-passphrase".into(),
                region: global(),
                environment: Environment::Demo,
            },
            base,
            ws_public: String::new(),
            anchor_ms: Utc::now().timestamp_millis(),
            calibrated: Some(Instant::now()),
            uncertainty_ms: 0,
            time_source: None,
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test_environment(base: String, environment: Environment) -> Self {
        let mut client = Self::for_test(base);
        client.credentials.environment = environment;
        client
    }
    pub fn load() -> Result<Self, String> {
        Self::new(Credentials::load()?)
    }
    pub fn environment(&self) -> Environment {
        self.credentials.environment
    }
    pub fn new(credentials: Credentials) -> Result<Self, String> {
        credentials.validate()?;
        let (base, ws) = match credentials.region.as_str() {
            "global" => (
                "https://openapi.okx.com",
                "wss://wspap.okx.com/ws/v5/public",
            ),
            "us" => ("https://us.okx.com", "wss://wsuspap.okx.com/ws/v5/public"),
            "eea" => ("https://eea.okx.com", "wss://wseeapap.okx.com/ws/v5/public"),
            _ => return Err("OKX 区域须为 global / us / eea".into()),
        };
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(6))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| e.to_string())?;
        let ws = if credentials.environment == Environment::Live {
            match credentials.region.as_str() {
                "us" => "wss://wsus.okx.com/ws/v5/public",
                "eea" => "wss://wseea.okx.com/ws/v5/public",
                _ => "wss://ws.okx.com/ws/v5/public",
            }
        } else {
            ws
        };
        Ok(Self {
            http,
            credentials,
            base: base.into(),
            ws_public: ws.into(),
            anchor_ms: 0,
            calibrated: None,
            uncertainty_ms: 0,
            time_source: None,
        })
    }
    pub fn now_ms(&self) -> i64 {
        self.time_reading().now_ms
    }
    pub fn with_time_source(mut self, source: TimeSource) -> Self {
        self.time_source = Some(source);
        self
    }
    pub fn time_reading(&self) -> TimeReading {
        if let Some(source) = &self.time_source {
            return source();
        }
        TimeReading {
            now_ms: self
                .calibrated
                .map(|t| self.anchor_ms + t.elapsed().as_millis() as i64)
                .unwrap_or_else(|| Utc::now().timestamp_millis()),
            uncertainty_ms: self
                .calibrated
                .filter(|t| t.elapsed() < Duration::from_secs(60))
                .map(|_| self.uncertainty_ms),
            rate: 1.0,
        }
    }
    pub fn clock_ready(&self) -> bool {
        self.time_reading().uncertainty_ms.is_some()
    }
    pub async fn calibrate(&mut self) -> Result<(), String> {
        if self.time_source.is_some() {
            return self
                .clock_ready()
                .then_some(())
                .ok_or_else(|| "共享交易所时钟未就绪，等待重新校准".into());
        }
        let started = Instant::now();
        let rows = self
            .get(
                "/api/v5/public/time",
                &[("_", Utc::now().timestamp_millis().to_string())],
            )
            .await
            .map_err(|e| e.to_string())?;
        let elapsed = started.elapsed().as_millis() as i64;
        if elapsed > 2000 {
            return Err("OKX 时间接口往返超过 2 秒，暂停交易".into());
        }
        let server = rows
            .first()
            .and_then(|v| v["ts"].as_str())
            .and_then(|v| v.parse::<i64>().ok())
            .ok_or("OKX 时间响应缺少时间戳")?;
        self.anchor_ms = server + elapsed / 2;
        self.uncertainty_ms = (elapsed / 2 + 1) as u64;
        self.calibrated = Some(Instant::now());
        Ok(())
    }
    pub async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Vec<Value>, DemoError> {
        self.request(Method::GET, path, query, None, None).await
    }
    pub async fn post(&self, path: &str, body: Value) -> Result<Vec<Value>, DemoError> {
        self.request(Method::POST, path, &[], Some(body), None)
            .await
    }
    pub async fn place_order(&self, body: Value, deadline: i64) -> Result<Vec<Value>, DemoError> {
        self.request(
            Method::POST,
            "/api/v5/trade/order",
            &[],
            Some(body),
            Some(deadline),
        )
        .await
    }
    async fn request(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        deadline: Option<i64>,
    ) -> Result<Vec<Value>, DemoError> {
        let mutate = method == Method::POST;
        let err = |message: String, uncertain| DemoError { message, uncertain };
        let mut url = reqwest::Url::parse(&format!("{}{path}", self.base))
            .map_err(|_| err("OKX URL 错误".into(), false))?;
        if !query.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(query.iter().map(|(k, v)| (*k, v)));
        }
        let request_path = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().into(),
        };
        let body = body.map(|v| v.to_string()).unwrap_or_default();
        let reading = self.time_reading();
        if self.time_source.is_some() && reading.uncertainty_ms.is_none() {
            return Err(err("共享交易所时钟未就绪，该请求未发送".into(), false));
        }
        let timestamp = chrono::DateTime::from_timestamp_millis(reading.now_ms)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let signature = super::sign::sign(
            &self.credentials.secret,
            &timestamp,
            method.as_str(),
            &request_path,
            &body,
        );
        let mut request = self
            .http
            .request(method, url)
            .header("x-simulated-trading", self.environment().header())
            .header("OK-ACCESS-KEY", &self.credentials.key)
            .header("OK-ACCESS-PASSPHRASE", &self.credentials.passphrase)
            .header("OK-ACCESS-TIMESTAMP", timestamp)
            .header("OK-ACCESS-SIGN", signature);
        if mutate {
            request = request
                .header("Content-Type", "application/json")
                .body(body);
        }
        if let Some(deadline) = deadline {
            request = request.header("expTime", deadline.to_string());
        }
        // Never retry writes. Even a malformed acknowledgement is an unknown result.
        let started = Instant::now();
        let response = request
            .send()
            .await
            .map_err(|_| err("OKX 请求失败或超时，请检查网络".into(), mutate))?;
        let status = response.status();
        let value: Value = response
            .json()
            .await
            .map_err(|_| err("OKX 返回非 JSON 响应".into(), mutate))?;
        let code = value["code"].as_str().unwrap_or("");
        // Trade responses can report code=1 while the individual result carries
        // the actionable status (including 50004, whose outcome is unknown).
        // Return structured rows without logging arbitrary remote messages.
        if status.is_success()
            && mutate
            && path.starts_with("/api/v5/trade/")
            && matches!(code, "0" | "1" | "2")
            && value["data"].as_array().is_some_and(|rows| {
                !rows.is_empty() && rows.iter().all(|row| row["sCode"].is_string())
            })
        {
            let mut rows = value["data"].as_array().unwrap().clone();
            if path == "/api/v5/trade/order" {
                let micros = |key: &str| value[key].as_str().and_then(|s| s.parse::<u64>().ok());
                for row in &mut rows {
                    row["_timing"] = serde_json::json!({"request_rtt_ms":started.elapsed().as_millis() as u64,
                        "gateway_in_us":micros("inTime"),"gateway_out_us":micros("outTime")});
                }
            }
            return Ok(rows);
        }
        if !status.is_success() || code != "0" {
            // Do not copy server messages into logs: an intermediary can echo request headers.
            return Err(err(
                format!(
                    "OKX HTTP {} / code {}",
                    status.as_u16(),
                    code.chars()
                        .filter(|c| c.is_ascii_alphanumeric())
                        .take(20)
                        .collect::<String>()
                ),
                mutate
                    && (status.is_server_error()
                        || status.as_u16() == 408
                        || matches!(code, "1" | "2")
                        || order_result_unknown(code)),
            ));
        }
        value["data"]
            .as_array()
            .cloned()
            .ok_or_else(|| err("OKX 响应缺少 data".into(), mutate))
    }
}
