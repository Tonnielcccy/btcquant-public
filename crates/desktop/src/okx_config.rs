//! Desktop-owned credentials. HTTP carries them only to the local WSL service.
use serde::{Deserialize, Serialize};
#[path = "okx_profiles.rs"]
mod profiles;
pub use profiles::{Catalog, Profile, Store};

#[derive(Clone, Default)]
pub struct SecretInput(pub String);
impl std::fmt::Debug for SecretInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[hidden]")
    }
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credentials {
    pub key: String,
    pub secret: String,
    pub passphrase: String,
    #[serde(default = "global")]
    pub region: String,
    #[serde(default = "demo")]
    pub environment: String,
}
pub fn demo() -> String {
    "demo".into()
}
fn global() -> String {
    "global".into()
}
impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OKX credentials [hidden]")
    }
}
#[derive(Clone, Debug)]
pub struct Connection {
    pub message: String,
    pub profile_id: String,
}
pub fn from_fields(
    key: &str,
    secret: &str,
    passphrase: &str,
    region: &str,
) -> Result<Credentials, String> {
    if key.is_empty() && secret.is_empty() && passphrase.is_empty() {
        let mut credentials = load()?.ok_or_else(|| "请填写模拟盘的三项 API 凭据".to_string())?;
        credentials.region = region.into();
        return Ok(credentials);
    }
    if key.trim().is_empty() || secret.is_empty() || passphrase.is_empty() {
        return Err("请填写完整的 API Key、Secret Key 和 Passphrase".into());
    }
    Ok(Credentials {
        key: key.trim().into(),
        secret: secret.into(),
        passphrase: passphrase.into(),
        region: region.into(),
        environment: demo(),
    })
}
pub async fn connect_profile(
    profile: Profile,
    credentials: Credentials,
    stop_existing_pushes: bool,
) -> Result<Connection, String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(50))
        .build()
        .map_err(|_| "连接初始化失败")?;
    let mut body = serde_json::to_value(&credentials).map_err(|_| "凭据编码失败")?;
    let binding = profile.binding();
    body["profile_id"] = serde_json::json!(binding);
    body["profile_name"] = serde_json::json!(profile.name);
    body["stop_existing_pushes"] = serde_json::json!(stop_existing_pushes);
    let response = client
        .post(format!("{}/api/paper/okx/connect", crate::base()))
        .json(&body)
        .send()
        .await
        .map_err(|_| "本地服务尚未就绪，请稍后重试")?;
    let success = response.status().is_success();
    let value: serde_json::Value = response
        .json()
        .await
        .map_err(|_| "请更新本地交易服务后重试")?;
    if !success {
        return Err(value["error"].as_str().unwrap_or("OKX 连接失败").into());
    }
    let mut message = format!(
        "已连接 · USDT 权益 {}",
        value["equity"].as_str().unwrap_or("—")
    );
    if value["funding_required"] == true {
        message.push_str(if profile.environment == "live" {
            " · 账户暂无可用 USDT 权益"
        } else {
            " · 请在 OKX 模拟盘补充虚拟资金"
        });
    }
    if value["profile_id"] != binding || value["environment"] != profile.execution() {
        return Err("服务未确认所选账户，请更新本地服务".into());
    }
    Ok(Connection {
        message,
        profile_id: binding,
    })
}
#[cfg(windows)]
pub fn load() -> Result<Option<Credentials>, String> {
    Store::default().load_active()
}
#[cfg(windows)]
static VAULT_ACCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(windows)]
fn load_target(name: &str) -> Result<Option<Credentials>, String> {
    let _vault = VAULT_ACCESS.lock().map_err(|_| "系统凭据库暂时不可用")?;
    use windows_sys::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };
    let target: Vec<u16> = format!("{name}\0").encode_utf16().collect();
    let mut raw: *mut CREDENTIALW = std::ptr::null_mut();
    unsafe {
        if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) == 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(1168) {
                return Ok(None);
            }
            return Err("无法读取已保存的 OKX 账户，请重新填写凭据".into());
        }
        let result = if (*raw).CredentialBlob.is_null()
            || (*raw).CredentialBlobSize == 0
            || (*raw).CredentialBlobSize > 2560
        {
            Err("已保存的 OKX 凭据无效，请重新填写".into())
        } else {
            serde_json::from_slice(std::slice::from_raw_parts(
                (*raw).CredentialBlob,
                (*raw).CredentialBlobSize as usize,
            ))
            .map(Some)
            .map_err(|_| "已保存的 OKX 凭据无法读取，请重新填写".into())
        };
        CredFree(raw.cast());
        result
    }
}
#[cfg(windows)]
fn save_target(name: &str, credentials: &Credentials) -> Result<(), String> {
    let _vault = VAULT_ACCESS.lock().map_err(|_| "系统凭据库暂时不可用")?;
    use windows_sys::Win32::Security::Credentials::{
        CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };
    let mut bytes = serde_json::to_vec(credentials).map_err(|_| "凭据编码失败")?;
    if bytes.len() > 2560 {
        return Err("凭据长度异常".into());
    }
    let mut target: Vec<u16> = format!("{name}\0").encode_utf16().collect();
    let mut user: Vec<u16> = "OKX\0".encode_utf16().collect();
    unsafe {
        let mut value: CREDENTIALW = std::mem::zeroed();
        value.Type = CRED_TYPE_GENERIC;
        value.TargetName = target.as_mut_ptr();
        value.UserName = user.as_mut_ptr();
        value.Persist = CRED_PERSIST_LOCAL_MACHINE;
        value.CredentialBlob = bytes.as_mut_ptr();
        value.CredentialBlobSize = bytes.len() as u32;
        if CredWriteW(&value, 0) == 0 {
            return Err("无法保存到系统凭据库".into());
        }
    }
    Ok(())
}
#[cfg(not(windows))]
pub fn load() -> Result<Option<Credentials>, String> {
    Ok(None)
}
#[cfg(not(windows))]
fn save_target(_name: &str, _credentials: &Credentials) -> Result<(), String> {
    Err("此平台暂不保存凭据".into())
}
#[cfg(not(windows))]
fn load_target(_name: &str) -> Result<Option<Credentials>, String> {
    Ok(None)
}
#[cfg(windows)]
fn delete_target(name: &str) -> Result<(), String> {
    let _vault = VAULT_ACCESS.lock().map_err(|_| "系统凭据库暂时不可用")?;
    let target: Vec<u16> = format!("{name}\0").encode_utf16().collect();
    if unsafe { windows_sys::Win32::Security::Credentials::CredDeleteW(target.as_ptr(), 1, 0) } == 0
        && std::io::Error::last_os_error().raw_os_error() != Some(1168)
    {
        return Err("无法删除系统凭据".into());
    }
    Ok(())
}
#[cfg(not(windows))]
fn delete_target(_name: &str) -> Result<(), String> {
    Err("此平台暂不保存凭据".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn native_vault_roundtrip_uses_an_isolated_test_credential() {
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = delete_target(&self.0);
            }
        }
        let target = Cleanup(format!("BTCq/OKX/Test/{:016x}", rand::random::<u64>()));
        let credentials = from_fields("test-key", "测试-secret", "test-pass", "global").unwrap();
        save_target(&target.0, &credentials).unwrap();
        let restored = load_target(&target.0).unwrap().unwrap();
        assert_eq!(restored.key, credentials.key);
        assert_eq!(restored.secret, credentials.secret);
        assert_eq!(restored.passphrase, credentials.passphrase);
    }
    #[test]
    fn secrets_are_redacted_from_debug_messages() {
        let c = from_fields("private-key", "private-secret", "private-pass", "global").unwrap();
        let debug = format!("{c:?} {:?}", SecretInput("private-secret".into()));
        assert!(!debug.contains("private-secret"));
        assert!(!debug.contains("private-key"));
        assert!(from_fields("key", "", "pass", "global").is_err());
    }
}
