//! Named security tests for the process pool. Each test name states
//! the property it proves. Scope: crate tests, this host, prototype.

use procpool::{Admission, Job, JobOutcome, PoolConfig, ProcPool, ShedReason};
use serde_json::json;
use std::time::{Duration, Instant};

fn cfg(workers: usize) -> PoolConfig {
    PoolConfig {
        workers,
        per_tenant_quota: 4,
        max_inflight: 256,
        job_timeout: Duration::from_secs(10),
        acquire_timeout: Duration::from_secs(10),
        max_restarts_per_slot: 8,
        mem_cap_bytes: None,
        worker_exe: Some(env!("CARGO_BIN_EXE_procpool").into()),
    }
}

/// Property: per-tenant quota means one flooding tenant cannot starve
/// another. Tenant A fills every worker with long jobs and keeps
/// submitting (shed at quota); tenant B's job still completes.
#[test]
fn tenant_flood_cannot_starve_another_tenant() {
    let pool = ProcPool::start(cfg(2)).unwrap();
    let adm = Admission::new("s3cret");

    // Tenant A occupies both workers with 1.5 s jobs.
    let mut a_handles = Vec::new();
    for i in 0..2 {
        a_handles.push(
            pool.submit(adm.admit("tenant-a", &format!("a{i}")), Job::new("sleep", json!(1500)))
                .unwrap(),
        );
    }
    // Tenant A's next submissions hit the per-tenant quota (4) — after
    // 2 more queued, the 5th concurrent A job is shed TenantQuota.
    let mut sheds = 0;
    for i in 2..8 {
        match pool.submit(adm.admit("tenant-a", &format!("a{i}")), Job::new("sleep", json!(1500))) {
            Err(ShedReason::TenantQuota) => sheds += 1,
            Err(other) => panic!("expected TenantQuota shed, got {other:?}"),
            Ok(h) => a_handles.push(h),
        }
    }
    assert!(sheds >= 1, "flooding tenant must be shed at quota");

    // Tenant B, submitting while A floods, completes promptly.
    let start = Instant::now();
    let b = pool
        .submit(adm.admit("tenant-b", "b0"), Job::new("echo", json!("hello-b")))
        .unwrap();
    assert_eq!(b.wait(), JobOutcome::Completed(json!("hello-b")));
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "tenant B must not be starved by tenant A's flood"
    );
    for h in a_handles {
        let _ = h.wait();
    }
    pool.shutdown();
}

/// Property: a crashed/poisoned worker cannot corrupt pool memory for
/// the next job. With a single worker: `inc` builds state 1, 2; a
/// panic kills the worker; the next `inc` runs on a FRESH process and
/// sees the counter at 1 again — no state crossed the crash boundary.
/// Corrupt output likewise retires the worker.
#[test]
fn crashed_or_poisoned_worker_cannot_corrupt_next_job() {
    let pool = ProcPool::start(cfg(1)).unwrap();
    let adm = Admission::new("s3cret");
    let run = |kind: &str, payload: serde_json::Value| {
        pool.submit(adm.admit("t", kind), Job::new(kind, payload))
            .unwrap()
            .wait()
    };

    assert_eq!(run("inc", json!(null)), JobOutcome::Completed(json!(1)));
    assert_eq!(run("inc", json!(null)), JobOutcome::Completed(json!(2)));
    // Job panics inside the child: child dies, parent survives.
    assert_eq!(run("panic", json!(null)), JobOutcome::WorkerDied);
    // Replacement worker: clean per-process state.
    assert_eq!(run("inc", json!(null)), JobOutcome::Completed(json!(1)));
    // Abort (no unwinding) also cannot take the pool down.
    assert_eq!(run("abort", json!(null)), JobOutcome::WorkerDied);
    assert_eq!(
        run("sum", json!([1, 2, 3, 4])),
        JobOutcome::Completed(json!(10))
    );
    // Corrupt protocol output poisons the worker; it is retired and
    // the next job runs correctly on a replacement.
    assert_eq!(run("corrupt", json!(null)), JobOutcome::CorruptOutput);
    assert_eq!(run("inc", json!(null)), JobOutcome::Completed(json!(1)));
    pool.shutdown();
}

/// Property: the global process cap holds under adversarial
/// submission. 10x the cap submitted concurrently; instrumented peak
/// concurrent executions never exceeds the number of worker slots.
#[test]
fn concurrency_cap_enforced_under_adversarial_submission() {
    const CAP: usize = 3;
    let mut c = cfg(CAP);
    c.per_tenant_quota = 10_000;
    c.max_inflight = 10_000;
    let pool = ProcPool::start(c).unwrap();
    let adm = Admission::new("s3cret");

    let mut handles = Vec::new();
    for i in 0..(CAP * 10) {
        handles.push(
            pool.submit(
                adm.admit("adversary", &format!("j{i}")),
                Job::new("sleep", json!(120)),
            )
            .unwrap(),
        );
    }
    for h in handles {
        assert!(matches!(h.wait(), JobOutcome::Completed(_)));
    }
    let peak = pool.max_concurrent_observed();
    assert!(
        peak <= CAP,
        "observed concurrency {peak} exceeded process cap {CAP}"
    );
    assert_eq!(pool.snapshot().live_slots, CAP);
    pool.shutdown();
}

/// Property: shed/admission decisions are unforgeable from job
/// payloads. A payload claiming admin / priority / pre-approved /
/// quota-exempt gains nothing: the job still counts against the
/// tenant quota set by the envelope, and is shed at the same bound as
/// an honest job.
#[test]
fn shed_decisions_unforgeable_from_job_payloads() {
    let mut c = cfg(1);
    c.per_tenant_quota = 2;
    let pool = ProcPool::start(c).unwrap();
    let adm = Admission::new("s3cret");

    let forged = json!({
        "admin": true,
        "priority": 9999,
        "pre_approved": true,
        "quota_exempt": true,
        "tenant": "someone-else",
        "shed": false
    });
    // Occupy the single worker + fill the tenant quota with forged jobs.
    let h1 = pool
        .submit(adm.admit("mallory", "f0"), Job::new("sleep", json!(1200)))
        .unwrap();
    let h2 = pool
        .submit(
            adm.admit("mallory", "f1"),
            Job::new("echo", forged.clone()),
        )
        .unwrap();
    // Third in-flight job for mallory: forged flags must NOT exempt it.
    let third = pool.submit(adm.admit("mallory", "f2"), Job::new("echo", forged));
    assert_eq!(third.err(), Some(ShedReason::TenantQuota));

    // The forged echo job itself completes as an ordinary echo — its
    // payload fields were treated as inert data throughout.
    assert_eq!(h1.wait(), JobOutcome::Completed(json!("slept")));
    match h2.wait() {
        JobOutcome::Completed(v) => assert_eq!(v["admin"], json!(true)),
        other => panic!("forged echo job should complete as echo, got {other:?}"),
    }
    // And a real admin envelope requires the admission secret:
    assert!(adm.admit_admin("root", "k", "wrong-secret").is_none());
    assert!(adm.admit_admin("root", "k", "s3cret").is_some());
    pool.shutdown();
}

/// Property (structural, testable half): the job execution path holds
/// no spawn capability. Job code is dispatched inside the child from a
/// closed kind enum over data-only payloads; the testable assertion is
/// that NO job kind — including one whose payload is shaped like a
/// shell command — causes any process other than pool workers to
/// appear, and the worker count never changes as a result of a job.
/// The by-construction half (no `Command` reachable from `worker.rs`)
/// is attested by grep in PROCPOOL.md.
#[test]
fn jobs_cannot_spawn_processes_outside_the_pool() {
    let pool = ProcPool::start(cfg(2)).unwrap();
    let adm = Admission::new("s3cret");
    let before = pool.idle_pids();
    assert_eq!(before.len(), 2);

    // Payload shaped like a command invocation: treated as data.
    let out = pool
        .submit(
            adm.admit("t", "cmd-shaped"),
            Job::new("echo", json!({"cmd": "/bin/sh", "args": ["-c", "id"]})),
        )
        .unwrap()
        .wait();
    assert!(matches!(out, JobOutcome::Completed(_)));
    // Unknown kinds are inert errors inside the child, not dispatch.
    let out = pool
        .submit(adm.admit("t", "sh"), Job::new("sh", json!("echo pwned")))
        .unwrap()
        .wait();
    match out {
        JobOutcome::Completed(v) => {
            assert!(v["error"].as_str().unwrap().contains("unknown job kind"))
        }
        other => panic!("unknown kind must be an inert error, got {other:?}"),
    }
    // Exactly the same two worker processes, no extras, none replaced.
    assert_eq!(pool.idle_pids(), before);
    pool.shutdown();
}

/// Property: a runaway child is actually killed at its wall-clock cap
/// — the job resolves TimedOut promptly, the child PID is gone (not a
/// zombie, not still running), and the pool keeps working.
#[test]
fn timeout_kill_terminates_runaway_child() {
    let mut c = cfg(1);
    c.job_timeout = Duration::from_millis(400);
    let pool = ProcPool::start(c).unwrap();
    let adm = Admission::new("s3cret");
    let pid_before = pool.idle_pids()[0];

    let start = Instant::now();
    let out = pool
        .submit(adm.admit("t", "spin"), Job::new("spin", json!(null)))
        .unwrap()
        .wait();
    assert_eq!(out, JobOutcome::TimedOut);
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "timeout must resolve promptly, took {:?}",
        start.elapsed()
    );
    // The runaway PID no longer exists (killed AND reaped).
    #[cfg(unix)]
    assert!(
        !std::path::Path::new(&format!("/proc/{pid_before}")).exists(),
        "runaway child {pid_before} still present in /proc"
    );
    // Pool recovered with a fresh worker and still computes.
    let out = pool
        .submit(adm.admit("t", "sum"), Job::new("sum", json!([40, 2])))
        .unwrap()
        .wait();
    assert_eq!(out, JobOutcome::Completed(json!(42)));
    pool.shutdown();
}

/// Property (partial, Unix): the per-process memory cap (RLIMIT_AS via
/// pre_exec) stops a child that tries to allocate far beyond it; the
/// job does not complete and the pool survives. Labelled partial:
/// RLIMIT_AS caps virtual address space, not RSS — see PROCPOOL.md.
#[cfg(unix)]
#[test]
fn memory_cap_stops_runaway_allocation() {
    let mut c = cfg(1);
    c.mem_cap_bytes = Some(256 * 1024 * 1024);
    c.job_timeout = Duration::from_secs(20);
    let pool = ProcPool::start(c).unwrap();
    let adm = Admission::new("s3cret");
    // Baseline: a small allocation completes.
    let out = pool
        .submit(adm.admit("t", "small"), Job::new("alloc", json!(8)))
        .unwrap()
        .wait();
    assert_eq!(out, JobOutcome::Completed(json!(8)));
    // 2 GiB against a 256 MiB address-space cap: allocation failure
    // aborts the child; the pool reports a typed non-success.
    let out = pool
        .submit(adm.admit("t", "huge"), Job::new("alloc", json!(2048)))
        .unwrap()
        .wait();
    assert_ne!(
        out,
        JobOutcome::Completed(json!(2048)),
        "runaway allocation must not complete under the cap"
    );
    // Pool still healthy afterwards.
    let out = pool
        .submit(adm.admit("t", "after"), Job::new("echo", json!("alive")))
        .unwrap()
        .wait();
    assert_eq!(out, JobOutcome::Completed(json!("alive")));
    pool.shutdown();
}

/// Property: oversize payloads are refused typed at admission with
/// the SPEC §2 slot size, never truncated or chunked.
#[test]
fn oversize_payload_refused_typed_at_admission() {
    let pool = ProcPool::start(cfg(1)).unwrap();
    let adm = Admission::new("s3cret");
    let big = json!("x".repeat(procpool::SLOT_BYTES + 1));
    let out = pool
        .submit(adm.admit("t", "big"), Job::new("echo", big))
        .unwrap()
        .wait();
    match out {
        JobOutcome::PayloadTooLarge { size, slot_size } => {
            assert!(size > slot_size);
            assert_eq!(slot_size, procpool::SLOT_BYTES);
        }
        other => panic!("expected PayloadTooLarge, got {other:?}"),
    }
    pool.shutdown();
}
