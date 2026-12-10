-- 031_session_concurrency_limit.sql
-- 每号并发 session 上限 + 空闲解绑（一期）。
-- 两列均为常量默认值、NOT NULL 带默认值，不重写表；存量行保持原行为。
ALTER TABLE scheduler_pools
  ADD COLUMN IF NOT EXISTS session_idle_unbind_seconds INTEGER NOT NULL DEFAULT 0;
ALTER TABLE scheduler_pools
  ADD COLUMN IF NOT EXISTS seat_full_policy TEXT NOT NULL DEFAULT 'lru_evict';
