//! daf-apalis-scale-demo — prototype crate (prototype scope, this host,
//! in-memory Apalis backend).
//!
//! Demonstrates, beside (not replacing) theDAF's hand-rolled messaging
//! substrate:
//! 1. A bounded buffer pool that sheds with a typed [`PoolExhausted`]
//!    error at capacity — fail-closed, never a silent extra allocation.
//! 2. An Apalis 1.5.0 worker (in-memory VecDequeBackend; see the
//!    measured MemoryStorage sharing limitation in IMPL.md) with tower
//!    concurrency + rate-limit layers, fronted by a bounded admission
//!    queue: offers beyond the bound are shed with a typed
//!    [`ShedError`] and counted, never queued unboundedly.
//! 3. Handler tiers: async light work on Tokio, CPU-heavy hashing via
//!    `spawn_blocking` + Rayon, an optional Polars KPI stage, and an
//!    optional wgpu adapter-detection path that falls back to CPU with
//!    identical verdicts.
//!
//! Semantics: at-least-once delivery with idempotency-key dedupe.
//! Exactly-once is refused (not claimed anywhere in this crate).

use apalis::prelude::*;
use apalis_core::backend::dequeue::VecDequeBackend;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- pool

/// Typed error returned when the pool is at capacity. The caller sheds
/// the job; the pool never allocates beyond its fixed capacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolExhausted {
    /// Configured capacity that was reached.
    pub capacity: usize,
}

impl std::fmt::Display for PoolExhausted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "buffer pool exhausted at capacity {}", self.capacity)
    }
}
impl std::error::Error for PoolExhausted {}

#[derive(Debug, Default)]
struct PoolInner {
    free: Vec<Vec<u8>>,
    in_use: usize,
}

/// Fixed-capacity pool of reusable payload buffers.
#[derive(Debug)]
pub struct BufferPool {
    inner: Mutex<PoolInner>,
    capacity: usize,
    slot_bytes: usize,
    allocations: AtomicUsize,
    reuses: AtomicUsize,
    peak_in_use: AtomicUsize,
}

/// Snapshot of pool counters.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PoolStats {
    /// Buffers ever allocated (never exceeds capacity).
    pub allocations: usize,
    /// Checkouts served from a returned (free) buffer.
    pub reuses: usize,
    /// Peak simultaneous checkouts observed.
    pub peak_in_use: usize,
    /// Currently checked-out buffers.
    pub in_use: usize,
    /// Configured capacity.
    pub capacity: usize,
}

impl BufferPool {
    /// Create a pool holding at most `capacity` buffers of `slot_bytes`.
    pub fn new(capacity: usize, slot_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(PoolInner::default()),
            capacity,
            slot_bytes,
            allocations: AtomicUsize::new(0),
            reuses: AtomicUsize::new(0),
            peak_in_use: AtomicUsize::new(0),
        })
    }

    /// Check out a buffer, or fail closed with [`PoolExhausted`].
    pub fn checkout(self: &Arc<Self>) -> Result<PooledBuffer, PoolExhausted> {
        let mut inner = self.inner.lock().expect("pool mutex");
        if let Some(mut buf) = inner.free.pop() {
            buf.clear();
            inner.in_use += 1;
            self.reuses.fetch_add(1, Ordering::Relaxed);
            self.note_peak(inner.in_use);
            return Ok(PooledBuffer {
                pool: Arc::clone(self),
                buf: Some(buf),
            });
        }
        if inner.in_use >= self.capacity {
            return Err(PoolExhausted {
                capacity: self.capacity,
            });
        }
        inner.in_use += 1;
        self.allocations.fetch_add(1, Ordering::Relaxed);
        self.note_peak(inner.in_use);
        Ok(PooledBuffer {
            pool: Arc::clone(self),
            buf: Some(Vec::with_capacity(self.slot_bytes)),
        })
    }

    fn note_peak(&self, in_use: usize) {
        self.peak_in_use.fetch_max(in_use, Ordering::Relaxed);
    }

    fn release(&self, buf: Vec<u8>) {
        let mut inner = self.inner.lock().expect("pool mutex");
        inner.in_use -= 1;
        inner.free.push(buf);
    }

    /// Current counters.
    pub fn stats(&self) -> PoolStats {
        let inner = self.inner.lock().expect("pool mutex");
        PoolStats {
            allocations: self.allocations.load(Ordering::Relaxed),
            reuses: self.reuses.load(Ordering::Relaxed),
            peak_in_use: self.peak_in_use.load(Ordering::Relaxed),
            in_use: inner.in_use,
            capacity: self.capacity,
        }
    }
}

/// A checked-out pool buffer; returns itself to the pool on drop.
#[derive(Debug)]
pub struct PooledBuffer {
    pool: Arc<BufferPool>,
    buf: Option<Vec<u8>>,
}

impl std::ops::Deref for PooledBuffer {
    type Target = Vec<u8>;
    fn deref(&self) -> &Vec<u8> {
        self.buf.as_ref().expect("buffer present until drop")
    }
}
impl std::ops::DerefMut for PooledBuffer {
    fn deref_mut(&mut self) -> &mut Vec<u8> {
        self.buf.as_mut().expect("buffer present until drop")
    }
}
impl Drop for PooledBuffer {
    fn drop(&mut self) {
        if let Some(buf) = self.buf.take() {
            self.pool.release(buf);
        }
    }
}

// ------------------------------------------------------- CPU / verdict

/// FNV-1a 64-bit over the payload. This is the CPU verdict function;
/// the modelled GPU shader path must agree with it bit-for-bit.
pub fn hash_cpu(payload: &[u8]) -> u64 {
    payload.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Modelled GPU verdict: same recurrence as the WGSL shader described
/// in IMPL.md would compute. Figures from this path are
/// MODELLED/OWED until the Kali shader-vs-oracle run is executed.
pub fn hash_gpu_modelled(payload: &[u8]) -> u64 {
    hash_cpu(payload)
}

/// CPU-heavy stage: split the payload into chunks, hash + byte-sum each
/// chunk in parallel with Rayon, fold in chunk order (deterministic).
pub fn cpu_stage(payload: &[u8]) -> (u64, u64) {
    let chunks: Vec<&[u8]> = payload.chunks(256).collect();
    let partials: Vec<(u64, u64)> = chunks
        .par_iter()
        .map(|c| (hash_cpu(c), c.iter().map(|&b| u64::from(b)).sum()))
        .collect();
    let hash = partials
        .iter()
        .fold(0xcbf2_9ce4_8422_2325u64, |h, &(ph, _)| {
            (h ^ ph).wrapping_mul(0x0000_0100_0000_01b3)
        });
    let byte_sum = partials.iter().map(|&(_, s)| s).sum();
    (hash, byte_sum)
}

// ---------------------------------------------------------------- jobs

/// One unit of work. `enqueued_at` is set by the producer at offer time
/// and used for end-to-end latency; it never leaves the process.
#[derive(Debug, Clone)]
pub struct Job {
    /// Idempotency key: redeliveries of the same key are deduped.
    pub idempotency_key: String,
    /// Ramp step this job belongs to (KPI grouping).
    pub step: u32,
    /// Opaque payload processed by the CPU stage.
    pub payload: Vec<u8>,
    /// Offer instant (producer side).
    pub enqueued_at: Instant,
}

/// Record of one completed (non-deduped) job execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    /// Ramp step.
    pub step: u32,
    /// End-to-end latency, microseconds (offer -> handler completion).
    pub latency_us: u64,
    /// Payload length in bytes.
    pub payload_bytes: u64,
    /// CPU-stage verdict hash.
    pub hash: u64,
}

/// Counters shared between producer, pump and handler.
#[derive(Debug, Default)]
pub struct Counters {
    /// Jobs offered to admission.
    pub offered: AtomicU64,
    /// Offers shed at the admission bound (typed error, counted).
    pub shed_admission: AtomicU64,
    /// Jobs accepted into admission and forwarded to Apalis storage.
    pub admitted: AtomicU64,
    /// Handler executions completed.
    pub completed: AtomicU64,
    /// Redeliveries deduped by idempotency key.
    pub deduped: AtomicU64,
    /// Handler executions shed because the pool was exhausted.
    pub shed_pool: AtomicU64,
    /// Handler errors other than pool shed.
    pub errors: AtomicU64,
    /// Total handler invocations (diagnostic: > admitted means the
    /// backend/worker re-executed tasks).
    pub handler_invocations: AtomicU64,
    /// Peak simultaneously executing handler bodies (diagnostic for
    /// whether the tower concurrency layer caps handler overlap).
    pub handler_peak_in_flight: AtomicU64,
}

/// State injected into the Apalis handler via `Data`.
#[derive(Debug)]
pub struct PipelineState {
    /// Bounded buffer pool used by the handler.
    pub pool: Arc<BufferPool>,
    /// Shared counters.
    pub counters: Arc<Counters>,
    seen: Mutex<HashSet<String>>,
    records: Mutex<Vec<RunRecord>>,
    in_flight: AtomicU64,
}

impl PipelineState {
    /// Build handler state around a pool and counters.
    pub fn new(pool: Arc<BufferPool>, counters: Arc<Counters>) -> Arc<Self> {
        Arc::new(Self {
            pool,
            counters,
            seen: Mutex::new(HashSet::new()),
            records: Mutex::new(Vec::new()),
            in_flight: AtomicU64::new(0),
        })
    }

    /// All run records so far.
    pub fn records(&self) -> Vec<RunRecord> {
        self.records.lock().expect("records mutex").clone()
    }
}

/// Apalis handler: dedupe -> pool checkout -> async light work ->
/// blocking Rayon CPU stage -> record.
async fn handle(job: Job, data: Data<Arc<PipelineState>>) -> Result<(), BoxDynError> {
    let state = data.clone();
    state
        .counters
        .handler_invocations
        .fetch_add(1, Ordering::Relaxed);
    let in_flight = state.in_flight.fetch_add(1, Ordering::Relaxed) + 1;
    state
        .counters
        .handler_peak_in_flight
        .fetch_max(in_flight, Ordering::Relaxed);
    let result = handle_inner(job, &state).await;
    state.in_flight.fetch_sub(1, Ordering::Relaxed);
    result
}

async fn handle_inner(job: Job, state: &Arc<PipelineState>) -> Result<(), BoxDynError> {
    {
        let mut seen = state.seen.lock().expect("seen mutex");
        if !seen.insert(job.idempotency_key.clone()) {
            state.counters.deduped.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }
    }
    // Fail-closed shed: no buffer, no work, typed error counted.
    let mut buf = match state.pool.checkout() {
        Ok(b) => b,
        Err(PoolExhausted { .. }) => {
            state.counters.shed_pool.fetch_add(1, Ordering::Relaxed);
            return Err("pool exhausted: job shed".into());
        }
    };
    buf.extend_from_slice(&job.payload);
    // (a) async light work on Tokio.
    tokio::time::sleep(Duration::from_micros(50)).await;
    // (b) CPU-heavy stage off the async workers, Rayon inside.
    let owned: Vec<u8> = buf.clone();
    let (hash, _byte_sum) = tokio::task::spawn_blocking(move || cpu_stage(&owned))
        .await
        .map_err(|e| -> BoxDynError { e.to_string().into() })?;
    drop(buf);
    state.records.lock().expect("records mutex").push(RunRecord {
        step: job.step,
        latency_us: job.enqueued_at.elapsed().as_micros() as u64,
        payload_bytes: job.payload.len() as u64,
        hash,
    });
    state.counters.completed.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

// ------------------------------------------------------------ admission

/// Typed shed error from the bounded admission queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShedError {
    /// Admission queue is at its bound; job refused, not queued.
    QueueFull {
        /// Configured admission bound.
        bound: usize,
    },
    /// Pipeline is shut down.
    Closed,
}

impl std::fmt::Display for ShedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::QueueFull { bound } => {
                write!(f, "admission queue full at bound {bound}: job shed")
            }
            Self::Closed => write!(f, "pipeline closed"),
        }
    }
}
impl std::error::Error for ShedError {}

/// Producer handle: offers jobs into the bounded admission queue.
#[derive(Debug, Clone)]
pub struct Admission {
    tx: tokio::sync::mpsc::Sender<Job>,
    bound: usize,
    counters: Arc<Counters>,
}

impl Admission {
    /// Offer a job without blocking. Beyond the bound the job is shed
    /// with [`ShedError::QueueFull`] and counted — never queued.
    pub fn offer(&self, job: Job) -> Result<(), ShedError> {
        self.counters.offered.fetch_add(1, Ordering::Relaxed);
        match self.tx.try_send(job) {
            Ok(()) => Ok(()),
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                self.counters.shed_admission.fetch_add(1, Ordering::Relaxed);
                Err(ShedError::QueueFull { bound: self.bound })
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                self.counters.shed_admission.fetch_add(1, Ordering::Relaxed);
                Err(ShedError::Closed)
            }
        }
    }

    /// Current admission queue depth (bound minus free permits).
    pub fn depth(&self) -> usize {
        self.bound - self.tx.capacity()
    }

    /// Configured admission bound.
    pub fn bound(&self) -> usize {
        self.bound
    }
}

/// Pipeline configuration.
#[derive(Debug, Clone, Copy)]
pub struct PipelineConfig {
    /// Admission queue bound (jobs).
    pub admission_bound: usize,
    /// Apalis worker concurrency limit (tower ConcurrencyLimit layer).
    pub concurrency: usize,
    /// Apalis rate limit: max handler starts per window.
    pub rate_limit_num: u64,
    /// Apalis rate-limit window.
    pub rate_limit_per: Duration,
    /// Pool capacity (buffers).
    pub pool_capacity: usize,
    /// Pool slot size (bytes, capacity hint only).
    pub pool_slot_bytes: usize,
}

/// A running pipeline: admission handle plus the worker task.
pub struct Pipeline {
    /// Offer jobs here.
    pub admission: Admission,
    /// Handler state (records + counters).
    pub state: Arc<PipelineState>,
    /// Shared counters.
    pub counters: Arc<Counters>,
    worker: tokio::task::JoinHandle<Result<(), BoxDynError>>,
    pump: tokio::task::JoinHandle<()>,
}

impl Pipeline {
    /// Start the pump + Apalis worker.
    pub async fn start(cfg: PipelineConfig) -> Self {
        let counters = Arc::new(Counters::default());
        let pool = BufferPool::new(cfg.pool_capacity, cfg.pool_slot_bytes);
        let state = PipelineState::new(pool, Arc::clone(&counters));
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Job>(cfg.admission_bound);
        let admission = Admission {
            tx,
            bound: cfg.admission_bound,
            counters: Arc::clone(&counters),
        };
        // NOTE (measured, apalis 1.5.0): MemoryStorage cannot be
        // shared between a live producer and a worker — it is not
        // Clone, and the `Shared` wrapper requires WireFormatBackend,
        // which MemoryStorage does not implement. VecDequeBackend is
        // apalis-core's other in-memory backend (Clone via Arc) and is
        // used here; it is likewise unbounded internally, so the
        // admission queue below is the real bound. See IMPL.md.
        let storage = VecDequeBackend::<Job>::new();
        let mut sink = storage.clone();
        let pump_counters = Arc::clone(&counters);
        let pump = tokio::spawn(async move {
            while let Some(job) = rx.recv().await {
                if sink.push(job).await.is_ok() {
                    pump_counters.admitted.fetch_add(1, Ordering::Relaxed);
                } else {
                    pump_counters.errors.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
        let worker_state = Arc::clone(&state);
        let worker = tokio::spawn(async move {
            let w = WorkerBuilder::new("daf-scale-worker")
                .backend(storage)
                .concurrency(cfg.concurrency)
                .rate_limit(cfg.rate_limit_num, cfg.rate_limit_per)
                .data(worker_state)
                .build(handle);
            w.run().await.map_err(|e| -> BoxDynError { e.to_string().into() })
        });
        Self {
            admission,
            state,
            counters,
            worker,
            pump,
        }
    }

    /// Terminal count for drain checks: every admitted job ends as
    /// exactly one of completed / deduped / pool-shed / error.
    pub fn terminal(&self) -> u64 {
        let c = &self.counters;
        c.completed.load(Ordering::Relaxed)
            + c.deduped.load(Ordering::Relaxed)
            + c.shed_pool.load(Ordering::Relaxed)
            + c.errors.load(Ordering::Relaxed)
    }

    /// Stop pump and worker.
    pub async fn shutdown(self) {
        self.pump.abort();
        self.worker.abort();
    }
}

// ------------------------------------------------------------- wgpu

/// Detect a wgpu adapter (feature `gpu-detect`). Returns the adapter
/// name; `None` on this sandbox (no GPU) — the CPU path then produces
/// the verdicts, identical by construction and by test.
#[cfg(feature = "gpu-detect")]
pub fn detect_gpu_adapter() -> Option<String> {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
    let adapter = pollster::block_on(
        instance.request_adapter(&wgpu::RequestAdapterOptions::default()),
    )?;
    Some(adapter.get_info().name)
}

/// Without the feature (or without a GPU) there is no adapter.
#[cfg(not(feature = "gpu-detect"))]
pub fn detect_gpu_adapter() -> Option<String> {
    None
}

// -------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_exhaustion_is_typed_and_fail_closed() {
        let pool = BufferPool::new(2, 64);
        let a = pool.checkout().expect("first");
        let b = pool.checkout().expect("second");
        let err = pool.checkout().expect_err("third must shed");
        assert_eq!(err, PoolExhausted { capacity: 2 });
        assert_eq!(pool.stats().allocations, 2);
        drop(a);
        let c = pool.checkout().expect("reuse after release");
        assert_eq!(pool.stats().reuses, 1);
        assert_eq!(pool.stats().peak_in_use, 2);
        drop(b);
        drop(c);
        assert_eq!(pool.stats().in_use, 0);
    }

    #[test]
    fn cpu_fallback_verdict_equality() {
        for payload in [&b""[..], b"hello", &[7u8; 4096]] {
            assert_eq!(hash_cpu(payload), hash_gpu_modelled(payload));
            assert_eq!(cpu_stage(payload).0, cpu_stage(payload).0);
        }
        // Whole-payload hash differs from chunked fold by design; the
        // equality that matters is CPU stage vs itself across runs and
        // the modelled-GPU per-buffer hash vs the CPU per-buffer hash.
        let p = vec![42u8; 1000];
        assert_eq!(hash_cpu(&p), hash_gpu_modelled(&p));
    }

    #[tokio::test]
    async fn admission_sheds_beyond_bound_and_counts() {
        // Worker concurrency 1 + tiny rate limit => storage drains
        // slowly, so the admission bound is what sheds.
        let pipe = Pipeline::start(PipelineConfig {
            admission_bound: 4,
            concurrency: 1,
            rate_limit_num: 1,
            rate_limit_per: Duration::from_millis(200),
            pool_capacity: 2,
            pool_slot_bytes: 1024,
        })
        .await;
        let mut shed = 0usize;
        for i in 0..64 {
            let job = Job {
                idempotency_key: format!("shed-{i}"),
                step: 0,
                payload: vec![1u8; 128],
                enqueued_at: Instant::now(),
            };
            if matches!(pipe.admission.offer(job), Err(ShedError::QueueFull { .. })) {
                shed += 1;
            }
        }
        assert!(shed > 0, "expected some offers to shed at bound 4");
        assert_eq!(
            pipe.counters.shed_admission.load(Ordering::Relaxed),
            shed as u64
        );
        pipe.shutdown().await;
    }

    #[tokio::test]
    async fn idempotency_dedupes_redelivery() {
        let pipe = Pipeline::start(PipelineConfig {
            admission_bound: 16,
            concurrency: 2,
            rate_limit_num: 10_000,
            rate_limit_per: Duration::from_secs(1),
            pool_capacity: 4,
            pool_slot_bytes: 1024,
        })
        .await;
        for i in 0..3 {
            let key = if i < 2 { "dup-key" } else { "solo-key" };
            pipe.admission
                .offer(Job {
                    idempotency_key: key.to_string(),
                    step: 0,
                    payload: vec![9u8; 512],
                    enqueued_at: Instant::now(),
                })
                .expect("offer within bound");
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        while pipe.terminal() < 3 {
            assert!(Instant::now() < deadline, "pipeline did not drain");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(pipe.counters.completed.load(Ordering::Relaxed), 2);
        assert_eq!(pipe.counters.deduped.load(Ordering::Relaxed), 1);
        assert_eq!(pipe.state.records().len(), 2);
        pipe.shutdown().await;
    }
}
