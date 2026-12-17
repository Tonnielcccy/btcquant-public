//! 集成测试仅创建并删除本次生成的测试库，绝不重置传入的数据库。
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::atomic::{AtomicU32, Ordering};

pub struct TestDatabase {
    pub pool: PgPool,
    admin: PgPool,
    name: String,
}

impl TestDatabase {
    pub async fn create() -> Self {
        let connection = std::env::var("BTCQ_TEST_DATABASE_URL")
            .expect("set BTCQ_TEST_DATABASE_URL to a PostgreSQL account with CREATEDB");
        let admin = PgPoolOptions::new()
            .max_connections(2)
            .connect(&connection)
            .await
            .unwrap();
        // 并行测试可能读到同一个系统时钟值，进程内序号保证各用各的库。
        static NEXT_DATABASE: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "btcq_test_{}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DATABASE.fetch_add(1, Ordering::Relaxed)
        );
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await
            .unwrap();
        let mut url = url::Url::parse(&connection).unwrap();
        url.set_path(&format!("/{name}"));
        let pool = PgPoolOptions::new()
            .max_connections(5)
            .connect(url.as_str())
            .await
            .unwrap();
        Self { pool, admin, name }
    }

    pub async fn close(self) {
        self.pool.close().await;
        assert!(
            self.name.starts_with("btcq_test_")
                && self
                    .name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
        );
        sqlx::query(&format!("DROP DATABASE {} WITH (FORCE)", self.name))
            .execute(&self.admin)
            .await
            .unwrap();
        self.admin.close().await;
    }
}
