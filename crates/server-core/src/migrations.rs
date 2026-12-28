//! 已发布的 SQL 文件保持不变，后续升级只追加版本。
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};

use crate::error::{AppError, Result};

struct Migration {
    version: i64,
    name: &'static str,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "baseline",
        sql: include_str!("../../../infra/postgres/init/01_schema.sql"),
    },
    Migration {
        version: 2,
        name: "open_interest",
        sql: include_str!("../../../infra/postgres/migrations/01_open_interest.sql"),
    },
    Migration {
        version: 3,
        name: "mark_candles",
        sql: include_str!("../../../infra/postgres/mark_candles.sql"),
    },
    Migration {
        version: 4,
        name: "collection_preference",
        sql: include_str!("../../../infra/postgres/migrations/02_collection.sql"),
    },
    Migration {
        version: 5,
        name: "backtest_coverage",
        sql: include_str!("../../../infra/postgres/migrations/03_backtest_coverage.sql"),
    },
];

fn checksum(sql: &str) -> String {
    // Windows / Linux 的 Git 换行设置不能改变已发布迁移的身份。
    format!("{:x}", Sha256::digest(sql.replace("\r\n", "\n").as_bytes()))
}

/// 已发布迁移的最高版本号。发布清单、升级前比对都以程序本身为准，
/// 不从源码文本里猜——测试里也有 `version:` 字样，扫文本会读到测试里的版本。
pub(super) fn latest_version() -> i64 {
    MIGRATIONS.iter().map(|m| m.version).max().unwrap_or(0)
}

pub(super) async fn apply(pool: &PgPool) -> Result<()> {
    apply_migrations(pool, MIGRATIONS).await
}

async fn apply_migrations(pool: &PgPool, migrations: &[Migration]) -> Result<()> {
    let mut tx = pool.begin().await?;
    // 同一数据库的并发启动串行迁移；锁随提交/回滚自动释放。
    sqlx::query("SELECT pg_advisory_xact_lock(867530912)")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS public.btcq_schema_migrations (
            version bigint PRIMARY KEY, name text NOT NULL, checksum text NOT NULL,
            applied_at timestamptz NOT NULL DEFAULT now())",
    )
    .execute(&mut *tx)
    .await?;
    let applied = sqlx::query(
        "SELECT version, name, checksum FROM public.btcq_schema_migrations ORDER BY version",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (index, row) in applied.iter().enumerate() {
        let version: i64 = row.try_get("version")?;
        let migration = migrations
            .get(index)
            .filter(|m| m.version == version)
            .ok_or_else(|| {
                AppError::Config(format!(
                    "数据库迁移版本 {version} 超出当前程序或版本不连续，拒绝启动"
                ))
            })?;
        let checksum: String = row.try_get("checksum")?;
        let name: String = row.try_get("name")?;
        if checksum != self::checksum(migration.sql) || name != migration.name {
            return Err(AppError::Config(format!(
                "数据库迁移 {version} 校验失败，已应用的 SQL 不得修改"
            )));
        }
    }
    for migration in migrations.iter().skip(applied.len()) {
        sqlx::raw_sql(migration.sql).execute(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO public.btcq_schema_migrations(version,name,checksum) VALUES ($1,$2,$3)",
        )
        .bind(migration.version)
        .bind(migration.name)
        .bind(checksum(migration.sql))
        .execute(&mut *tx)
        .await?;
        tracing::info!(
            version = migration.version,
            name = migration.name,
            "数据库迁移完成"
        );
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_identity_is_stable_across_platform_line_endings() {
        assert_eq!(
            checksum("SELECT 1;\r\nSELECT 2;\r\n"),
            checksum("SELECT 1;\nSELECT 2;\n")
        );
    }

    #[tokio::test]
    #[ignore = "requires BTCQ_TEST_DATABASE_URL; always creates disposable databases"]
    async fn database_integration_migrations() {
        let database = crate::db::test_support::TestDatabase::create().await;
        let pool = &database.pool;
        let (a, b) = tokio::join!(apply(pool), apply(pool));
        a.unwrap();
        b.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM public.btcq_schema_migrations")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(count, latest_version());
        // 真实事务失败必须回滚 DDL 和版本记录。
        let mut broken = Vec::from_iter(MIGRATIONS.iter().map(|m| Migration {
            version: m.version,
            name: m.name,
            sql: m.sql,
        }));
        broken.push(Migration {
            version: latest_version() + 1,
            name: "broken",
            sql: "CREATE TABLE public.must_rollback(id int); SELECT 1/0;",
        });
        assert!(apply_migrations(pool, &broken).await.is_err());
        let absent: Option<String> =
            sqlx::query_scalar("SELECT to_regclass('public.must_rollback')::text")
                .fetch_one(pool)
                .await
                .unwrap();
        assert!(absent.is_none());
        apply(pool).await.unwrap();
        sqlx::query("UPDATE public.btcq_schema_migrations SET checksum='changed' WHERE version=2")
            .execute(pool)
            .await
            .unwrap();
        assert!(apply(pool)
            .await
            .unwrap_err()
            .to_string()
            .contains("校验失败"));
        database.close().await;

        // 已由旧版 Docker SQL 初始化的数据库不能丢失原有行情。
        let database = crate::db::test_support::TestDatabase::create().await;
        let pool = &database.pool;
        sqlx::raw_sql(MIGRATIONS[0].sql)
            .execute(pool)
            .await
            .unwrap();
        sqlx::raw_sql("INSERT INTO market.instrument(inst_id,inst_type,base_ccy,quote_ccy,lot_sz,min_sz,tick_sz)
            VALUES ('TEST-USDT','SPOT','TEST','USDT',0.00000001,0.00000001,0.00000001);
            INSERT INTO market.candle_1m(inst_id,ts,open,high,low,close,vol)
            VALUES ('TEST-USDT','2026-12-31 23:59:00+00',1,2,1,1.123456789012345678,1);")
            .execute(pool).await.unwrap();
        apply(pool).await.unwrap();
        crate::db::ensure_partitions(pool, 3).await.unwrap();
        let price: rust_decimal::Decimal =
            sqlx::query_scalar("SELECT close FROM market.candle_1m WHERE inst_id='TEST-USDT'")
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(price.to_string(), "1.123456789012345678");
        // 真实分区路由、聚合与分钟完整性。
        sqlx::raw_sql(
            "INSERT INTO market.candle_1m(inst_id,ts,open,high,low,close,vol)
            VALUES ('TEST-USDT','2027-01-01 00:00:00+00',1,2,1,2,3);",
        )
        .execute(pool)
        .await
        .unwrap();
        let tables: Vec<String> = sqlx::query_scalar("SELECT tableoid::regclass::text FROM market.candle_1m WHERE inst_id='TEST-USDT' ORDER BY ts")
            .fetch_all(pool).await.unwrap();
        assert_eq!(
            tables,
            ["market.candle_1m_202612", "market.candle_1m_202701"]
        );
        database.close().await;
    }
}
