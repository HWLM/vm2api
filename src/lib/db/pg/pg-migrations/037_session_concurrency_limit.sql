-- 037_session_concurrency_limit.sql
-- 每号并发 session 上限 + 空闲解绑（一期）。
-- 由 031 重号而来：上游已占用 031_scheduler_pool_allowed_models，此后上游又新增 035_credential_lifecycle_last_health，此后上游新增 036_api_keys_device_id_trust，本迁移再次重排为 037。
-- 两列均为常量默认值、NOT NULL 带默认值，不重写表；存量行保持原行为。
ALTER TABLE scheduler_pools
  ADD COLUMN IF NOT EXISTS session_idle_unbind_seconds INTEGER NOT NULL DEFAULT 0;
ALTER TABLE scheduler_pools
  ADD COLUMN IF NOT EXISTS seat_full_policy TEXT NOT NULL DEFAULT 'lru_evict';
