//! The cross-layer glue: a completed job can bump theSix cache generations.
//! The hook is a trait (object-safe) so theSix stays OPTIONAL in
//! daf-messaging — tests and non-cached consumers run [`NoopGenerations`];
//! the directus-rs/daf-six adapter implements the trait by calling
//! `bump_generation`/`DafCacheExt::daf_bump_generation` on its own `DafCache`.

/// What a completed job hands to the generation authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobCompletion {
    /// The topic the completed job rode.
    pub topic: super::topic::JobTopic,
    /// The producer that dispatched it.
    pub producer: super::job::ProducerId,
    /// The job's id within the producer's address space.
    pub job_id: super::job::JobId,
    /// Attempts the job consumed before completing.
    pub attempts: u8,
    /// When the completion was acked (unix seconds).
    pub completed_unix_seconds: u64,
}

/// The generation-aware cache-invalidation hook (the ack step's
/// cache invalidation). Contract for implementations:
///
/// * called from [`super::pool::WorkerPool::complete`] after the ack is
///   committed — exactly once per completed job, never for duplicates or
///   dead letters;
/// * must not block on unbounded work (a hook is the cache's bump, not the
///   job's continuation — the pool catches a panicking hook and routes it to
///   a loud event, but the panic is still the implementor's bug).
pub trait GenerationHook: Send + Sync {
    /// Bumps whatever generation surfaces the completed job's topic touches.
    fn on_job_completed(&self, report: &JobCompletion);
}

/// The default hook: no generations. TheSix stays optional in the worker
/// substrate — the substrate owns the seam, not the cache authority.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopGenerations;

impl GenerationHook for NoopGenerations {
    fn on_job_completed(&self, report: &JobCompletion) {
        // Explicit no-op: the point is that the seam exists and compiles
        // without theSix; the loud comment keeps the `report` binding honest.
        debug_assert!(
            report.completed_unix_seconds > 0,
            "completions carry real timestamps even through the noop"
        );
    }
}
