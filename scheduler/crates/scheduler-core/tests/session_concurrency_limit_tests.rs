//! 每号并发 session 上限 + 空闲解绑（一期）的 engine 级单测。
//! 复用 `tier_rank_health_tests.rs` 的 harness 写法（boot_pool / acquire / commit /
//! release_ok / reap_expired + ManualClock 推进时间）。

use compact_str::CompactString;
use scheduler_core::{EngineOptions, SchedulerEngine, clock::ManualClock};
use scheduler_proto::*;
use std::sync::Arc;

fn node_cfg(key: &str, id: &str, max_sess: u32) -> BackendNodeConfig {
    BackendNodeConfig {
        node_key: CompactString::from(key),
        node_type: NodeType::ClaudeVm,
        node_id: CompactString::from(id),
        provider: Provider::Anthropic,
        protocol: None,
        owner_id: None,
        plan_tier: None,
        weight_tier_mode: WeightTierMode::Manual,
        weight_tier: 1,
        auto_weight_tier: None,
        sub_weight: 1,
        supported_models: vec![],
        capacity: NodeCapacityConfig {
            max_concurrency: 4,
            max_sessions: max_sess,
            ..Default::default()
        },
        enabled: true,
        temp_unschedulable_until_ms: None,
        temp_unschedulable_reason: None,
        quota_override: None,
        model_allowlist: vec![],
        active_hours_window: None,
        account_session_key: None,
    }
}

fn node_cfg_with_quota(
    key: &str,
    id: &str,
    max_sess: u32,
    quota: NodeQuotaOverride,
) -> BackendNodeConfig {
    let mut n = node_cfg(key, id, max_sess);
    n.quota_override = Some(quota);
    n
}

fn member(key: &str, id: &str) -> PoolMemberConfig {
    PoolMemberConfig {
        node_key: CompactString::from(key),
        node_type: NodeType::ClaudeVm,
        node_id: CompactString::from(id),
        enabled: true,
        member_role: MemberRole::Active,
        weight_tier_override: None,
        sub_weight_override: None,
        prompt_mask_override: None,
        member_order: 1,
    }
}

fn req(req_id: &str, sid: &str) -> AcquireRequest {
    AcquireRequest {
        request_id: CompactString::from(req_id),
        attempt_no: 1,
        controller_epoch: CompactString::const_new("ep1"),
        min_config_version: 1,
        origin_pool_id: CompactString::const_new("p1"),
        jev_downgrade_pool_id: None,
        transient_tried_nodes: vec![],
        is_tool_continuation: false,
        max_wait_ms: None,
        api_key_scope: ApiKeyScope {
            api_key_id: CompactString::const_new("k1"),
            pool_binding_mode: PoolBindingMode::StrictPool,
            default_pool_id: Some(CompactString::const_new("p1")),
            allowed_pool_ids: vec![CompactString::const_new("p1")],
            ..Default::default()
        },
        model: CompactString::const_new("m"),
        model_family: ModelFamily::Claude,
        protocol: CompactString::const_new("anthropic"),
        machine_id: None,
        session_id: CompactString::from(sid),
        legacy_session_id: None,
        session_id_source: None,
        parent_session_id: None,
        is_ephemeral_probe: false,
        no_queue: false,
        is_admin_diagnostic: false,
        pin_node_key: None,
        exclude_nodes: vec![],
        keep_pin_on_model_gate: false,
        model_gated_node_keys: vec![],
        skip_session_gate: false,
        session_affinity_first: true,
        continuing_node_keys: vec![],
        quota_group: None,
        is_large_cold: false,
        estimated_uncached_tokens: None,
        is_fable_model: false,
        model_group: None,
        bypass_model_group_quota: false,
    }
}

fn release_ok(eng: &SchedulerEngine, lid: &str) {
    eng.release(ReleaseRequest {
        lease_id: CompactString::from(lid),
        outcome: ReleaseOutcome::Ok,
        http_status: None,
        error_class: None,
        error_signature: None,
        error_message: None,
        retry_after_sec: None,
        ttft_ms: None,
        tokens_used: None,
        quota_headers: None,
        cooldown_scope: None,
        exit_id: None,
        wording_only_ban: false,
        upstream_reason: None,
        action_url: None,
        html_or_edge_403: false,
        quota_exhausted_confirmed: None,
    });
}

fn commit(eng: &SchedulerEngine, lid: &str) {
    eng.commit(CommitRequest {
        lease_id: CompactString::from(lid),
    });
}

/// 单节点、每号 1 个 session、sticky 开启、queue_wait_ms=0（满座立即返回，不排队）。
fn pool_with(policy: SeatFullPolicy, idle_unbind_seconds: u64) -> PoolConfig {
    PoolConfig {
        id: CompactString::const_new("p1"),
        seat_full_policy: policy,
        session_idle_unbind_seconds: idle_unbind_seconds,
        session_sticky_enabled: true,
        queue_wait_ms: 0,
        members: vec![member("claude_vm:a", "a")],
        ..Default::default()
    }
}

fn boot(clock: Arc<ManualClock>, pool: PoolConfig) -> Arc<SchedulerEngine> {
    // lease_ttl_ms 拉长到远超空闲解绑窗口：这些用例会推进时钟 901s，若用默认 120s
    // 租约 TTL，reap 会先把租约按超时释放（而非测空闲解绑）；生产里 Node 每 30s 心跳续租，
    // 长流式不会触发租约超时。
    boot_with_options(clock, 10_000_000, pool)
}

/// 显式指定 lease_ttl_ms 的 boot：`heartbeat_extends_held_seat_ttl_beyond_commit_when_lease_times_out`
/// 需要租约能先于 held_seat 超时（短 TTL），才能观察「心跳刷新 vs 不刷新」的差异。
fn boot_with_options(
    clock: Arc<ManualClock>,
    lease_ttl_ms: u64,
    pool: PoolConfig,
) -> Arc<SchedulerEngine> {
    let eng = Arc::new(SchedulerEngine::with_clock(
        EngineOptions {
            lease_ttl_ms,
            ..Default::default()
        },
        clock,
    ));
    eng.bootstrap(BootstrapRequest {
        controller_epoch: CompactString::const_new("ep1"),
        role: Role::Leader,
        config_version: Some(1),
        config_snapshot: ConfigSnapshot {
            config_version: 1,
            pools: vec![pool],
            nodes: vec![node_cfg("claude_vm:a", "a", 1)],
            ..Default::default()
        },
        active_sticky_bindings: vec![],
        active_penalties: vec![],
        initial_telemetry: vec![],
        sticky_reset_watermarks: vec![],
        daily_session_creations: vec![],
        credential_health_states: vec![],
    });
    eng
}

/// 占用并释放一个 session，得到一个「空闲占座」（held seat）。
async fn seat_then_idle(eng: &SchedulerEngine, sid: &str) {
    let r = eng.acquire(req("r", sid)).await.unwrap();
    commit(eng, &r.lease_id);
    release_ok(eng, &r.lease_id);
}

/// 多节点 boot：per-VM 覆盖测试需要同一池里有多个 VM。
fn boot_nodes(
    clock: Arc<ManualClock>,
    pool: PoolConfig,
    nodes: Vec<BackendNodeConfig>,
) -> Arc<SchedulerEngine> {
    let eng = Arc::new(SchedulerEngine::with_clock(
        EngineOptions {
            lease_ttl_ms: 10_000_000,
            ..Default::default()
        },
        clock,
    ));
    eng.bootstrap(BootstrapRequest {
        controller_epoch: CompactString::const_new("ep1"),
        role: Role::Leader,
        config_version: Some(1),
        config_snapshot: ConfigSnapshot {
            config_version: 1,
            pools: vec![pool],
            nodes,
            ..Default::default()
        },
        active_sticky_bindings: vec![],
        active_penalties: vec![],
        initial_telemetry: vec![],
        sticky_reset_watermarks: vec![],
        daily_session_creations: vec![],
        credential_health_states: vec![],
    });
    eng
}

#[tokio::test]
async fn strict_hold_does_not_evict_idle_seat_when_full() {
    let clock = Arc::new(ManualClock::new(1_000_000));
    let eng = boot(clock.clone(), pool_with(SeatFullPolicy::StrictHold, 900));

    // s1 占座后释放 → 空闲占座（未满 900s 空闲）。
    seat_then_idle(&eng, "s1").await;

    // strict_hold：不踢空闲占座，新 session 拿不到号（queue_wait_ms=0 → 立即失败）。
    let r2 = eng.acquire(req("r2", "s2")).await;
    assert!(
        r2.is_err(),
        "strict_hold 满座时不得挤出空闲占座，应失败/排队"
    );
}

#[tokio::test]
async fn lru_evict_keeps_original_behavior_evicting_oldest_idle_seat() {
    let clock = Arc::new(ManualClock::new(1_000_000));
    let eng = boot(clock.clone(), pool_with(SeatFullPolicy::LruEvict, 900));

    seat_then_idle(&eng, "s1").await;

    // lru_evict：挤出最老空闲占座，新 session 成功。
    let r2 = eng.acquire(req("r2", "s2")).await;
    assert!(r2.is_ok(), "lru_evict 应挤出空闲占座让新 session 进来");
    assert_eq!(r2.unwrap().selected_node.node_key, "claude_vm:a");
}

#[tokio::test]
async fn idle_unbind_releases_held_seat_and_sticky_then_wakes_new_session() {
    let clock = Arc::new(ManualClock::new(1_000_000));
    let eng = boot(clock.clone(), pool_with(SeatFullPolicy::StrictHold, 900));

    seat_then_idle(&eng, "s1").await;

    // 空闲未满 900s：strict_hold 下新 session 仍拿不到号。
    assert!(eng.acquire(req("r2", "s2")).await.is_err());

    // 推进超过空闲解绑阈值（900s + 1s），reap 清理 held_seat + sticky。
    clock.advance_ms(901_000);
    eng.reap_expired();

    // 解绑后新 session 能占用释放的席位。
    let r3 = eng.acquire(req("r3", "s3")).await;
    assert!(r3.is_ok(), "空闲解绑后新 session 应能占用席位");
    assert_eq!(r3.unwrap().selected_node.node_key, "claude_vm:a");
}

#[tokio::test]
async fn active_session_is_not_unbound_during_long_stream() {
    let clock = Arc::new(ManualClock::new(1_000_000));
    let eng = boot(clock.clone(), pool_with(SeatFullPolicy::StrictHold, 900));

    // s1 处于 active（未 release，模拟长流式/长思考进行中）。
    let r1 = eng.acquire(req("r1", "s1")).await.unwrap();
    commit(&eng, &r1.lease_id);

    // 推进超过空闲解绑阈值，reap 不得解绑 active 会话。
    clock.advance_ms(901_000);
    eng.reap_expired();

    // s1 仍占席（active），strict_hold 下 s2 拿不到号。
    assert!(
        eng.acquire(req("r2", "s2")).await.is_err(),
        "active 会话不得被空闲解绑"
    );

    release_ok(&eng, &r1.lease_id);
}

#[tokio::test]
async fn heartbeat_extends_held_seat_ttl_beyond_commit_when_lease_times_out() {
    // 这条才真正能区分「心跳刷新 held_seat」与「不刷新」：
    // 长流式心跳中断 → 租约按超时释放（Timeout 路径不重写 held_seat），
    // held_seat 剩余 TTL 应「从最后一次心跳起算」而非「从 commit 起算」。
    let clock = Arc::new(ManualClock::new(1_000_000));
    let eng = boot_with_options(
        clock.clone(),
        30_000,
        pool_with(SeatFullPolicy::StrictHold, 900),
    );

    // s1 进入长流式：acquire + commit，commit 写 held_seat（held_until = commit + 900s = 1_900_000）。
    let r1 = eng.acquire(req("r1", "s1")).await.unwrap();
    commit(&eng, &r1.lease_id);

    // 模拟生产 30s 心跳续租 + 刷新 held_seat：推进 600s（20 × 30s）。
    // 有刷新时 held_until 更新为 1_600_000 + 900_000 = 2_500_000；无刷新时仍为 1_900_000。
    for _ in 0..20 {
        clock.advance_ms(30_000);
        eng.heartbeat(HeartbeatRequest {
            controller_epoch: CompactString::const_new("ep1"),
            lease_ids: vec![r1.lease_id.clone()],
        });
    }

    // 心跳中断，推进 60s 让租约（TTL 30s）超时，reap 以 Timeout 释放：active_sessions 移除 s1，
    // 但 held_seat 不被重写，保留「最后一次心跳」或「commit」写下的 TTL。
    clock.advance_ms(60_000);
    eng.reap_expired();

    // 推进到 2_000_000：介于「commit 起算到期点(1_900_000)」与「最后心跳起算到期点(2_500_000)」之间。
    clock.advance_ms(340_000);
    eng.reap_expired();

    // 有心跳刷新：held_seat 仍有效（2_500_000 > 2_000_000）→ strict_hold 满座，s2 拿不到号。
    assert!(
        eng.acquire(req("r2", "s2")).await.is_err(),
        "心跳刷新 held_seat 后，租约超时释放仍应从最后一次心跳起算空闲窗口，s2 不得进入"
    );
}

#[tokio::test]
async fn seat_full_policy_node_override_strict_hold_only_on_that_node() {
    let clock = Arc::new(ManualClock::new(1_000_000));

    // 池级 lru_evict；节点 a 覆盖为 strict_hold，节点 b 继承池级 lru_evict。
    let pool = PoolConfig {
        id: CompactString::const_new("p1"),
        seat_full_policy: SeatFullPolicy::LruEvict,
        session_idle_unbind_seconds: 900,
        session_sticky_enabled: true,
        queue_wait_ms: 0,
        members: vec![member("claude_vm:a", "a"), member("claude_vm:b", "b")],
        ..Default::default()
    };
    let nodes = vec![
        node_cfg_with_quota(
            "claude_vm:a",
            "a",
            1,
            NodeQuotaOverride {
                seat_full_policy: Some(SeatFullPolicy::StrictHold),
                ..Default::default()
            },
        ),
        node_cfg("claude_vm:b", "b", 1),
    ];
    let eng = boot_nodes(clock.clone(), pool, nodes);

    // 两个节点各占一个席位后释放 → 都是空闲占座。
    let r1 = eng.acquire(req("r1", "s1")).await.unwrap();
    commit(&eng, &r1.lease_id);
    release_ok(&eng, &r1.lease_id);
    let r2 = eng.acquire(req("r2", "s2")).await.unwrap();
    commit(&eng, &r2.lease_id);
    release_ok(&eng, &r2.lease_id);

    // 新 session：池级 lru_evict 会挤空闲占座；但 a 被 strict_hold 覆盖不挤，
    // 只能落在 lru_evict 的 b。
    let r3 = eng.acquire(req("r3", "s3")).await;
    assert!(
        r3.is_ok(),
        "lru_evict 节点应挤出一个空闲占座让新 session 进来"
    );
    assert_eq!(
        r3.unwrap().selected_node.node_key,
        "claude_vm:b",
        "strict_hold 覆盖的节点 a 不得被挤出，新 session 应落在 lru_evict 的节点 b"
    );
}

#[tokio::test]
async fn seat_full_policy_node_override_lru_evict_under_pool_strict_hold() {
    let clock = Arc::new(ManualClock::new(1_000_000));

    // 池级 strict_hold；节点 a 覆盖为 lru_evict（放松），节点 b 继承 strict_hold。
    let pool = PoolConfig {
        id: CompactString::const_new("p1"),
        seat_full_policy: SeatFullPolicy::StrictHold,
        session_idle_unbind_seconds: 900,
        session_sticky_enabled: true,
        queue_wait_ms: 0,
        members: vec![member("claude_vm:a", "a"), member("claude_vm:b", "b")],
        ..Default::default()
    };
    let nodes = vec![
        node_cfg_with_quota(
            "claude_vm:a",
            "a",
            1,
            NodeQuotaOverride {
                seat_full_policy: Some(SeatFullPolicy::LruEvict),
                ..Default::default()
            },
        ),
        node_cfg("claude_vm:b", "b", 1),
    ];
    let eng = boot_nodes(clock.clone(), pool, nodes);

    // 两个节点各占一个席位后释放 → 都是空闲占座。
    let r1 = eng.acquire(req("r1", "s1")).await.unwrap();
    commit(&eng, &r1.lease_id);
    release_ok(&eng, &r1.lease_id);
    let r2 = eng.acquire(req("r2", "s2")).await.unwrap();
    commit(&eng, &r2.lease_id);
    release_ok(&eng, &r2.lease_id);

    // 新 session：池级 strict_hold 跳过 Pass 2，但节点 a 被 lru_evict 覆盖可被挤出；
    // 继承 strict_hold 的 b 不得被挤出。
    let r3 = eng.acquire(req("r3", "s3")).await;
    assert!(
        r3.is_ok(),
        "lru_evict 覆盖的节点 a 应被挤出让新 session 进来"
    );
    assert_eq!(
        r3.unwrap().selected_node.node_key,
        "claude_vm:a",
        "池级 strict_hold 下，lru_evict 覆盖的 a 应可被挤出，strict_hold 的 b 不得被挤出"
    );
}

#[tokio::test]
async fn idle_unbind_node_override_takes_effect() {
    let clock = Arc::new(ManualClock::new(1_000_000));

    // 池级 session_idle_unbind_seconds=0（旧行为：unbound_idle_first_window=3600s），
    // 节点 a 覆盖为 900s；strict_hold 下空闲占座拦住新 session。
    let pool = PoolConfig {
        id: CompactString::const_new("p1"),
        seat_full_policy: SeatFullPolicy::StrictHold,
        session_idle_unbind_seconds: 0,
        session_sticky_enabled: true,
        queue_wait_ms: 0,
        members: vec![member("claude_vm:a", "a")],
        ..Default::default()
    };
    let nodes = vec![node_cfg_with_quota(
        "claude_vm:a",
        "a",
        1,
        NodeQuotaOverride {
            session_idle_unbind_seconds: Some(900),
            ..Default::default()
        },
    )];
    let eng = boot_nodes(clock.clone(), pool, nodes);

    let r1 = eng.acquire(req("r1", "s1")).await.unwrap();
    commit(&eng, &r1.lease_id);
    release_ok(&eng, &r1.lease_id);

    // 推进 901s（超过节点覆盖 900s，但远小于池旧窗口 3600s）→ reap 释放 held_seat。
    clock.advance_ms(901_000);
    eng.reap_expired();

    // 若走池旧窗口(3600s)此时仍占座；节点覆盖 900s 已到期，新 session 可进。
    assert!(
        eng.acquire(req("r2", "s2")).await.is_ok(),
        "节点覆盖 900s 到期后应释放席位（而非池旧窗口 3600s）"
    );
}

#[tokio::test]
async fn reproduce_lru_evict_admits_ten_sequential_sessions() {
    let clock = Arc::new(ManualClock::new(1_000_000));
    // 复现线上 pool_497c652b 的配置：seat_full_policy=lru_evict（迁移 031 默认）、
    // session_idle_unbind_seconds=0、unbound_idle_first_window_seconds=3600、max_sessions=2。
    let pool = PoolConfig {
        id: CompactString::const_new("p1"),
        seat_full_policy: SeatFullPolicy::LruEvict,
        session_idle_unbind_seconds: 0,
        unbound_idle_first_window_seconds: 3600,
        session_sticky_enabled: true,
        queue_wait_ms: 0,
        members: vec![member("claude_vm:a", "a")],
        ..Default::default()
    };
    let eng = boot_nodes(clock.clone(), pool, vec![node_cfg("claude_vm:a", "a", 2)]);

    let mut admitted = 0;
    for i in 1..=10 {
        let r = eng.acquire(req(&format!("r{i}"), &format!("s{i}"))).await;
        if let Ok(lease) = r {
            commit(&eng, &lease.lease_id);
            release_ok(&eng, &lease.lease_id);
            admitted += 1;
        }
    }
    // lru_evict：每个新 session 都挤出最老空闲占座，10 个全进（不会只停在 2）。
    assert_eq!(
        admitted, 10,
        "lru_evict 下 max_sessions=2 挡不住顺序新 session，10 个应全部被放行（挤出空闲占座）"
    );
}

#[tokio::test]
async fn strict_hold_blocks_sequential_sessions_beyond_capacity() {
    let clock = Arc::new(ManualClock::new(1_000_000));
    let pool = PoolConfig {
        id: CompactString::const_new("p1"),
        seat_full_policy: SeatFullPolicy::StrictHold,
        session_idle_unbind_seconds: 0,
        unbound_idle_first_window_seconds: 3600,
        session_sticky_enabled: true,
        queue_wait_ms: 0,
        members: vec![member("claude_vm:a", "a")],
        ..Default::default()
    };
    let eng = boot_nodes(clock.clone(), pool, vec![node_cfg("claude_vm:a", "a", 2)]);

    let mut admitted = 0;
    for i in 1..=10 {
        let r = eng.acquire(req(&format!("r{i}"), &format!("s{i}"))).await;
        if let Ok(lease) = r {
            commit(&eng, &lease.lease_id);
            release_ok(&eng, &lease.lease_id);
            admitted += 1;
        }
    }
    // strict_hold：空闲占座不挤，只放行前 2 个。
    assert_eq!(
        admitted, 2,
        "strict_hold 下只有 2 个 session 应被放行，其余被空闲占座挡住"
    );
}
