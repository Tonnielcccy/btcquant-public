//! 直接打开桌面程序时，自动启动本机数据库和行情服务。
//!
//! 启动前先弄清端口上到底是谁：是本机 btcq-server（版本、实例都匹配），
//! 还是别的程序占着端口，还是根本没有服务。只判断"健康/不健康"，
//! 会把端口冲突、旧实例和真没启动混成同一个"启动失败"。

use std::time::Duration;

use crate::client::{HealthDto, ServiceInfoDto};

/// 桌面端能理解的后端接口兼容号。后端有破坏性接口变更时同步加一。
pub const SUPPORTED_API: u32 = 2;

/// 端口探测结论。
pub enum Probe {
    /// 是本机 btcq-server，接口匹配，数据库可用
    Healthy,
    /// 端口有响应，但不是可理解的 btcq-server（多半是端口冲突或别的实例）
    NotOurService(String),
    /// 是本 btcq-server，但版本、实例标识或数据库状态不对
    Incompatible(String),
    /// 没有任何服务监听
    Down,
}

/// 纯逻辑：根据健康响应判断能不能用。抽出来是为了能单独测。
pub fn classify(health: &HealthDto, expected_instance: Option<&str>) -> Result<(), (bool, String)> {
    // 返回值第二项为 true 表示"是我们的服务但状态不对"，false 表示"不是我们的服务"。
    let Some(service) = health.service.as_ref() else {
        return Err((
            false,
            "对端服务没有报告身份（旧版 btcq-server），无法确认接口兼容".into(),
        ));
    };
    if let Some(problem) =
        version_problem(service).or_else(|| instance_problem(service, expected_instance))
    {
        return Err(problem);
    }
    if health.ok && health.db {
        return Ok(());
    }
    Err((
        true,
        "btcq-server 在运行，但数据库不可用（/api/health 的 db 为 false）".into(),
    ))
}

fn version_problem(service: &ServiceInfoDto) -> Option<(bool, String)> {
    if service.name != "btcq-server" {
        return Some((
            false,
            format!(
                "端口 {} 上的服务是「{}」，不是 btcq-server",
                crate::client::api_port(),
                service.name
            ),
        ));
    }
    if service.api > SUPPORTED_API {
        return Some((
            true,
            format!(
                "后端接口版本 {} 高于桌面程序支持的 {}，请更新桌面程序",
                service.api, SUPPORTED_API
            ),
        ));
    }
    if service.api < SUPPORTED_API {
        return Some((
            true,
            format!(
                "后端接口版本 {} 低于桌面程序要求的 {}，请更新后端",
                service.api, SUPPORTED_API
            ),
        ));
    }
    None
}

fn instance_problem(service: &ServiceInfoDto, expected: Option<&str>) -> Option<(bool, String)> {
    let expected = expected?;
    let actual = service.instance.as_deref().unwrap_or("无标识");
    if actual == expected {
        return None;
    }
    Some((
        true,
        format!(
            "端口 {} 上是另一个实例（{actual}），桌面程序期望连到 {expected}",
            crate::client::api_port()
        ),
    ))
}

pub fn load_installation() -> Result<(), String> {
    let Some(root) = crate::workspace_root() else {
        return Ok(());
    };
    let path = root.join("env/installation.json");
    if !path.exists() {
        if root.join("manifest.json").is_file() && root.join("install.ps1").is_file() {
            return Err("此发行包尚未安装或缺少实例记录，请先运行 install.ps1".into());
        }
        return Ok(());
    }
    let data = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let config: serde_json::Value =
        serde_json::from_str(data.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    for key in [
        "BTCQ_INSTANCE_ID",
        "BTCQ_API_PORT",
        "BTCQ_DATA_DIR",
        "BTCQ_WSL_DISTRO",
        "BTCQ_WSL_USER",
        "BTCQ_DEPLOY_CONFIG_DIR",
    ] {
        let value = config[key].as_str().unwrap_or_default();
        if key != "BTCQ_DEPLOY_CONFIG_DIR" && value.is_empty() {
            return Err(format!("缺少 {key}"));
        }
        if key == "BTCQ_API_PORT" && value.parse::<u16>().unwrap_or(0) == 0 {
            return Err("安装端口无效".into());
        }
        // 安装目录已绑定一个实例，不能沿用启动窗口里另一套部署的端口或目录。
        if value.is_empty() {
            std::env::remove_var(key);
        } else {
            std::env::set_var(key, value);
        }
    }
    Ok(())
}

fn expected_instance() -> Option<String> {
    std::env::var("BTCQ_INSTANCE_ID")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// 优先用 PowerShell 7；没有就退回系统自带的 5.1（包内脚本两边都能解析）。
fn has_pwsh() -> bool {
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths).any(|dir| {
                let candidate = dir.join("pwsh.exe");
                candidate.is_file()
            })
        })
        .unwrap_or(false)
}

async fn probe() -> Probe {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
    else {
        return Probe::Incompatible("无法创建本地 HTTP 客户端".into());
    };
    let response = match client
        .get(format!("{}/api/health", crate::base()))
        .send()
        .await
    {
        Ok(response) => response,
        // 连接被拒、超时、DNS 失败都说明没有服务在监听
        Err(_) => return Probe::Down,
    };
    if !response.status().is_success() {
        return Probe::NotOurService(format!(
            "端口 {} 上的服务返回 HTTP {}（不是 btcq-server）",
            crate::client::api_port(),
            response.status()
        ));
    }
    let body = match response.text().await {
        Ok(body) => body,
        Err(error) => return Probe::NotOurService(format!("读取 /api/health 失败：{error}")),
    };
    let Ok(health) = serde_json::from_str::<HealthDto>(&body) else {
        return Probe::NotOurService(format!(
            "端口 {} 上的服务不是 btcq-server（/api/health 无法解析）",
            crate::client::api_port()
        ));
    };
    match classify(&health, expected_instance().as_deref()) {
        Ok(()) => Probe::Healthy,
        Err((true, message)) => Probe::Incompatible(message),
        Err((false, message)) => Probe::NotOurService(message),
    }
}

pub async fn ensure_running() -> Result<(), String> {
    match probe().await {
        Probe::Healthy => Ok(()),
        Probe::NotOurService(message) => Err(format!(
            "{message}\n请先停掉占用 {} 的程序，或用 BTCQ_API_PORT 指定别的端口。",
            crate::client::api_port()
        )),
        Probe::Incompatible(message) => Err(message),
        Probe::Down => {
            start_local_stack().await?;
            match probe().await {
                Probe::Healthy => Ok(()),
                Probe::NotOurService(message) | Probe::Incompatible(message) => Err(message),
                Probe::Down => Err(
                    "行情服务启动后仍未响应 /api/health，请查看 logs/startup.log 和 logs/server.log"
                        .into(),
                ),
            }
        }
    }
}

#[cfg(windows)]
async fn start_local_stack() -> Result<(), String> {
    use std::fs::OpenOptions;
    use std::process::Stdio;

    let root = crate::workspace_root().ok_or("无法定位 BTCQuant 工作目录")?;
    let script = root.join("env/quant.ps1");
    if !script.is_file() {
        return Err(format!("缺少本地服务启动脚本：{}", script.display()));
    }
    let log_dir = crate::data::root().join("logs/system");
    std::fs::create_dir_all(&log_dir).map_err(|e| format!("无法创建日志目录：{e}"))?;
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir.join("startup.log"))
        .map_err(|e| format!("无法创建启动日志：{e}"))?;
    let stderr = log.try_clone().map_err(|e| e.to_string())?;
    crate::log_line("本地服务未就绪，自动启动数据库和行情服务");
    // 部署实例必须用 -Stack deploy：脚本默认是 local，会把数据库和行情服务
    // 当普通 WSL 进程启动，而实例配置、端口、账本都指向容器那一套。
    let stack = if expected_instance().is_some() {
        "deploy"
    } else {
        "local"
    };
    let shell = if has_pwsh() {
        "pwsh.exe"
    } else {
        "powershell.exe"
    };
    let mut command = tokio::process::Command::new(shell);
    // 5.1 在中文代码页下会把 UTF-8 无 BOM 脚本读坏；输出统一按 UTF-8 处理
    command.env("WSL_UTF8", "1");
    if let Ok(port) = std::env::var("BTCQ_API_PORT") {
        command.env("BTCQ_API_PORT", port);
    }
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(script)
        .args(["server", "-Stack", stack])
        .current_dir(root)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(stderr))
        .kill_on_drop(true);
    let status = tokio::time::timeout(Duration::from_secs(180), command.status())
        .await
        .map_err(|_| "启动本地行情服务超时，请查看 logs/startup.log".to_string())?
        .map_err(|e| format!("无法启动本地行情服务：{e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(
            "本地行情服务启动失败，请查看 logs/startup.log 和 logs/server.log，修复后点击重试"
                .into(),
        )
    }
}

#[cfg(not(windows))]
async fn start_local_stack() -> Result<(), String> {
    Err("请先启动本地行情服务（env/quant.ps1 server，或 deploy/btcq start）".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health(api: u32, instance: Option<&str>, db: bool) -> HealthDto {
        HealthDto {
            ok: db,
            db,
            live_clients: 0,
            now: 0,
            service: Some(ServiceInfoDto {
                name: "btcq-server".into(),
                version: "0.1.0".into(),
                api,
                instance: instance.map(str::to_string),
            }),
        }
    }

    #[test]
    fn accepts_matching_backend() {
        assert!(classify(&health(SUPPORTED_API, Some("inst-a"), true), Some("inst-a")).is_ok());
    }

    #[test]
    fn rejects_newer_and_older_api() {
        let newer = classify(&health(SUPPORTED_API + 1, None, true), None).unwrap_err();
        assert!(newer.0, "属于本服务但版本不兼容");
        assert!(newer.1.contains("高于"));

        let older = classify(&health(SUPPORTED_API - 1, None, true), None).unwrap_err();
        assert!(older.0);
        assert!(older.1.contains("低于"));
    }

    #[test]
    fn reports_foreign_service_on_the_port() {
        let mut foreign = health(SUPPORTED_API, None, true);
        foreign.service.as_mut().unwrap().name = "other-service".into();
        let error = classify(&foreign, None).unwrap_err();
        assert!(!error.0, "不是我们的服务");
        assert!(error.1.contains("other-service"));
    }

    #[test]
    fn rejects_a_legacy_backend_without_identity() {
        let mut legacy = health(SUPPORTED_API, None, true);
        legacy.service = None;
        let error = classify(&legacy, None).unwrap_err();
        assert!(!error.0);
        assert!(error.1.contains("没有报告身份"));
    }

    #[test]
    fn distinguishes_instance_mismatch_from_healthy() {
        let error =
            classify(&health(SUPPORTED_API, Some("inst-b"), true), Some("inst-a")).unwrap_err();
        assert!(error.0);
        assert!(error.1.contains("另一个实例"));
        // 未配置期望实例时不做实例校验，避免误报
        assert!(classify(&health(SUPPORTED_API, Some("inst-b"), true), None).is_ok());
    }

    #[test]
    fn running_server_without_database_is_not_restarted() {
        let error = classify(
            &health(SUPPORTED_API, Some("inst-a"), false),
            Some("inst-a"),
        )
        .unwrap_err();
        assert!(error.0);
        assert!(error.1.contains("数据库不可用"));
    }
}
