//! procpool — a fixed-size pool of worker *processes* implementing the
//! process-pool half of the pack's explicit concurrency model
//! (`../CONCURRENCY-MODEL.md`).
//!
//! Design centre (Leo's formulation): a bounded memory pool AND a
//! bounded process pool together give process management with an
//! explicit concurrency model. This crate is the process pool; the
//! memory-pool alignment is the payload bound — one inline payload may
//! not exceed the SPEC §2 slot size (64 KiB), larger artefacts travel
//! by reference, refused typed at admission.
//!
//! Invariants enforced here, by construction:
//! * Processes are spawned ONLY inside this module (`spawn_worker`).
//!   Job code runs in the child (`worker.rs`) and has no spawn API.
//! * At most `workers` children exist at any moment (slot accounting in
//!   `accounting.rs`, loom-modelled).
//! * A worker that dies mid-job, times out, or emits corrupt output is
//!   killed, reaped, and replaced (subject to a per-slot restart cap
//!   with backoff). Its memory is never reused: the replacement is a
//!   fresh process.
//! * Admission/shed decisions derive ONLY from the `Envelope`, which
//!   only `Admission` can construct. Job payloads are opaque data.

pub mod accounting;
pub mod worker;

use accounting::{Accounting, Bounds, Shed};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub use accounting::Snapshot;
pub use accounting::Shed as ShedReason;

/// SPEC §2 spec default: slot size 64 KiB. Inline payloads larger than
/// one slot are refused at admission (`PayloadTooLarge`), never
/// truncated or chunked silently.
pub const SLOT_BYTES: usize = 64 * 1024;

/// SPEC §3 recovered lane queue bound (256 per lane).
pub const LANE_QUEUE_BOUND: usize = 256;

/// SPEC §3 recovered wall-clock cap for scan-class jobs (60 s).
pub const DEFAULT_JOB_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct PoolConfig {
    /// Global process cap: number of worker processes. [extension of
    /// SPEC: the spec fixes per-lane worker concurrency as config; the
    /// process-pool default of 4 is a spec default set by Lane D.]
    pub workers: usize,
    /// Per-tenant in-flight quota. [Lane D spec default: 64.]
    pub per_tenant_quota: usize,
    /// Global in-flight bound. SPEC §3 recovered default: 256.
    pub max_inflight: usize,
    /// Per-job wall-clock cap; expiry kills the child. SPEC §3.
    pub job_timeout: Duration,
    /// Bounded wait for a free worker slot before a typed shed.
    pub acquire_timeout: Duration,
    /// Per-slot restart cap before the slot is retired.
    pub max_restarts_per_slot: u32,
    /// Per-process address-space cap (RLIMIT_AS) applied in the child
    /// via `pre_exec` on Unix. `None` disables. Partial coverage —
    /// see PROCPOOL.md "Honest limits".
    pub mem_cap_bytes: Option<u64>,
    /// Path to the worker executable (must dispatch `__worker` to
    /// `worker::run_worker`). `None` = this process's own executable,
    /// correct when the driver binary embeds the worker subcommand.
    /// Tests/examples pass `env!("CARGO_BIN_EXE_procpool")`.
    pub worker_exe: Option<std::path::PathBuf>,
}

impl Default for PoolConfig {
    fn default() -> Self {
        PoolConfig {
            workers: 4,
            per_tenant_quota: 64,
            max_inflight: LANE_QUEUE_BOUND,
            job_timeout: DEFAULT_JOB_TIMEOUT,
            acquire_timeout: Duration::from_secs(5),
            max_restarts_per_slot: 3,
            mem_cap_bytes: None,
            worker_exe: None,
        }
    }
}

/// Authenticated job envelope. Fields are private; only `Admission`
/// can construct one. Scheduling, quota and shed decisions read ONLY
/// this struct — never the job payload.
#[derive(Debug, Clone)]
pub struct Envelope {
    tenant: String,
    idempotency_key: String,
    admin: bool,
}

impl Envelope {
    pub fn tenant(&self) -> &str {
        &self.tenant
    }
    pub fn idempotency_key(&self) -> &str {
        &self.idempotency_key
    }
    pub fn is_admin(&self) -> bool {
        self.admin
    }
}

/// The admission layer: the only constructor of `Envelope`s. In the
/// full design this is where tenant authentication lands; in this
/// prototype an admin envelope requires presenting the admission
/// secret the pool operator configured — demonstrating that privilege
/// comes from the admission layer, not from anything a job payload
/// can claim.
pub struct Admission {
    admin_secret: String,
}

impl Admission {
    pub fn new(admin_secret: impl Into<String>) -> Self {
        Admission {
            admin_secret: admin_secret.into(),
        }
    }

    /// Ordinary tenant envelope. Priority 0, not admin, quota-bound.
    pub fn admit(&self, tenant: &str, idempotency_key: &str) -> Envelope {
        Envelope {
            tenant: tenant.to_string(),
            idempotency_key: idempotency_key.to_string(),
            admin: false,
        }
    }

    /// Admin envelope (per-tenant-quota exempt; never exempt from the
    /// global bound or the process cap). Requires the admission secret.
    pub fn admit_admin(
        &self,
        tenant: &str,
        idempotency_key: &str,
        presented_secret: &str,
    ) -> Option<Envelope> {
        if presented_secret == self.admin_secret {
            Some(Envelope {
                tenant: tenant.to_string(),
                idempotency_key: idempotency_key.to_string(),
                admin: true,
            })
        } else {
            None
        }
    }
}

/// A job: a closed kind tag plus an opaque payload. The payload is
/// data; any `admin`/`priority`/`pre_approved`-style fields inside it
/// are inert — nothing in the pool or the worker reads them.
#[derive(Debug, Clone)]
pub struct Job {
    pub kind: String,
    pub payload: Value,
}

impl Job {
    pub fn new(kind: &str, payload: Value) -> Self {
        Job {
            kind: kind.to_string(),
            payload,
        }
    }
}

/// Terminal outcome of one job. Every failure is typed (SPEC §0.5).
#[derive(Debug, Clone, PartialEq)]
pub enum JobOutcome {
    Completed(Value),
    /// Bounded slot wait expired.
    Shed(Shed),
    /// Job exceeded its wall-clock cap; the child was killed + reaped.
    TimedOut,
    /// Child died mid-job (panic / abort / kill). Pool unaffected.
    WorkerDied,
    /// Child emitted non-protocol output; worker retired as poisoned.
    CorruptOutput,
    /// Serialised payload exceeded the SPEC §2 slot size.
    PayloadTooLarge { size: usize, slot_size: usize },
}

struct WorkerProc {
    slot: u32,
    child: Child,
    stdin: BufWriter<ChildStdin>,
    lines: Receiver<String>,
    next_id: u64,
}

enum RunResult {
    Done(Value),
    Died,
    TimedOut,
    Corrupt,
}

impl WorkerProc {
    fn run(&mut self, job: &Job, timeout: Duration) -> RunResult {
        self.next_id += 1;
        let id = self.next_id;
        let req = json!({"id": id, "kind": job.kind, "payload": job.payload});
        if writeln!(self.stdin, "{req}").is_err() || self.stdin.flush().is_err() {
            return RunResult::Died;
        }
        match self.lines.recv_timeout(timeout) {
            Ok(line) => match serde_json::from_str::<Value>(&line) {
                Ok(v) if v.get("id").and_then(Value::as_u64) == Some(id) => {
                    RunResult::Done(v.get("result").cloned().unwrap_or(Value::Null))
                }
                // Wrong id or non-JSON: poisoned worker.
                _ => RunResult::Corrupt,
            },
            Err(RecvTimeoutError::Timeout) => RunResult::TimedOut,
            Err(RecvTimeoutError::Disconnected) => RunResult::Died,
        }
    }

    /// Kill and reap. After this returns the child is not running and
    /// not a zombie.
    fn kill_reap(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }
}

/// The ONLY process-spawn site in the crate. `grep` attestation for the
/// no-spawn-outside-pool property lives in PROCPOOL.md.
fn spawn_worker(
    slot: u32,
    mem_cap_bytes: Option<u64>,
    worker_exe: &Option<std::path::PathBuf>,
) -> std::io::Result<WorkerProc> {
    let exe = match worker_exe {
        Some(p) => p.clone(),
        None => std::env::current_exe()?,
    };
    let mut cmd = Command::new(exe);
    cmd.arg("__worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    if let Some(cap) = mem_cap_bytes {
        use std::os::unix::process::CommandExt;
        // The single contained unsafe in the crate: setrlimit inside
        // pre_exec, i.e. in the child after fork, before exec. Sets
        // RLIMIT_AS only; touches no parent state.
        unsafe {
            cmd.pre_exec(move || {
                let rl = libc::rlimit {
                    rlim_cur: cap,
                    rlim_max: cap,
                };
                if libc::setrlimit(libc::RLIMIT_AS, &rl) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut child = cmd.spawn()?;
    let stdin = BufWriter::new(child.stdin.take().expect("piped stdin"));
    let stdout: ChildStdout = child.stdout.take().expect("piped stdout");
    let (tx, rx) = channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            match line {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        // EOF: channel closes, parent observes Disconnected => Died.
    });
    // Readiness handshake with a bounded wait.
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(line) if line.contains("\"ready\"") => Ok(WorkerProc {
            slot,
            child,
            stdin,
            lines: rx,
            next_id: 0,
        }),
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "worker failed readiness handshake",
            ))
        }
    }
}

struct PoolInner {
    cfg: PoolConfig,
    accounting: Accounting,
    idle: Mutex<Vec<WorkerProc>>,
    idle_cv: Condvar,
    active_jobs: AtomicUsize,
    max_active_jobs: AtomicUsize,
    closed: Mutex<bool>,
}

/// Handle to a running pool. Clone is cheap (Arc).
#[derive(Clone)]
pub struct ProcPool {
    inner: Arc<PoolInner>,
}

/// A submitted job running on its own execution thread. `wait`
/// consumes the handle and returns the typed outcome.
pub struct JobHandle {
    rx: Receiver<JobOutcome>,
}

impl JobHandle {
    pub fn wait(self) -> JobOutcome {
        self.rx
            .recv()
            .unwrap_or(JobOutcome::Shed(Shed::LaneClosed))
    }
}

impl ProcPool {
    pub fn start(cfg: PoolConfig) -> std::io::Result<ProcPool> {
        let accounting = Accounting::new(Bounds {
            slots: cfg.workers,
            per_tenant_quota: cfg.per_tenant_quota,
            max_inflight: cfg.max_inflight,
            max_restarts_per_slot: cfg.max_restarts_per_slot,
        });
        let mut idle = Vec::with_capacity(cfg.workers);
        for slot in 0..cfg.workers {
            idle.push(spawn_worker(slot as u32, cfg.mem_cap_bytes, &cfg.worker_exe)?);
        }
        Ok(ProcPool {
            inner: Arc::new(PoolInner {
                cfg,
                accounting,
                idle: Mutex::new(idle),
                idle_cv: Condvar::new(),
                active_jobs: AtomicUsize::new(0),
                max_active_jobs: AtomicUsize::new(0),
                closed: Mutex::new(false),
            }),
        })
    }

    /// Admit and dispatch a job. Synchronous typed sheds are returned
    /// as `Err(Shed)`; everything else is reported via the handle.
    pub fn submit(&self, env: Envelope, job: Job) -> Result<JobHandle, Shed> {
        if *self.inner.closed.lock().unwrap() {
            return Err(Shed::LaneClosed);
        }
        // Payload bound (SPEC §2): enforced at admission, before any
        // queueing, from the serialised size — a payload field claiming
        // a smaller size is never consulted.
        let size = serde_json::to_vec(&job.payload).map(|v| v.len()).unwrap_or(0);
        if size > SLOT_BYTES {
            // Delivered via handle-shaped error path: use a channel
            // pre-loaded with the typed outcome.
            let (tx, rx) = channel();
            let _ = tx.send(JobOutcome::PayloadTooLarge {
                size,
                slot_size: SLOT_BYTES,
            });
            return Ok(JobHandle { rx });
        }
        self.inner.accounting.admit(&env.tenant, env.admin)?;
        let (tx, rx) = channel::<JobOutcome>();
        let inner = Arc::clone(&self.inner);
        std::thread::spawn(move || {
            let outcome = inner.execute(&env, &job);
            inner.accounting.release(&env.tenant);
            let _ = tx.send(outcome);
        });
        Ok(JobHandle { rx })
    }

    /// Peak number of jobs executing concurrently since start —
    /// instrumentation for the concurrency-cap security test.
    pub fn max_concurrent_observed(&self) -> usize {
        self.inner.max_active_jobs.load(Ordering::SeqCst)
    }

    pub fn snapshot(&self) -> Snapshot {
        self.inner.accounting.snapshot()
    }

    /// PIDs of currently idle workers (diagnostics / zombie checks).
    pub fn idle_pids(&self) -> Vec<u32> {
        self.inner
            .idle
            .lock()
            .unwrap()
            .iter()
            .map(|w| w.pid())
            .collect()
    }

    /// Shut the pool down: kill and reap every idle worker. Workers
    /// busy in a job finish that job first (their handles resolve),
    /// then are killed on return instead of being reused.
    pub fn shutdown(&self) {
        *self.inner.closed.lock().unwrap() = true;
        let mut idle = self.inner.idle.lock().unwrap();
        for w in idle.iter_mut() {
            w.kill_reap();
        }
        idle.clear();
        self.inner.idle_cv.notify_all();
    }
}

impl PoolInner {
    fn execute(&self, env: &Envelope, job: &Job) -> JobOutcome {
        // Thin wrapper so the thread closure works on PoolInner fields
        // directly (cfg/accounting/idle all live here).
        let _ = env;
        let deadline = Instant::now() + self.cfg.acquire_timeout;
        let mut worker = {
            let mut guard = self.idle.lock().unwrap();
            loop {
                if let Some(w) = guard.pop() {
                    break w;
                }
                if *self.closed.lock().unwrap() {
                    return JobOutcome::Shed(Shed::LaneClosed);
                }
                let now = Instant::now();
                if now >= deadline {
                    return JobOutcome::Shed(Shed::PoolExhausted);
                }
                let (g, _) = self.idle_cv.wait_timeout(guard, deadline - now).unwrap();
                guard = g;
            }
        };
        let took = self.accounting.try_take_slot();
        debug_assert!(took);
        let active = self.active_jobs.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active_jobs.fetch_max(active, Ordering::SeqCst);

        let result = worker.run(job, self.cfg.job_timeout);
        self.active_jobs.fetch_sub(1, Ordering::SeqCst);
        if took {
            self.accounting.give_back_slot();
        }

        match result {
            RunResult::Done(v) => {
                if *self.closed.lock().unwrap() {
                    worker.kill_reap();
                } else {
                    self.idle.lock().unwrap().push(worker);
                    self.idle_cv.notify_one();
                }
                JobOutcome::Completed(v)
            }
            RunResult::Died => {
                self.replace(worker);
                JobOutcome::WorkerDied
            }
            RunResult::TimedOut => {
                self.replace(worker);
                JobOutcome::TimedOut
            }
            RunResult::Corrupt => {
                self.replace(worker);
                JobOutcome::CorruptOutput
            }
        }
    }

    fn replace(&self, mut worker: WorkerProc) {
        worker.kill_reap();
        let slot = worker.slot;
        drop(worker);
        if *self.closed.lock().unwrap() {
            return;
        }
        if self.accounting.note_restart(slot) {
            let restarts = self.accounting.snapshot().total_restarts;
            let backoff = Duration::from_millis((25u64 << restarts.min(5)).min(800));
            std::thread::sleep(backoff);
            if let Ok(fresh) = spawn_worker(slot, self.cfg.mem_cap_bytes, &self.cfg.worker_exe) {
                self.idle.lock().unwrap().push(fresh);
                self.idle_cv.notify_one();
                return;
            }
        }
        self.idle_cv.notify_all();
    }
}
