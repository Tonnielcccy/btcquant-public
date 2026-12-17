//! Only names, opaque IDs and masked key suffixes go into the account index.
//! Credentials remain separate Windows Credential Manager entries.
use super::{delete_target, load_target, save_target, Credentials};
use serde::{Deserialize, Serialize};
use std::{io::Write, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub revision: u64,
    pub id: String,
    pub name: String,
    pub region: String,
    pub key_hint: String,
    #[serde(default = "super::demo")]
    pub environment: String,
}
impl Profile {
    pub fn execution(&self) -> &'static str {
        if self.environment == "live" {
            "okx_live"
        } else {
            "okx_demo"
        }
    }
    pub fn environment_label(&self) -> &'static str {
        if self.environment == "live" {
            "实盘"
        } else {
            "模拟盘"
        }
    }
    pub fn binding(&self) -> String {
        format!("{}{:016x}", self.id, self.revision)
    }
}
impl std::fmt::Display for Profile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Catalog {
    pub active: Option<String>,
    pub accounts: Vec<Profile>,
}
impl Catalog {
    pub fn find(&self, id: &str) -> Option<&Profile> {
        self.accounts.iter().find(|p| p.id == id)
    }
    pub fn current(&self) -> Option<&Profile> {
        self.active.as_deref().and_then(|id| self.find(id))
    }
    fn validate(&self) -> Result<(), String> {
        let mut ids = std::collections::HashSet::new();
        if self.accounts.iter().any(|p| {
            !valid_id(&p.id)
                || !ids.insert(&p.id)
                || !matches!(p.region.as_str(), "global" | "us" | "eea")
                || !matches!(p.environment.as_str(), "demo" | "live")
        }) || self
            .active
            .as_ref()
            .is_some_and(|id| self.find(id).is_none())
        {
            return Err("保存的账户列表无效，请检查账户配置文件".into());
        }
        Ok(())
    }
}
fn valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|c| c.is_ascii_hexdigit())
}
pub struct Store {
    path: PathBuf,
    prefix: String,
    legacy: String,
}
impl Default for Store {
    fn default() -> Self {
        #[cfg(not(test))]
        {
            Self {
                path: crate::data::root().join("settings/okx-demo-accounts.json"),
                prefix: "BTCq/OKX/Demo/Profiles".into(),
                legacy: "BTCq/OKX/Demo".into(),
            }
        }
        #[cfg(test)]
        {
            let tag = format!("{}-{:?}", std::process::id(), std::thread::current().id());
            Self {
                path: std::env::temp_dir()
                    .join(format!("btcq-profile-tests-{tag}"))
                    .join("accounts.json"),
                prefix: format!("BTCq/OKX/Test/{tag}"),
                legacy: format!("BTCq/OKX/Test/{tag}/Legacy"),
            }
        }
    }
}
impl Store {
    fn target(&self, id: &str) -> Result<String, String> {
        if !valid_id(id) {
            return Err("账户标识无效".into());
        }
        Ok(format!("{}/{}", self.prefix, id))
    }
    fn write(&self, c: &Catalog) -> Result<(), String> {
        c.validate()?;
        let bytes = serde_json::to_vec_pretty(c).map_err(|_| "账户列表编码失败")?;
        let temp = self
            .path
            .with_extension(format!("{:016x}.tmp", rand::random::<u64>()));
        let result = (|| {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)
                .map_err(|_| "无法写入账户列表")?;
            file.write_all(&bytes)
                .and_then(|_| file.sync_all())
                .map_err(|_| "无法保存账户列表")?;
            drop(file);
            std::fs::rename(&temp, &self.path)
                .map_err(|_| "无法替换账户列表，请稍后重试".to_string())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temp);
        }
        result
    }
    fn read(&self) -> Result<Catalog, String> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let c: Catalog = serde_json::from_slice(&bytes)
                    .map_err(|_| "账户列表无法读取，请检查账户配置文件")?;
                c.validate()?;
                Ok(c)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut c = Catalog::default();
                if let Some(credentials) = load_target(&self.legacy)? {
                    let p = profile(
                        format!("{:016x}", rand::random::<u64>()),
                        "默认模拟账户".into(),
                        &credentials,
                    );
                    let target = self.target(&p.id)?;
                    save_target(&target, &credentials)?;
                    c.active = Some(p.id.clone());
                    c.accounts.push(p);
                    if let Err(e) = self.write(&c) {
                        let _ = delete_target(&target);
                        return Err(e);
                    }
                }
                Ok(c)
            }
            Err(_) => Err("无法读取账户列表".into()),
        }
    }
    fn locked<T>(&self, f: impl FnOnce(Catalog) -> Result<T, String>) -> Result<T, String> {
        std::fs::create_dir_all(self.path.parent().ok_or("账户目录无效")?)
            .map_err(|_| "无法创建账户目录")?;
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.with_extension("lock"))
            .map_err(|_| "无法打开账户锁")?;
        fs2::FileExt::lock_exclusive(&lock).map_err(|_| "账户列表暂时不可用")?;
        f(self.read()?)
    }
    pub fn catalog(&self) -> Result<Catalog, String> {
        self.locked(Ok)
    }
    pub fn credentials(&self, id: &str) -> Result<Credentials, String> {
        let target = self.target(id)?;
        // Re-read a missing metadata-backed entry briefly. Reads never recreate
        // credentials, and an entry that remains unavailable still fails closed.
        for delay in [0, 20, 60, 120, 200] {
            if delay > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            if let Some(credentials) = load_target(&target)? {
                return Ok(credentials);
            }
        }
        Err("该账户的凭据已丢失，请编辑后重新保存".into())
    }
    pub fn load_active(&self) -> Result<Option<Credentials>, String> {
        self.locked(|c| {
            c.active
                .as_deref()
                .map(|id| self.credentials(id))
                .transpose()
        })
    }
    pub fn load_profile(&self, id: &str) -> Result<(Profile, Credentials), String> {
        self.locked(|c| {
            let profile = c.find(id).cloned().ok_or("账户已变化，请刷新后重试")?;
            let credentials = self.credentials(id)?;
            if credentials.environment != profile.environment {
                return Err("账户类型与保存的凭据不一致，请编辑后重新保存".into());
            }
            Ok((profile, credentials))
        })
    }
    pub fn save(
        &self,
        id: Option<&str>,
        name: &str,
        credentials: &Credentials,
    ) -> Result<Profile, String> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            return Err("账户名称需为 1 至 40 个字符".into());
        }
        if credentials.key.trim().is_empty()
            || credentials.secret.is_empty()
            || credentials.passphrase.is_empty()
            || !matches!(credentials.region.as_str(), "global" | "us" | "eea")
            || !matches!(credentials.environment.as_str(), "demo" | "live")
        {
            return Err("请填写完整且有效的账户凭据".into());
        }
        self.locked(|mut c| {
            if let Some(id) = id {
                if c.find(id).is_none() {
                    return Err("账户已变化，请刷新后重试".into());
                }
            }
            if c.accounts
                .iter()
                .any(|p| p.name == name && Some(p.id.as_str()) != id)
            {
                return Err("该账户名称已存在".into());
            }
            for p in &c.accounts {
                if Some(p.id.as_str()) != id && self.credentials(&p.id)?.key == credentials.key {
                    return Err(format!("该 API Key 已保存为“{}”", p.name));
                }
            }
            let id = id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{:016x}", rand::random::<u64>()));
            let old = load_target(&self.target(&id)?)?;
            let old_active = load_target(&self.legacy)?;
            let mut p = profile(id, name.into(), credentials);
            if old.as_ref() == Some(credentials) {
                if let Some(previous) = c.find(&p.id) {
                    p.revision = previous.revision;
                }
            }
            save_target(&self.target(&p.id)?, credentials)?;
            if let Some(existing) = c.accounts.iter_mut().find(|v| v.id == p.id) {
                *existing = p.clone();
            } else {
                c.accounts.push(p.clone());
            }
            if c.active.is_none() {
                c.active = Some(p.id.clone());
            }
            let result = (|| {
                if c.active.as_deref() == Some(&p.id) {
                    if credentials.environment == "demo" {
                        save_target(&self.legacy, credentials)?;
                    } else {
                        delete_target(&self.legacy)?;
                    }
                }
                self.write(&c)
            })();
            if let Err(e) = result {
                restore(&self.target(&p.id)?, old.as_ref());
                restore(&self.legacy, old_active.as_ref());
                return Err(e);
            }
            Ok(p)
        })
    }
    pub fn activate(&self, id: &str, binding: &str) -> Result<(), String> {
        self.locked(|mut c| {
            if c.find(id).is_none() {
                return Err("账户已变化，请刷新后重试".into());
            }
            if c.find(id).unwrap().binding() != binding {
                return Err("账户凭据已更新，请重新连接".into());
            }
            let credentials = self.credentials(id)?;
            let old = load_target(&self.legacy)?;
            if credentials.environment == "demo" {
                save_target(&self.legacy, &credentials)?;
            } else {
                delete_target(&self.legacy)?;
            }
            c.active = Some(id.into());
            if let Err(e) = self.write(&c) {
                restore(&self.legacy, old.as_ref());
                return Err(e);
            }
            Ok(())
        })
    }
    pub fn delete(&self, id: &str) -> Result<(), String> {
        self.locked(|mut c| {
            if c.find(id).is_none() {
                return Err("账户已变化，请刷新后重试".into());
            }
            let target = self.target(id)?;
            let old = load_target(&target)?;
            let old_alias = load_target(&self.legacy)?;
            delete_target(&target)?;
            let active = c.active.as_deref() == Some(id);
            c.accounts.retain(|p| p.id != id);
            let result = (|| {
                if active {
                    delete_target(&self.legacy)?;
                    c.active = None;
                }
                self.write(&c)
            })();
            if let Err(e) = result {
                restore(&target, old.as_ref());
                restore(&self.legacy, old_alias.as_ref());
                return Err(e);
            }
            Ok(())
        })
    }
}
fn restore(target: &str, old: Option<&Credentials>) {
    if let Some(c) = old {
        let _ = save_target(target, c);
    } else {
        let _ = delete_target(target);
    }
}
fn profile(id: String, name: String, c: &Credentials) -> Profile {
    let suffix: String = c
        .key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    Profile {
        revision: rand::random::<u64>(),
        id,
        name,
        region: c.region.clone(),
        key_hint: if c.key.chars().count() > 4 {
            format!("•••• {suffix}")
        } else {
            "••••".into()
        },
        environment: c.environment.clone(),
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn saved_accounts_survive_reload_switch_and_delete_without_plaintext_index() {
        let tag = format!("{:016x}", rand::random::<u64>());
        let dir = std::env::temp_dir().join(format!("btcq-profiles-{tag}"));
        let s = Store {
            path: dir.join("accounts.json"),
            prefix: format!("BTCq/OKX/Test/{tag}"),
            legacy: format!("BTCq/OKX/Test/{tag}/Legacy"),
        };
        let a = Credentials {
            key: "isolated-key-a".into(),
            secret: "isolated-secret-a".into(),
            passphrase: "isolated-pass-a".into(),
            region: "global".into(),
            environment: "demo".into(),
        };
        save_target(&s.legacy, &a).unwrap();
        let migrated = s.catalog().unwrap();
        assert_eq!(migrated.accounts.len(), 1);
        let first = migrated.active.unwrap();
        assert_eq!(s.credentials(&first).unwrap(), a);
        let b = Credentials {
            key: "isolated-key-b".into(),
            secret: "isolated-secret-b".into(),
            passphrase: "isolated-pass-b".into(),
            region: "eea".into(),
            environment: "demo".into(),
        };
        let second = s.save(None, "第二账户", &b).unwrap();
        assert_eq!(s.credentials(&second.id).unwrap(), b);
        assert_eq!(s.catalog().unwrap().active.as_deref(), Some(first.as_str()));
        assert!(s.save(None, "重复账户", &b).is_err());
        let mut live = b.clone();
        live.key = "isolated-live-key".into();
        live.environment = "live".into();
        let live_profile = s.save(None, "离线实盘配置", &live).unwrap();
        s.activate(&live_profile.id, &live_profile.binding())
            .unwrap();
        assert!(load_target(&s.legacy).unwrap().is_none());
        assert_eq!(s.load_active().unwrap().unwrap().environment, "live");
        s.delete(&live_profile.id).unwrap();
        s.activate(&second.id, &second.binding()).unwrap();
        assert_eq!(s.load_active().unwrap().unwrap(), b);
        let renamed = s.save(Some(&second.id), "重命名", &b).unwrap();
        assert_eq!(renamed.binding(), second.binding());
        let mut rotated = b.clone();
        rotated.secret = "isolated-rotated-secret".into();
        let newer = s.save(Some(&second.id), "重命名", &rotated).unwrap();
        assert_ne!(newer.binding(), second.binding());
        assert!(s.activate(&second.id, &second.binding()).is_err());
        s.activate(&newer.id, &newer.binding()).unwrap();
        assert_eq!(s.load_active().unwrap().unwrap(), rotated);
        assert_eq!(
            s.catalog().unwrap().find(&second.id).unwrap().name,
            "重命名"
        );
        let bytes = std::fs::read(&s.path).unwrap();
        for secret in [
            &a.key,
            &a.secret,
            &a.passphrase,
            &b.key,
            &b.secret,
            &b.passphrase,
            &rotated.secret,
        ] {
            assert!(!String::from_utf8_lossy(&bytes).contains(secret));
        }
        assert!(s.credentials("../../arbitrary-target").is_err());
        s.delete(&second.id).unwrap();
        assert!(s.load_active().unwrap().is_none());
        assert!(load_target(&s.legacy).unwrap().is_none());
        s.delete(&first).unwrap();
        assert!(s.catalog().unwrap().accounts.is_empty());
        std::fs::write(&s.path, b"{broken metadata").unwrap();
        assert!(s.catalog().is_err());
        assert!(s.save(None, "不得覆盖损坏列表", &a).is_err());
        let _ = std::fs::remove_file(&s.path);
        let _ = std::fs::remove_file(s.path.with_extension("lock"));
        let _ = std::fs::remove_dir(dir);
    }
}
