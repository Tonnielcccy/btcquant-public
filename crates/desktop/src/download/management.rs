use super::*;

#[derive(Debug, Default, Clone, Copy, Eq, PartialEq)]
pub(crate) enum Tab {
    #[default]
    History,
    Gaps,
    Collection,
}

#[derive(Debug, Clone, Deserialize)]
struct GapSummary {
    inst: String,
    series: String,
    missing: i64,
    count: usize,
    ranges: Vec<(i64, i64)>,
    #[serde(default)]
    listed_at: Option<i64>,
    #[serde(default)]
    verified: Option<bool>,
}

impl GapSummary {
    fn needs_repair(&self) -> bool {
        self.missing > 0 || self.verified == Some(false)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Scan {
    pub(super) start: i64,
    pub(super) end: i64,
    pub(super) tz: i32,
    rows: Vec<GapSummary>,
}

impl Scan {
    pub(super) fn incomplete(&self) -> Vec<String> {
        let mut ids = Vec::new();
        for row in &self.rows {
            if row.needs_repair() && !ids.contains(&row.inst) {
                ids.push(row.inst.clone());
            }
        }
        ids
    }
}

pub(super) async fn post<T: serde::de::DeserializeOwned>(
    path: String,
    body: serde_json::Value,
) -> Result<T, String> {
    let reply = client::client()
        .post(format!("{}/api/{path}", crate::base()))
        .json(&body)
        .timeout(std::time::Duration::from_secs(90))
        .send()
        .await
        .map_err(|_| "本地行情服务未响应，请重试".to_owned())?;
    if reply.status() == reqwest::StatusCode::NOT_FOUND {
        return Err("请更新本地行情服务后重试".into());
    }
    if !reply.status().is_success() {
        return Err(client::api_error(reply).await);
    }
    reply
        .json()
        .await
        .map_err(|_| "无法读取行情服务响应".into())
}

pub(super) fn change(inst: String, enabled: bool) -> Task<Message> {
    Task::perform(
        post(
            "collection".into(),
            serde_json::json!({ "inst":inst,"enabled":enabled }),
        ),
        |data| Message::Download(Msg::CollectionUpdated(data)),
    )
}

impl State {
    pub(crate) fn selection(&self) -> Vec<String> {
        Inst::parse(&self.inst)
            .into_iter()
            .map(|inst| inst.id().to_owned())
            .chain(self.others.iter().cloned())
            .collect()
    }

    pub(super) fn clear_scan(&mut self) {
        self.scan_id += 1;
        self.scan = None;
        self.recheck = None;
        self.scanning = false;
        self.expanded_gap = None;
    }

    pub(super) fn launch(
        &mut self,
        insts: Vec<String>,
        start: i64,
        end: i64,
        repair: bool,
    ) -> Task<Message> {
        self.sending = true;
        if insts.len() == 1 && !repair {
            submit(
                "download",
                serde_json::json!({"inst":insts[0],"start":start,"end":end}),
            )
        } else {
            submit(
                "batch",
                serde_json::json!({"insts":insts,"start":start,"end":end,"repair":repair}),
            )
        }
    }

    pub(super) fn check_gaps(&mut self, tz: i32) -> Task<Message> {
        let (_, start, end) = match self.request(tz, Utc::now().timestamp()) {
            Ok(r) => r,
            Err(msg) => {
                self.error = Some(msg.to_owned());
                return Task::none();
            }
        };
        self.scan_interval(start, end, tz)
    }

    // 复查补齐前的确切范围。跨过整分钟后，不把刚收盘的一根算进原任务。
    pub(crate) fn after_download(&mut self, job: &Progress, tz: i32) -> Task<Message> {
        if let Some((start, end, zone)) = self.recheck {
            if job.repair && (job.start, job.end) == (start, end) {
                self.recheck = None;
                if tz == zone && job.state != "cancelled" {
                    return self.scan_interval(start, end, zone);
                }
            }
        }
        Task::none()
    }

    fn scan_interval(&mut self, start: i64, end: i64, tz: i32) -> Task<Message> {
        self.clear_scan();
        let id = self.scan_id;
        self.scanning = true;
        let insts = self.selection();
        Task::perform(
            async move {
                let rows = post(
                    "history/gaps".into(),
                    serde_json::json!({"insts":insts,"start":start,"end":end}),
                )
                .await?;
                Ok(Scan {
                    start,
                    end,
                    tz,
                    rows,
                })
            },
            move |result| Message::Download(Msg::Scanned(id, result)),
        )
    }

    pub(super) fn tabs(&self) -> Element<'static, Message> {
        let mut tabs = row![].spacing(4);
        for (tab, label) in [
            (Tab::History, "历史下载"),
            (Tab::Gaps, "缺口补齐"),
            (Tab::Collection, "持续采集"),
        ] {
            tabs = tabs.push(action(
                label,
                Some(Msg::Tab(tab)),
                Tone::Tab(tab == self.tab),
            ));
        }
        tabs.into()
    }

    pub(super) fn gaps_view(
        &self,
        scan: &Scan,
        tz: i32,
        can_repair: bool,
        compact: bool,
    ) -> Element<'static, Message> {
        let count = scan.incomplete().len();
        let mut entries = Vec::new();
        let mut checked = false;
        for gap in &scan.rows {
            let before = gap.series == "before_listing";
            checked |= !before;
            if let Some(ts) = gap.listed_at {
                let label = if before {
                    "所选区间尚未上市".into()
                } else {
                    format!("从 {} 起检查", stamp(ts, tz))
                };
                entries.push(setting(
                    &gap.inst,
                    text(label).size(13).color(th::dim()).into(),
                    compact,
                ));
            }
        }
        if count > 0 {
            entries.insert(
                0,
                setting(
                    &format!("{count} 个品种待补齐或核验"),
                    action(
                        "一键补齐",
                        can_repair.then_some(Msg::Repair),
                        Tone::Secondary,
                    ),
                    compact,
                ),
            );
        } else if checked {
            entries.push(setting(
                "可检查区间",
                text("数据完整").size(13).color(th::up()).into(),
                compact,
            ));
        }
        for (idx, gap) in scan
            .rows
            .iter()
            .enumerate()
            .filter(|(_, g)| g.needs_repair())
        {
            if gap.series == "funding" && gap.verified == Some(false) {
                entries.push(setting(
                    &format!("{} · 资金费率", gap.inst),
                    text("覆盖尚未核实").size(13).color(th::warn()).into(),
                    compact,
                ));
                if gap.missing == 0 {
                    continue;
                }
            }
            let expanded = self.expanded_gap == Some(idx);
            let funding = gap.series == "funding";
            let series = match gap.series.as_str() {
                "marks" => "标记价格",
                "funding" => "资金费率",
                _ => "成交价",
            };
            entries.push(setting(
                &format!("{} · {series}", gap.inst),
                disclosure(
                    if funding {
                        format!("缺 {} 条", gap.missing)
                    } else {
                        format!("{} 段 · 缺 {} 分钟", gap.count, gap.missing)
                    },
                    expanded,
                    Msg::GapDetails(idx),
                ),
                compact,
            ));
            if expanded {
                let mut lines = iced::widget::column![].spacing(8);
                for &(start, end) in &gap.ranges {
                    let interval = if funding || end - start == 60 {
                        stamp(start, tz)
                    } else {
                        format!("{} 至 {}", stamp(start, tz), stamp(end - 60, tz))
                    };
                    lines = lines.push(text(interval).size(13).color(th::dim()));
                }
                if gap.count > gap.ranges.len() {
                    lines = lines.push(
                        text(format!(
                            "仅显示前 {} 项，补齐时会检查全部缺口",
                            gap.ranges.len()
                        ))
                        .size(13)
                        .color(th::dim()),
                    );
                }
                entries.push(container(lines).padding([12, 16]).into());
            }
        }
        group("检查结果", entries)
    }
}

impl App {
    pub(super) fn collection_view(&self, online: bool, compact: bool) -> Element<'static, Message> {
        let form = &self.downloads;
        let mut entries = Vec::new();
        if let Some(error) = &form.error {
            entries.push(notice(error))
        }
        if !online {
            entries.push(notice("本地行情服务未连接"))
        }
        if let Some(status) = &self.status {
            if online && status.history.is_empty() {
                entries.push(
                    container(text("暂无持续采集的品种").size(13).color(th::dim()))
                        .padding([14, 16])
                        .into(),
                );
            }
            for (inst, phase) in &status.history {
                let enabled = online && form.changing.is_none();
                let controls = if form.confirm_stop.as_ref() == Some(inst) {
                    row![
                        action("取消", Some(Msg::ConfirmStop(None)), Tone::Ghost),
                        action(
                            "确认停止",
                            enabled.then(|| Msg::Collection(inst.clone(), false)),
                            Tone::Secondary
                        )
                    ]
                } else {
                    let (label, color) = match phase.as_str() {
                        _ if !online => ("未连接", th::dim()),
                        "ready" if !status.okx.ws_connected => ("行情断开", th::warn()),
                        "ready" => ("已同步", th::up()),
                        "degraded" => ("等待重试", th::warn()),
                        _ => ("同步中", th::dim()),
                    };
                    row![
                        text(label).size(13).color(color),
                        action(
                            if form.changing.as_ref() == Some(inst) {
                                "停止中"
                            } else {
                                "停止采集"
                            },
                            enabled.then(|| Msg::ConfirmStop(Some(inst.clone()))),
                            Tone::Ghost
                        )
                    ]
                };
                entries.push(setting(
                    inst,
                    controls.spacing(10).align_y(Alignment::Center).into(),
                    compact,
                ));
            }
        }
        if let Some(inst) = &form.changing {
            if !self
                .status
                .as_ref()
                .is_some_and(|s| s.history.contains_key(inst))
            {
                entries.push(setting(
                    inst,
                    text("添加中").size(13).color(th::dim()).into(),
                    compact,
                ));
            }
        }
        group("采集品种", entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlisted_dates_are_skipped_while_unverified_funding_is_actionable() {
        let rows=serde_json::from_value(serde_json::json!([
          {"inst":"ETH-USDT","series":"before_listing","missing":0,"count":0,"ranges":[],"listed_at":1711930000},
          {"inst":"BTC-USDT-SWAP","series":"funding","missing":0,"count":0,"ranges":[],"verified":false}
        ])).unwrap();
        let scan = Scan {
            start: 1711929600,
            end: 1711929660,
            tz: 0,
            rows,
        };
        assert_eq!(scan.incomplete(), ["BTC-USDT-SWAP"]);
    }

    #[test]
    fn repair_only_queues_incomplete_symbols_and_rechecks_once() {
        let rows=serde_json::from_value(serde_json::json!([
          {"inst":"ETH-USDT-SWAP","series":"trades","missing":1,"count":1,"ranges":[[1711929600,1711929660]]},
          {"inst":"ETH-USDT-SWAP","series":"marks","missing":1,"count":1,"ranges":[[1711929600,1711929660]]},
          {"inst":"BTC-USDT","series":"trades","missing":0,"count":0,"ranges":[]}
        ])).unwrap();
        let scan = Scan {
            start: 1711929600,
            end: 1711929660,
            tz: 0,
            rows,
        };
        assert_eq!(scan.incomplete(), ["ETH-USDT-SWAP"]);
        let mut form = State {
            inst: "ETH-USDT-SWAP".into(),
            recheck: Some((scan.start, scan.end, 0)),
            ..Default::default()
        };
        let mut job:Progress=serde_json::from_value(serde_json::json!({
            "id":1,"inst":"ETH-USDT-SWAP","start":scan.start,"end":scan.end,"repair":false,"state":"done","stage":"","message":"","covered":1,"written":2,"total":1
        })).unwrap();
        let _ = form.after_download(&job, 0);
        assert!(!form.scanning);
        job.repair = true;
        let _ = form.after_download(&job, 0);
        assert!(form.scanning && form.recheck.is_none());
        let id = form.scan_id;
        let _ = form.after_download(&job, 0);
        assert_eq!(form.scan_id, id);
    }
}
