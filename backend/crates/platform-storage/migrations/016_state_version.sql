-- P0（dev-plan-v5 §4.1）：运行时状态版本表。
--
-- 语义：每一个「会被多个进程读的快照」在这里占一行。写者在**同一事务**里把
-- version + 1；读侧比对版本决定是否重载（30s 轮询兜底，NOTIFY 只做加速）。
--
-- 为什么不用时间戳：并发写可能落在同一 NOW()，也可能时钟不一致；自增版本
-- 是单调的，且「没变就不重载」可以精确判断。
CREATE TABLE platform_state_version (
    key        TEXT PRIMARY KEY,
    version    BIGINT NOT NULL DEFAULT 0,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- 预置当前的两类快照；缺失时读取端按 0 处理，不会报错。
INSERT INTO platform_state_version (key, version) VALUES
    ('tool_policies', 1),
    ('role_grants', 1);
