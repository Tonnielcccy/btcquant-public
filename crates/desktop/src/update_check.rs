//! 手动检查公开发布版本。仅在“关于”页面点击检查时联网。
pub(crate) mod upgrade;

use std::sync::{atomic::AtomicU8, Arc};
use std::time::Duration;

use iced::Task;
use serde::Deserialize;

use crate::{App, Message};

const FEED: &str = "https://api.github.com/repos/Tonnielcccy/btcquant-public/releases?per_page=100";
const PROJECT: &str = "https://github.com/Tonnielcccy/btcquant-public";
pub(crate) const CURRENT: &str = env!("CARGO_PKG_VERSION");
const UNREACHABLE: &str = "无法连接 GitHub";
const INVALID: &str = "无法读取版本信息";

#[derive(Debug, Default)]
pub(crate) enum State {
    #[default]
    Idle,
    Checking,
    Current,
    Available(Version),
    Downloading(Version, Arc<AtomicU8>),
    Ready(Version, Arc<upgrade::Prepared>),
    Restarting,
    DownloadError(Version, String),
    Failed(&'static str),
}

#[derive(Debug, Clone)]
pub(crate) enum Msg {
    Check,
    Download,
    Prepared(Version, Result<Arc<upgrade::Prepared>, String>),
    Restart,
    Install(iced::window::Id),
    Checked(Result<Option<Version>, &'static str>),
    Open(Link),
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Link {
    Project,
    Releases,
    License,
    Version(Version),
}

impl Link {
    // Construct all targets here, never launch a URL from the network.
    fn url(self) -> String {
        match self {
            Self::Project => PROJECT.to_owned(),
            Self::Releases => format!("{PROJECT}/releases"),
            Self::License => format!("{PROJECT}/blob/main/LICENSE"),
            Self::Version(v) => format!("{PROJECT}/releases/tag/v{v}"),
        }
    }
}

impl App {
    pub(crate) fn update_software(&mut self, msg: Msg) -> Task<Message> {
        match msg {
            Msg::Download => {
                let v = match &self.updates {
                    State::Available(v) | State::DownloadError(v, _) if upgrade::supported(*v) => {
                        *v
                    }
                    _ => return Task::none(),
                };
                self.settings_notice = None;
                let progress = Arc::new(AtomicU8::new(0));
                self.updates = State::Downloading(v, progress.clone());
                return Task::perform(upgrade::prepare(v, progress), move |r| {
                    Message::Updates(Msg::Prepared(v, r))
                });
            }
            Msg::Prepared(v, result) if matches!(self.updates, State::Downloading(w, _) if w == v) =>
            {
                self.updates = match result {
                    Ok(package) => State::Ready(v, package),
                    Err(e) => State::DownloadError(v, e),
                };
            }
            Msg::Restart if matches!(self.updates, State::Ready(..)) => {
                return iced::window::get_oldest()
                    .and_then(|id| Task::done(Message::Updates(Msg::Install(id))));
            }
            Msg::Install(id) if matches!(self.updates, State::Ready(..)) => {
                if self.deleting()
                    || self.script.running()
                    || self.paper.upgrade_busy()
                    || self.jupyter.upgrade_busy()
                    || self.downloads.upgrade_busy()
                    || self
                        .status
                        .as_ref()
                        .and_then(|s| s.download.as_ref())
                        .is_some_and(|d| d.active())
                {
                    self.settings_notice = Some("请先停止运行中的任务并关闭研究文档".into());
                } else if !self.script.save_editor() {
                    self.settings_notice = Some("策略保存失败，请先保存再升级".into());
                } else if let State::Ready(_, package) = &self.updates {
                    if let Err(reason) = package.start() {
                        self.settings_notice = Some(reason.into());
                    } else {
                        self.updates = State::Restarting;
                        crate::chart_profile::flush();
                        crate::persist_settings(self);
                        return iced::window::close(id);
                    }
                }
            }
            Msg::Check
                if !matches!(
                    self.updates,
                    State::Checking | State::Downloading(..) | State::Restarting
                ) =>
            {
                self.settings_notice = None;
                self.updates = State::Checking;
                return Task::perform(check(), |result| Message::Updates(Msg::Checked(result)));
            }
            Msg::Checked(result) if matches!(self.updates, State::Checking) => {
                self.updates = match result {
                    Ok(Some(version)) => State::Available(version),
                    Ok(None) => State::Current,
                    Err(error) => State::Failed(error),
                };
            }
            Msg::Open(link) => {
                self.settings_notice =
                    (!open_browser(&link.url())).then(|| "无法打开浏览器".into());
            }
            _ => {}
        }
        Task::none()
    }
}

// BTCQuant publishes X.Y.Z and X.Y.Z-rcN. Compare N numerically (rc10 > rc9).
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Channel {
    Candidate(u32),
    Stable,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Version(u32, u32, u32, Channel);

impl Version {
    fn parse(value: &str) -> Option<Self> {
        fn number(value: &str) -> Option<u32> {
            let n: u32 = value.parse().ok()?;
            (n.to_string() == value).then_some(n)
        }
        let (core, channel) = match value.split_once("-rc") {
            Some((core, rc)) => (core, Channel::Candidate(number(rc)?)),
            None => (value, Channel::Stable),
        };
        let mut parts = core.split('.');
        let ver = Self(
            number(parts.next()?)?,
            number(parts.next()?)?,
            number(parts.next()?)?,
            channel,
        );
        parts.next().is_none().then_some(ver)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)?;
        if let Channel::Candidate(rc) = self.3 {
            write!(f, "-rc{rc}")?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

fn latest(current: Option<Version>, releases: &[Release]) -> Result<Option<Version>, &'static str> {
    let stable_only = current.is_some_and(|v| v.3 == Channel::Stable);
    let newest = releases
        .iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let v = Version::parse(r.tag_name.strip_prefix('v')?)?;
            (!stable_only || (!r.prerelease && v.3 == Channel::Stable)).then_some(v)
        })
        .max()
        .ok_or("暂无可用版本")?;
    Ok((Some(newest) > current).then_some(newest))
}

// GitHub's public Atom feed also includes RCs, but has no prerelease flag.
// Only use it for builds which accept prereleases.
fn atom_releases(data: &[u8]) -> Result<Vec<Release>, &'static str> {
    let xml = std::str::from_utf8(data).map_err(|_| INVALID)?;
    let doc = roxmltree::Document::parse(xml).map_err(|_| INVALID)?;
    let prefix = format!("{PROJECT}/releases/tag/");
    Ok(doc
        .root_element()
        .children()
        .filter(|node| node.has_tag_name("entry"))
        .filter_map(|entry| {
            let link = entry.children().find(|node| {
                node.has_tag_name("link") && node.attribute("rel") == Some("alternate")
            })?;
            let tag = link.attribute("href")?.strip_prefix(&prefix)?;
            Some(Release {
                tag_name: tag.into(),
                draft: false,
                prerelease: true,
            })
        })
        .collect())
}

fn network_error(e: reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "检查超时"
    } else {
        UNREACHABLE
    }
}

async fn body(mut response: reqwest::Response) -> Result<Vec<u8>, &'static str> {
    if !response.status().is_success() {
        return Err("GitHub 暂不可用");
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if data.len() + chunk.len() > 4 * 1024 * 1024 {
            return Err(INVALID);
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

async fn check() -> Result<Option<Version>, &'static str> {
    // A development tree can be ahead of its package version. Show the published
    // release without claiming that it is newer than the local tree.
    let current = if cfg!(debug_assertions) {
        None
    } else {
        Some(Version::parse(CURRENT).ok_or("无法识别当前版本")?)
    };
    let client = reqwest::Client::builder()
        .user_agent("BTCQuant-Desktop")
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| UNREACHABLE)?;
    let response = client
        .get(FEED)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(network_error)?;
    let releases = match response.status().as_u16() {
        403 | 429 if current.is_some_and(|v| v.3 == Channel::Stable) => {
            // Only GitHub can tell whether a stable-looking tag was marked as a prerelease.
            let latest = client
                .get(format!("{PROJECT}/releases/latest"))
                .send()
                .await
                .map_err(network_error)?;
            let tag = latest
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|h| h.to_str().ok())
                .and_then(|url| url.strip_prefix(&format!("{PROJECT}/releases/tag/")))
                .ok_or("请稍后重试")?;
            vec![Release {
                tag_name: tag.into(),
                draft: false,
                prerelease: false,
            }]
        }
        403 | 429 => {
            let feed = client
                .get(format!("{PROJECT}/releases.atom"))
                .send()
                .await
                .map_err(network_error)?;
            atom_releases(&body(feed).await?)?
        }
        _ => serde_json::from_slice(&body(response).await?).map_err(|_| INVALID)?,
    };
    latest(current, &releases)
}

// Never open a URL supplied by release metadata.
#[cfg(windows)]
fn open_browser(url: &str) -> bool {
    let wide: Vec<_> = url.encode_utf16().chain(Some(0)).collect();
    let result = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(
            std::ptr::null_mut(),
            std::ptr::null(),
            wide.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    result as usize > 32
}

#[cfg(not(windows))]
fn open_browser(url: &str) -> bool {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener).arg(url).spawn().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{self, Section};

    fn version(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn release(tag: &str) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease: tag.contains("-rc"),
        }
    }

    #[test]
    fn candidates_are_ordered_numerically_and_below_the_final_version() {
        let releases = [release("v0.1.0-rc10"), release("v0.1.0-rc9")];
        assert_eq!(
            latest(Some(version("0.1.0-rc9")), &releases),
            Ok(Some(version("0.1.0-rc10")))
        );
        assert!(version("0.1.0-rc10") < version("0.1.0"));
        assert!(version("0.9.9") < version("0.10.0-rc1"));
    }

    #[test]
    fn stable_builds_skip_prerelease_flags_and_rc_tags_even_if_mislabeled() {
        let releases = [
            Release {
                prerelease: true,
                ..release("v2.0.0")
            },
            Release {
                prerelease: false,
                ..release("v1.0.0-rc1")
            },
            release("v0.1.1"),
        ];
        assert_eq!(
            latest(Some(version("0.1.0")), &releases),
            Ok(Some(version("0.1.1")))
        );
    }

    #[test]
    fn same_or_older_releases_are_not_upgrades() {
        let releases = [release("v0.1.0-rc8"), release("v0.1.0-rc7")];
        for local in ["0.1.0-rc8", "0.1.0-rc9"] {
            assert_eq!(latest(Some(version(local)), &releases), Ok(None));
        }
        assert_eq!(latest(None, &releases), Ok(Some(version("0.1.0-rc8"))));
    }

    #[test]
    fn drafts_and_unrecognized_tags_cannot_produce_an_update_or_all_clear() {
        let releases = [
            Release {
                draft: true,
                ..release("v3.0.0")
            },
            release("v1.2.3-rc"),
            release("v1.2.3/../../other"),
            release("v1.2.3.4"),
            release("v01.2.3"),
            release("v1.2.3-rc1?x=y"),
            release("other"),
        ];
        assert!(latest(None, &releases).is_err());
        assert!(latest(None, &[]).is_err());
        assert!(Version::parse(CURRENT).is_some());
    }

    #[test]
    fn public_release_response_uses_only_the_tag_for_the_browser() {
        let json = r#"[{"tag_name":"v0.1.0","draft":false,"prerelease":false,"html_url":"https://example.com"}]"#;
        let releases: Vec<Release> = serde_json::from_str(json).unwrap();
        let found = latest(Some(version("0.1.0-rc8")), &releases)
            .unwrap()
            .unwrap();
        assert_eq!(
            Link::Version(found).url(),
            format!("{PROJECT}/releases/tag/v0.1.0")
        );
    }

    #[test]
    fn rate_limit_fallback_only_reads_release_links_from_this_project() {
        let xml = format!(
            r#"<feed xmlns="http://www.w3.org/2005/Atom">
            <entry><link rel="alternate" href="https://example.com/releases/tag/v2.0.0"/></entry>
            <entry><link rel="alternate" href="{PROJECT}/releases/tag/v0.1.0-rc8"/></entry>
        </feed>"#
        );
        let releases = atom_releases(xml.as_bytes()).unwrap();
        assert_eq!(
            latest(Some(version("0.1.0-rc7")), &releases),
            Ok(Some(version("0.1.0-rc8")))
        );
        assert!(atom_releases(b"<invalid").is_err());
    }

    #[test]
    fn in_flight_download_ignores_rechecks_and_stale_completions() {
        let (mut app, _) = App::new();
        let target = version("0.1.0-rc10");
        app.updates = State::Downloading(target, Arc::new(AtomicU8::new(20)));
        let _ = app.update_software(Msg::Check);
        let _ = app.update_software(Msg::Prepared(version("0.1.0-rc9"), Err("旧任务".into())));
        assert!(matches!(app.updates, State::Downloading(v, _) if v == target));
        let _ = app.update_software(Msg::Prepared(target, Err("校验失败".into())));
        assert!(
            matches!(&app.updates, State::DownloadError(v, e) if *v == target && e == "校验失败")
        );
        let _ = app.update_software(Msg::Restart);
        assert!(matches!(app.updates, State::DownloadError(..)));
    }

    #[test]
    fn opening_about_is_idle_and_failed_checks_can_be_retried() {
        let (mut app, _) = App::new();
        assert_eq!(Section::ALL.last(), Some(&Section::About));
        let _ = app.update_settings(settings::Msg::Section(Section::About));
        assert!(matches!(app.updates, State::Idle));
        let _ = app.update_inner(Message::Updates(Msg::Check));
        assert!(matches!(app.updates, State::Checking));
        let _ = app.update_software(Msg::Checked(Err(UNREACHABLE)));
        assert!(matches!(app.updates, State::Failed(_)));
        let _ = app.update_software(Msg::Check);
        let _ = app.update_settings(settings::Msg::Section(Section::General));
        app.settings_notice = Some("other".into());
        let _ = app.update_software(Msg::Checked(Ok(None)));
        assert!(matches!(app.updates, State::Current));
        assert_eq!(app.settings_section, Section::General);
        assert_eq!(app.settings_notice.as_deref(), Some("other"));
    }
}
