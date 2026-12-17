//! 只迁移界面与编辑偏好，不迁移账户、目录和正在查看的行情。
use super::Settings;
use serde::{Deserialize, Serialize};

pub(super) const MAX_BACKUP_BYTES: usize = 2 * 1024 * 1024;
const FIELDS: &[&str] = &[
    "show_volume",
    "indicators",
    "chart",
    "vol_ratio",
    "tz",
    "editor_font_size",
    "autosave_secs",
    "script_timeout_secs",
    "fills_page_size",
    "reduced_motion",
    "oi_unit",
    "startup_page",
    "theme",
    "list_density",
    "remember_sort",
    "list_sorts",
    "output",
];
#[derive(Serialize, Deserialize)]
struct Backup {
    format: String,
    version: u32,
    preferences: serde_json::Map<String, serde_json::Value>,
}
impl Settings {
    pub(super) fn export_preferences(&self) -> Result<String, String> {
        let values = serde_json::to_value(self).map_err(|_| "无法生成偏好备份")?;
        let preferences = FIELDS
            .iter()
            .filter_map(|key| values.get(*key).cloned().map(|v| ((*key).into(), v)))
            .collect();
        serde_json::to_string_pretty(&Backup {
            format: "BTCQuant preferences".into(),
            version: 1,
            preferences,
        })
        .map_err(|_| "无法生成偏好备份".into())
    }
    pub(super) fn import_preferences(&self, content: &str) -> Result<Self, String> {
        if content.len() > MAX_BACKUP_BYTES {
            return Err("偏好备份文件不能超过 2 MB".into());
        }
        let backup: Backup =
            serde_json::from_str(content).map_err(|_| "这不是有效的 BTCQuant 偏好备份")?;
        if backup.format != "BTCQuant preferences" || backup.version != 1 {
            return Err("不支持此偏好备份格式或版本".into());
        }
        let mut values = serde_json::to_value(self).map_err(|_| "无法读取当前偏好")?;
        let mut count = 0;
        for key in FIELDS {
            if let Some(value) = backup.preferences.get(*key) {
                values[*key] = value.clone();
                count += 1;
            }
        }
        if count == 0 {
            return Err("备份中没有可导入的偏好".into());
        }
        serde_json::from_value::<Settings>(values)
            .map(Settings::sanitized)
            .map_err(|_| "偏好备份中的选项或数值无效".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backup_only_transfers_preferences_and_keeps_current_paths_and_market() {
        let original = Settings {
            theme: "light".into(),
            list_density: crate::catalog::Density::Spacious,
            output: crate::script::OutputPreferences {
                wrap: false,
                preview_kib: 256,
            },
            inst: "ETH-USDT".into(),
            notebook_dir: Some(std::env::temp_dir().join("private-notebooks")),
            ..Settings::default()
        };
        let encoded = original.export_preferences().unwrap();
        assert!(!encoded.contains("private-notebooks") && !encoded.contains("ETH-USDT"));
        let mut wire: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        wire["preferences"]["notebook_dir"] = "C:/untrusted".into();
        wire["preferences"]["secret"] = "never-import-this".into();
        let current = Settings {
            notebook_dir: Some(std::env::temp_dir().join("current")),
            ..Settings::default()
        };
        let imported = current.import_preferences(&wire.to_string()).unwrap();
        assert_eq!(imported.theme, "light");
        assert_eq!(imported.list_density, crate::catalog::Density::Spacious);
        assert_eq!(imported.output, original.output);
        assert_eq!(imported.notebook_dir, current.notebook_dir);
        assert_eq!(imported.inst, current.inst);
        assert!(!imported
            .export_preferences()
            .unwrap()
            .contains("never-import-this"));
    }
    #[test]
    fn invalid_or_unsupported_backups_do_not_replace_existing_settings() {
        let current = Settings::default();
        for bad in [
            "{}",
            "not json",
            r#"{"format":"BTCQuant preferences","version":2,"preferences":{"theme":"light"}}"#,
            r#"{"format":"BTCQuant preferences","version":1,"preferences":{"output":{"wrap":"invalid"}}}"#,
        ] {
            assert!(current.import_preferences(bad).is_err());
        }
        assert_eq!(current.theme, "dark");
        let mut wire: serde_json::Value =
            serde_json::from_str(&current.export_preferences().unwrap()).unwrap();
        wire["preferences"]["editor_font_size"] = 999.into();
        assert_eq!(
            current
                .import_preferences(&wire.to_string())
                .unwrap()
                .editor_font_size,
            22
        );
    }
}
