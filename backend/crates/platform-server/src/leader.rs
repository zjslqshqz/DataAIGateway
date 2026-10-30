//! PostgreSQL 咨询锁选主（dev-plan-v5 §4.2）。
//!
//! 后台任务必须只有一个写者，否则多副本会重复 reconcile、并发 purge、
//! 互相回收对方仍在用的事务句柄。这里用会话级咨询锁：
//!
//! * 锁挂在**专用连接**上（不是业务池），会话断则锁自动释放；
//! * 每个 tick 固定 30s（§14.1 #16）：未持锁就尝试获取，已持锁就 `SELECT 1` 保活；
//! * 保活失败视为丢锁，下一 tick 重新竞争——宁可短暂无人执行，也不要双写者。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use platform_core::Leadership;
use sqlx::{Connection, PgConnection};
use tracing::{info, warn};

/// 重新竞争 / 保活的固定间隔（禁止累加）。
pub const LEADERSHIP_TICK: Duration = Duration::from_secs(30);

/// 后台任务的写者角色（锁的哈希键）。
pub const WORKER_LOCK_KEY: &str = "dataaigateway:worker";

/// 基于 PG 咨询锁的 `Leadership`。
pub struct PgLeader {
    held: Arc<AtomicBool>,
}

impl Leadership for PgLeader {
    fn is_leader(&self) -> bool {
        self.held.load(Ordering::Relaxed)
    }
}

impl PgLeader {
    /// 起一个常驻任务去竞争锁；返回可直接交给各循环的句柄。
    pub fn spawn(database_url: String, key: &'static str) -> Arc<PgLeader> {
        let held = Arc::new(AtomicBool::new(false));
        let handle = Arc::new(PgLeader { held: held.clone() });
        tokio::spawn(contend(database_url, key, held));
        handle
    }
}

/// 在给定会话上尝试获取咨询锁；`true` = 拿到（且本会话持有）。
///
/// 单独暴露是为了能用真 PG 精确测「同一键只有一会话能拿到」。
pub async fn try_acquire(conn: &mut PgConnection, key: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtext($1))")
        .bind(key)
        .fetch_one(&mut *conn)
        .await
}

async fn contend(url: String, key: &'static str, held: Arc<AtomicBool>) {
    let mut conn: Option<PgConnection> = None;
    loop {
        if conn.is_none() {
            match PgConnection::connect(&url).await {
                Ok(c) => conn = Some(c),
                Err(e) => warn!(error = %e, "leader: connect failed; staying follower"),
            }
        }

        if let Some(c) = conn.as_mut() {
            if held.load(Ordering::Relaxed) {
                // 会话活着锁就在；查询失败说明连接已坏，锁大概率已释放。
                if sqlx::query_scalar::<_, i32>("SELECT 1")
                    .fetch_one(&mut *c)
                    .await
                    .is_err()
                {
                    warn!("leader: keepalive failed, dropping leadership");
                    held.store(false, Ordering::Relaxed);
                    conn = None;
                }
            } else {
                match try_acquire(c, key).await {
                    Ok(true) => {
                        info!(key, "leader: acquired background writer lock");
                        held.store(true, Ordering::Relaxed);
                    }
                    Ok(false) => {}
                    Err(e) => {
                        warn!(error = %e, "leader: acquire failed; retrying next tick");
                        conn = None;
                    }
                }
            }
        }

        tokio::time::sleep(LEADERSHIP_TICK).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Connection;

    async fn connect() -> Option<PgConnection> {
        let url = std::env::var("TEST_DATABASE_URL").ok()?;
        PgConnection::connect(&url).await.ok()
    }

    /// 真 PG 上的排他性 + 交接：同一键同时只能有一个持有者；持有者断开后，
    /// 另一个会话必须能接手（否则故障转移就卡死了）。
    ///
    /// 未设置 `TEST_DATABASE_URL` 直接返回（与 storage 集成测试同一约定），
    /// CI 的 `db-tests` 会用 filter 显式跑它。
    #[tokio::test]
    async fn one_session_holds_the_lock_and_handover_works() {
        let (Some(mut a), Some(mut b)) = (connect().await, connect().await) else {
            return;
        };
        let key = format!("test:leader:{}", uuid::Uuid::new_v4());

        assert!(
            try_acquire(&mut a, &key).await.unwrap(),
            "第一个会话必须拿到锁"
        );
        assert!(
            !try_acquire(&mut b, &key).await.unwrap(),
            "同一键只能有一个持有者（否则就是双写者）"
        );

        // 关掉持有者会话 → 锁随之释放，另一个会话在 2s 内接手。
        drop(a);
        let mut acquired = false;
        for _ in 0..20 {
            if try_acquire(&mut b, &key).await.unwrap() {
                acquired = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(acquired, "持有者断开后必须能接管");
    }
}
