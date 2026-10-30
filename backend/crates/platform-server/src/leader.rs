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

/// 数据面锁的竞争间隔（interfaces §35.2）。
///
/// 契约要求 standby 在 **≤2 个探针周期**（periodSeconds: 5）内接管。后台写者锁用
/// 30s 是为了少打扰数据库，但数据面用 30s 会让故障转移慢到 30s 以上，所以单独取 5s。
pub const DATA_PLANE_TICK: Duration = Duration::from_secs(5);

/// 后台任务的写者角色（锁的哈希键）。
pub const WORKER_LOCK_KEY: &str = "dataaigateway:worker";

/// 数据面（MCP 3001）的写者角色（interfaces §35.2）。
pub const DATA_LOCK_KEY: &str = "dataaigateway:dataplane";

/// 基于 PG 咨询锁的 `Leadership`。
pub struct PgLeader {
    held: Arc<AtomicBool>,
    /// 每次领导权变化时发一条（供数据面在丢锁瞬间关闭监听）。
    events: tokio::sync::watch::Sender<bool>,
}

impl Leadership for PgLeader {
    fn is_leader(&self) -> bool {
        self.held.load(Ordering::Relaxed)
    }
}

impl PgLeader {
    /// 起一个常驻任务去竞争锁；返回可直接交给各循环的句柄。
    pub fn spawn(database_url: String, key: &'static str) -> Arc<PgLeader> {
        Self::spawn_with_tick(database_url, key, LEADERSHIP_TICK)
    }

    /// 同上，但自定义竞争/保活间隔（数据面用更短的 `DATA_PLANE_TICK`）。
    pub fn spawn_with_tick(
        database_url: String,
        key: &'static str,
        tick: Duration,
    ) -> Arc<PgLeader> {
        let held = Arc::new(AtomicBool::new(false));
        let (events, _) = tokio::sync::watch::channel(false);
        let handle = Arc::new(PgLeader {
            held: held.clone(),
            events: events.clone(),
        });
        tokio::spawn(contend(database_url, key, held, events, tick));
        handle
    }

    /// 订阅领导权变化（初值 = 当前状态）。
    ///
    /// 数据面用它实现「丢锁即关闭 3001」：轮询 is_leader() 会有最长 30s 的双写者窗口，
    /// 而 watch 在丢锁的那一刻就能唤醒。
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<bool> {
        self.events.subscribe()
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

/// 发布「本进程是否后台写者」的 gauge（监控与告警的唯一来源）。
///
/// 以 `lock` 标签区分不同的锁键，便于将来加数据面 leader 时共用同一条规则。
fn set_leader_gauge(key: &str, leader: bool) {
    metrics::gauge!("platform_background_leader", "lock" => key.to_string()).set(if leader {
        1.0
    } else {
        0.0
    });
}

/// 统一发布领导权状态：原子量（供 is_leader）、指标（供告警）、watch（供数据面）。
fn publish(key: &str, leader: bool, held: &AtomicBool, events: &tokio::sync::watch::Sender<bool>) {
    held.store(leader, Ordering::Relaxed);
    set_leader_gauge(key, leader);
    // 无订阅者时 send 会失败，属正常；忽略即可。
    let _ = events.send(leader);
}

async fn contend(
    url: String,
    key: &'static str,
    held: Arc<AtomicBool>,
    events: tokio::sync::watch::Sender<bool>,
    tick: Duration,
) {
    let mut conn: Option<PgConnection> = None;
    // 只在状态**变化**时打日志：DB 挂一小时不该刷 120 条 warn。
    let mut announced: Option<bool> = None;
    loop {
        if conn.is_none() {
            match PgConnection::connect(&url).await {
                Ok(c) => conn = Some(c),
                Err(e) => {
                    publish(key, false, &held, &events);
                    if announced != Some(false) {
                        warn!(
                            error = %e,
                            key,
                            "leader: database unreachable; background work is NOT running here"
                        );
                        announced = Some(false);
                    }
                }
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
                    warn!(key, "leader: keepalive failed, dropping leadership");
                    publish(key, false, &held, &events);
                    announced = Some(false);
                    conn = None;
                }
            } else {
                match try_acquire(c, key).await {
                    Ok(true) => {
                        info!(key, "leader: acquired writer lock");
                        publish(key, true, &held, &events);
                        announced = Some(true);
                    }
                    Ok(false) => {
                        publish(key, false, &held, &events);
                        if announced.is_none() {
                            info!(
                                key,
                                "leader: another replica holds the lock; staying follower"
                            );
                            announced = Some(false);
                        }
                    }
                    Err(e) => {
                        publish(key, false, &held, &events);
                        if announced != Some(false) {
                            warn!(error = %e, key, "leader: acquire failed; retrying next tick");
                            announced = Some(false);
                        }
                        conn = None;
                    }
                }
            }
        }

        tokio::time::sleep(tick).await;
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
