//! OKX 公共行情 WebSocket 客户端
//!
//! 关键点（都踩过坑）：
//!   * OKX 的 K 线推送是**成交驱动**的：没成交就不推，"没收到" ≠ "不存在"。
//!     所以缺口的判定必须靠时间连续性，不能靠"有没有消息"。
//!   * 必须每 <30s 发一次心跳（这里用文本 `ping`，服务器回 `pong`）。
//!   * 断线重连用指数退避 + 随机抖动，避免整点集体重连把限频打爆。

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rand::Rng;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, error, info, warn};

use crate::error::{AppError, Result};
use crate::types::{dec, ms_to_dt, parse_candle_row, Bbo, Candle, CandleSource};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sub {
    pub channel: String,
    pub inst_id: String,
}

impl Sub {
    pub fn candle_1m(inst_id: impl Into<String>) -> Self {
        Self {
            channel: "candle1m".into(),
            inst_id: inst_id.into(),
        }
    }

    pub fn bbo(inst_id: impl Into<String>) -> Self {
        Self {
            channel: "bbo-tbt".into(),
            inst_id: inst_id.into(),
        }
    }

    pub fn books5(inst_id: impl Into<String>) -> Self {
        Self {
            channel: "books5".into(),
            inst_id: inst_id.into(),
        }
    }
}

/// 运行期增删订阅。
///
/// 为什么需要：采集清单是启动时定的（`INSTRUMENTS`），但界面上可以随时切到
/// 一个没采集过的标的。没有这个通道，那个标的只有历史没有实时——图表上
/// "最后一根永远不动"，看起来像卡死。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubUpdate {
    Add(Sub),
    Remove(Sub),
}

#[derive(Debug)]
pub enum WsEvent {
    Connected,
    Disconnected(String),
    Candle(Candle),
    Bbo(Bbo),
    Book(String, paper_trading::Book, std::time::Instant),
    Mark(String, i64, rust_decimal::Decimal),
    FundingTime(String, i64),
}

/// 常驻连接循环：断开就重连，永不返回（除非 channel 被关）。
///
/// `url` 必须与频道匹配：K 线在 `.../ws/v5/business`，公共频道在 `.../ws/v5/public`。
/// 用错会收到 `60018 channel doesn't exist`——这不是频道名写错，是端点错了。
pub async fn run(url: String, proxy: Option<String>, subs: Vec<Sub>, tx: mpsc::Sender<WsEvent>) {
    run_dynamic(url, proxy, subs, None, tx).await;
}

/// 常驻连接循环，额外支持运行期增删订阅。
///
/// `updates` 是 `None` 时行为与 [`run`] 完全一致（BBO 那条链路就是这么用的）。
/// 断线重连后会按当前的订阅集合整体重订一次——增删只影响这一连接，
/// 但 `subs` 本身是跨连接存活的。
pub async fn run_dynamic(
    url: String,
    proxy: Option<String>,
    mut subs: Vec<Sub>,
    mut updates: Option<mpsc::UnboundedReceiver<SubUpdate>>,
    tx: mpsc::Sender<WsEvent>,
) {
    let mut backoff_secs: u64 = 1;

    loop {
        match connect_once(&url, proxy.as_deref(), &mut subs, &mut updates, &tx).await {
            Ok(()) => {
                info!("WebSocket 正常关闭，准备重连");
                let _ = tx
                    .send(WsEvent::Disconnected("行情连接已关闭".into()))
                    .await;
                backoff_secs = 1;
            }
            Err(e) => {
                warn!(err = %e, "WebSocket 断开");
                let _ = tx.send(WsEvent::Disconnected(e.to_string())).await;
            }
        }

        if tx.is_closed() {
            info!("下游已关闭，WS 循环退出");
            return;
        }

        let jitter_ms = rand::thread_rng().gen_range(0..500);
        let wait = Duration::from_secs(backoff_secs) + Duration::from_millis(jitter_ms);
        info!(secs = wait.as_secs_f32(), "等待后重连");
        tokio::time::sleep(wait).await;
        backoff_secs = (backoff_secs * 2).min(30);
    }
}

/// 建立到 WS 端点的 TLS 连接。
///
/// 为什么要手写：`tokio-tungstenite` 不会读 `https_proxy` 环境变量。
/// 部分本机网络直连 WS 会被 TLS 层 reset，
/// 所以这里自己走 HTTP `CONNECT` 隧道，再把 TLS 建在隧道上。
async fn open_stream(
    url: &str,
    proxy: Option<&str>,
) -> Result<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let parsed = url::Url::parse(url)?;
    let host = parsed
        .host_str()
        .ok_or_else(|| AppError::Ws(format!("URL 缺少主机名: {url}")))?
        .to_string();
    // 本地进程验收无需修改系统证书信任；普通发布构建仍只允许 wss。
    let local_test = cfg!(any(test, feature = "test-support"))
        && parsed.scheme() == "ws"
        && host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if parsed.scheme() != "wss" && !local_test {
        return Err(AppError::Ws(
            "行情 WebSocket 必须使用 wss；测试构建只允许 loopback ws".into(),
        ));
    }
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| AppError::Ws(format!("URL 缺少端口: {url}")))?;

    let tcp = match proxy.filter(|p| !p.trim().is_empty()) {
        Some(p) => {
            let (phost, pport) = parse_proxy(p)?;
            let mut stream = tokio::net::TcpStream::connect((phost.as_str(), pport))
                .await
                .map_err(|e| AppError::Ws(format!("连不上代理 {phost}:{pport}: {e}")))?;

            let req = format!(
                "CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\nProxy-Connection: keep-alive\r\n\r\n"
            );
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            stream
                .write_all(req.as_bytes())
                .await
                .map_err(|e| AppError::Ws(format!("CONNECT 发送失败: {e}")))?;

            // 逐字节读到 \r\n\r\n —— 不能多读，否则会把 TLS 记录头吃掉
            let mut head = Vec::with_capacity(256);
            let mut byte = [0u8; 1];
            loop {
                let n = stream
                    .read(&mut byte)
                    .await
                    .map_err(|e| AppError::Ws(format!("CONNECT 读取失败: {e}")))?;
                if n == 0 {
                    return Err(AppError::Ws("代理在 CONNECT 阶段关闭连接".into()));
                }
                head.push(byte[0]);
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
                if head.len() > 8192 {
                    return Err(AppError::Ws("CONNECT 响应头过长".into()));
                }
            }
            let head = String::from_utf8_lossy(&head);
            if !head.contains(" 200") {
                return Err(AppError::Ws(format!(
                    "代理拒绝 CONNECT: {}",
                    head.lines().next().unwrap_or("").trim()
                )));
            }
            stream
        }
        None => tokio::net::TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|e| AppError::Ws(format!("TCP 连接失败 {host}:{port}: {e}")))?,
    };

    tcp.set_nodelay(true)
        .map_err(|e| AppError::Ws(format!("设置盘口 TCP_NODELAY 失败: {e}")))?;
    if local_test {
        return Ok(tokio_tungstenite::MaybeTlsStream::Plain(tcp));
    }
    let connector = native_tls::TlsConnector::builder()
        .build()
        .map_err(|e| AppError::Ws(format!("TLS 初始化失败: {e}")))?;
    tokio_native_tls::TlsConnector::from(connector)
        .connect(&host, tcp)
        .await
        .map(tokio_tungstenite::MaybeTlsStream::NativeTls)
        .map_err(|e| AppError::Ws(format!("TLS 握手失败 {host}:{port}: {e}")))
}

/// `http://127.0.0.1:7890` 或 `127.0.0.1:7890` → `(host, port)`
fn parse_proxy(p: &str) -> Result<(String, u16)> {
    let s = p.trim();
    let s = s.split("://").last().unwrap_or(s);
    let s = s.trim_end_matches('/');
    match s.rsplit_once(':') {
        Some((h, port)) => Ok((
            h.trim_matches(['[', ']']).to_string(),
            port.parse::<u16>()
                .map_err(|_| AppError::Ws(format!("代理端口非法: {p}")))?,
        )),
        None => Err(AppError::Ws(format!("代理地址缺少端口: {p}"))),
    }
}

async fn connect_once(
    url: &str,
    proxy: Option<&str>,
    subs: &mut Vec<Sub>,
    updates: &mut Option<mpsc::UnboundedReceiver<SubUpdate>>,
    tx: &mpsc::Sender<WsEvent>,
) -> Result<()> {
    let stream = open_stream(url, proxy).await?;
    let (ws, _resp) = tokio_tungstenite::client_async(url, stream)
        .await
        .map_err(|e| AppError::Ws(format!("WS 握手失败: {e}")))?;

    let (mut write, mut read) = ws.split();

    // 去重：重连时集合可能已经积累了重复项，重复订阅 OKX 会回错误
    subs.sort_by(|a, b| (&a.channel, &a.inst_id).cmp(&(&b.channel, &b.inst_id)));
    subs.dedup();

    if !subs.is_empty() {
        let args: Vec<Value> = subs
            .iter()
            .map(|s| json!({ "channel": s.channel, "instId": s.inst_id }))
            .collect();
        let sub_msg = json!({ "op": "subscribe", "args": args }).to_string();
        write
            .send(Message::Text(sub_msg))
            .await
            .map_err(|e| AppError::Ws(format!("发送订阅失败: {e}")))?;

        info!(subs = subs.len(), "已发送订阅");
    }
    let _ = tx.send(WsEvent::Connected).await;

    let mut heartbeat = tokio::time::interval(Duration::from_secs(25));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    // 发送端消失后这条分支必须停用，否则 `recv()` 会立刻返回 None 造成忙等
    let mut updates_open = updates.is_some();

    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                write
                    .send(Message::Text("ping".to_string()))
                    .await
                    .map_err(|e| AppError::Ws(format!("心跳失败: {e}")))?;
                debug!("-> ping");
            }
            update = next_sub_update(updates), if updates_open => {
                match update {
                    Some(SubUpdate::Add(sub)) => {
                        if !subs.contains(&sub) {
                            let msg = json!({
                                "op": "subscribe",
                                "args": [{ "channel": sub.channel, "instId": sub.inst_id }],
                            })
                            .to_string();
                            // 先更新重连所需的订阅集合，发送时断线也不会漏掉新增品种。
                            subs.push(sub.clone());
                            write
                                .send(Message::Text(msg))
                                .await
                                .map_err(|e| AppError::Ws(format!("动态订阅失败: {e}")))?;
                            info!(inst = %sub.inst_id, channel = %sub.channel, "运行期新增订阅");
                        }
                    }
                    Some(SubUpdate::Remove(sub)) => {
                        if subs.iter().any(|s| s == &sub) {
                            let msg = json!({
                                "op": "unsubscribe",
                                "args": [{ "channel": sub.channel, "instId": sub.inst_id }],
                            })
                            .to_string();
                            subs.retain(|s| s != &sub);
                            write
                                .send(Message::Text(msg))
                                .await
                                .map_err(|e| AppError::Ws(format!("取消订阅失败: {e}")))?;
                            info!(inst = %sub.inst_id, channel = %sub.channel, "运行期取消订阅");
                        }
                    }
                    None => updates_open = false,
                }
            }
            incoming = read.next() => {
                let msg = match incoming {
                    None => return Ok(()),                        // 服务端正常关闭
                    Some(Err(e)) => return Err(AppError::Ws(format!("读取失败: {e}"))),
                    Some(Ok(m)) => m,
                };

                // Ping/Pong/Close 帧交给 tungstenite 处理；这里只关心文本
                let text = match msg {
                    Message::Text(t) => t,
                    Message::Ping(_) | Message::Pong(_) => continue,
                    Message::Close(_) => return Ok(()),
                    Message::Binary(_) => continue,
                    Message::Frame(_) => continue,
                };

                if text.eq_ignore_ascii_case("pong") {
                    debug!("<- pong");
                    continue;
                }

                if let Err(e) = handle_text(&text, tx).await {
                    // 单条消息解析失败不该拖垮连接
                    warn!(err = %e, "消息处理失败");
                }
            }
        }
    }
}

/// 等一条订阅变更；`None` 表示发送端已经没了（此时调用方应停用该分支）。
async fn next_sub_update(rx: &mut Option<mpsc::UnboundedReceiver<SubUpdate>>) -> Option<SubUpdate> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn handle_text(text: &str, tx: &mpsc::Sender<WsEvent>) -> Result<()> {
    let v: Value = serde_json::from_str(text)?;

    // 事件消息：订阅成功 / 错误
    if let Some(event) = v["event"].as_str() {
        match event {
            "error" => {
                error!(
                    code = v["code"].as_str().unwrap_or("?"),
                    msg = v["msg"].as_str().unwrap_or(""),
                    "OKX WS 返回错误"
                );
            }
            "subscribe" | "unsubscribe" => {
                info!(
                    channel = v["arg"]["channel"].as_str().unwrap_or("?"),
                    inst = v["arg"]["instId"].as_str().unwrap_or("?"),
                    "订阅确认"
                );
            }
            other => debug!(event = other, "其它事件"),
        }
        return Ok(());
    }

    let channel = v["arg"]["channel"].as_str().unwrap_or_default();
    let inst_id = v["arg"]["instId"].as_str().unwrap_or_default();
    let Some(data) = v["data"].as_array() else {
        return Ok(());
    };

    match channel {
        "mark-price" => {
            for d in data {
                let ts = d["ts"]
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| AppError::Ws("标记价格缺少时间戳".into()))?;
                let price = dec("markPx", d["markPx"].as_str().unwrap_or(""))?;
                let _ = tx.send(WsEvent::Mark(inst_id.into(), ts, price)).await;
            }
        }
        "funding-rate" => {
            for d in data {
                let time = d["fundingTime"]
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| AppError::Ws("缺少资金费结算时间".into()))?;
                let _ = tx.send(WsEvent::FundingTime(inst_id.into(), time)).await;
            }
        }
        "books5" => {
            for d in data {
                let received = std::time::Instant::now();
                let levels = |side: &str| -> Result<Vec<paper_trading::Level>> {
                    d[side]
                        .as_array()
                        .ok_or_else(|| AppError::Ws("盘口缺少深度".into()))?
                        .iter()
                        .take(5)
                        .map(|v| {
                            Ok(paper_trading::Level {
                                price: dec("book.price", v[0].as_str().unwrap_or(""))?,
                                size: dec("book.size", v[1].as_str().unwrap_or(""))?,
                            })
                        })
                        .collect()
                };
                let book = paper_trading::Book {
                    exchange_ms: d["ts"]
                        .as_str()
                        .and_then(|s| s.parse().ok())
                        .ok_or_else(|| AppError::Ws("盘口缺少时间戳".into()))?,
                    received_ms: chrono::Utc::now().timestamp_millis(),
                    received_tick: 0,
                    sequence: d["seqId"]
                        .as_i64()
                        .ok_or_else(|| AppError::Ws("盘口缺少序号".into()))?,
                    bids: levels("bids")?,
                    asks: levels("asks")?,
                };
                if tx
                    .send(WsEvent::Book(inst_id.into(), book, received))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
        "candle1m" => {
            for row in data {
                let Some(arr) = row.as_array() else { continue };
                let fields: Vec<String> = arr
                    .iter()
                    .map(|x| x.as_str().map(str::to_string).unwrap_or_default())
                    .collect();
                match parse_candle_row(inst_id, &fields, CandleSource::Ws) {
                    Ok(c) => {
                        let _ = tx.send(WsEvent::Candle(c)).await;
                    }
                    Err(e) => warn!(%inst_id, err = %e, "K 线解析失败"),
                }
            }
        }
        "bbo-tbt" => {
            for d in data {
                match parse_bbo(inst_id, d) {
                    Ok(b) => {
                        let _ = tx.send(WsEvent::Bbo(b)).await;
                    }
                    Err(e) => warn!(%inst_id, err = %e, "BBO 解析失败"),
                }
            }
        }
        other => debug!(channel = other, "未处理的频道"),
    }

    Ok(())
}

fn parse_bbo(inst_id: &str, d: &Value) -> Result<Bbo> {
    let ask = d["asks"].as_array().and_then(|a| a.first());
    let bid = d["bids"].as_array().and_then(|b| b.first());

    let (Some(ask), Some(bid)) = (ask, bid) else {
        return Err(AppError::Config("BBO 数据缺少 asks/bids".into()));
    };

    let ask_px = ask.get(0).and_then(|x| x.as_str()).unwrap_or("0");
    let ask_sz = ask.get(1).and_then(|x| x.as_str()).unwrap_or("0");
    let bid_px = bid.get(0).and_then(|x| x.as_str()).unwrap_or("0");
    let bid_sz = bid.get(1).and_then(|x| x.as_str()).unwrap_or("0");

    let ts_ms = d["ts"]
        .as_str()
        .and_then(|s| s.parse::<i64>().ok())
        .ok_or_else(|| AppError::Config("BBO 缺少 ts".into()))?;

    Ok(Bbo {
        inst_id: inst_id.to_string(),
        ts: ms_to_dt("ts", ts_ms)?,
        bid: dec("bidPx", bid_px)?,
        bid_sz: dec("bidSz", bid_sz)?,
        ask: dec("askPx", ask_px)?,
        ask_sz: dec("askSz", ask_sz)?,
    })
}

#[cfg(test)]
mod paper_feed_tests {
    use super::*;
    #[tokio::test]
    async fn test_transport_never_allows_remote_plaintext() {
        let error = open_stream("ws://example.invalid:1234/public", None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("必须使用 wss"));
    }
    #[tokio::test]
    async fn public_snapshot_keeps_full_depth_sequence_and_millisecond_time() {
        let (tx, mut rx) = mpsc::channel(4);
        handle_text(r#"{"arg":{"channel":"books5","instId":"BTC-USDT"},"data":[{"ts":"1795840900123","seqId":42,"bids":[["99.1","1.23","0","1"],["99.0","2","0","1"]],"asks":[["99.2","3","0","1"]]}]}"#,&tx).await.unwrap();
        let WsEvent::Book(inst, book, received) = rx.recv().await.unwrap() else {
            panic!("expected book")
        };
        assert_eq!(inst, "BTC-USDT");
        assert_eq!(book.sequence, 42);
        assert_eq!(book.exchange_ms, 1795840900123);
        assert_eq!(book.bids.len(), 2);
        assert_eq!(book.bids[0].size.to_string(), "1.23");
        assert!(received.elapsed() < Duration::from_secs(1));
    }
}
