//! 连接与 schema 自检。
//!
//! 注意：分区表**没有 DEFAULT 分区**（故意的），插入超范围会直接报错。
//! 所以启动时必须先把未来几个月建好，否则跨月那一刻采集会开始失败。

use std::time::Duration;

use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};
use tracing::{info, warn};

use crate::error::{AppError, Result};

pub async fn connect(database_url: &str) -> Result<PgPool> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        match PgPoolOptions::new()
            .max_connections(10)
            .acquire_timeout(Duration::from_secs(10))
            .connect(database_url)
            .await
        {
            Ok(pool) => {
                info!("数据库已连接");
                return Ok(pool);
            }
            Err(e) => {
                if attempt >= 15 {
                    return Err(AppError::Db(e));
                }
                warn!(attempt, err = %e, "数据库连接失败，2s 后重试");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

#[path = "migrations.rs"]
mod migrations;

/// 在事务与数据库锁内初始化/升级 schema；兼容 Docker 初始化的旧数据库。
pub async fn ensure_ready(pool: &PgPool) -> Result<()> {
    migrations::apply(pool).await
}

/// 程序内置迁移的最高版本，供 `--version` 与发布清单使用。
pub fn latest_migration_version() -> i64 {
    migrations::latest_version()
}

#[cfg(any(test, feature = "test-support"))]
#[path = "test_database.rs"]
pub mod test_support;

/// 确保从本月到未来 `months_ahead` 个月的分区都在。
pub async fn ensure_partitions(pool: &PgPool, months_ahead: i32) -> Result<u32> {
    let rows = sqlx::query(
        r#"
        SELECT market.ensure_candle_partition(m::date) AS _
        FROM generate_series(
                 date_trunc('month', now())::date,
                 (date_trunc('month', now()) + make_interval(months => $1))::date,
                 interval '1 month'
             ) AS m
        "#,
    )
    .bind(months_ahead)
    .execute(pool)
    .await?;

    Ok(rows.rows_affected() as u32)
}

/// 库里最新的 1m K 线时间（用于增量回补）。
pub async fn latest_candle_ts(
    pool: &PgPool,
    inst_id: &str,
) -> Result<Option<chrono::DateTime<chrono::Utc>>> {
    let row = sqlx::query("SELECT max(ts) AS ts FROM market.saved_candle_1m WHERE inst_id = $1")
        .bind(inst_id)
        .fetch_one(pool)
        .await?;
    Ok(row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("ts")?)
}

/// 库里最早的 1m K 线时间（用于"向前补历史"）。
///
/// 和 `latest_candle_ts` 是两个方向：增量补是往后，补历史是往前，
/// 混用会导致回补永远只重复拉取最近那一段。
pub async fn earliest_candle_ts(
    pool: &PgPool,
    inst_id: &str,
) -> Result<Option<chrono::DateTime<chrono::Utc>>> {
    let row = sqlx::query("SELECT min(ts) AS ts FROM market.saved_candle_1m WHERE inst_id = $1")
        .bind(inst_id)
        .fetch_one(pool)
        .await?;
    Ok(row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("ts")?)
}

pub async fn candle_count(pool: &PgPool, inst_id: &str) -> Result<i64> {
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM market.saved_candle_1m WHERE inst_id = $1")
            .bind(inst_id)
            .fetch_one(pool)
            .await?;
    Ok(n)
}
