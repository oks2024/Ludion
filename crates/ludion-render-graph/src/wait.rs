//! The bounded wait for the GPU: it ends with `L2013` once the GPU stops finishing work while the
//! engine waits for it.
//!
//! The wait polls in slices and **counts them**, never reading a clock: a machine that sleeps in the
//! middle of a wait loses one slice at most, so only a GPU that is awake and idle-handed runs the
//! count out.
//!
//! A device lost *during* a poll does not come back as an error everywhere: wgpu panics on any
//! device error its poll meets, as Vulkan's does, and no `L2011` follows. D3D12 reports a removed
//! device's work as finished, so there the wait ends and the loss surfaces at a later call.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;

use crate::execute::{Gpu, GpuFaults, lock_faults};

/// The longest one poll blocks.
const WAIT_SLICE: Duration = Duration::from_secs(1);

/// Slices in a row without a finished submit that make a stall.
const STALL_SLICES: u32 = 60;

/// How a wait ended.
#[derive(Debug, PartialEq, Eq)]
enum Waited<E> {
    Done,
    Failed(E),
    Stalled,
}

/// Polls until done or failed, or until `limit` slices in a row finish nothing; `None` waits for
/// ever. `poll_slice` says whether the wait is over, `finished` how many submits have ended so far.
fn wait_for_progress<E>(
    mut poll_slice: impl FnMut() -> Result<bool, E>,
    mut finished: impl FnMut() -> u64,
    limit: Option<u32>,
) -> Waited<E> {
    let mut seen = finished();
    let mut idle = 0u32;
    loop {
        match poll_slice() {
            Ok(true) => return Waited::Done,
            Ok(false) => {}
            Err(error) => return Waited::Failed(error),
        }
        let now = finished();
        if now != seen {
            seen = now;
            idle = 0;
            continue;
        }
        idle = idle.saturating_add(1);
        if limit.is_some_and(|limit| idle >= limit) {
            return Waited::Stalled;
        }
    }
}

/// The stall limit of an adapter. A software rasterizer has none: it works on the CPU, where one
/// submit may honestly outlast any limit and there is no hung hardware to report.
pub(crate) fn stall_limit(software: bool) -> Option<u32> {
    (!software).then_some(STALL_SLICES)
}

/// `L2013`, the fault of a GPU that stopped finishing work.
pub(crate) fn stall_fault() -> Diagnostic {
    Diagnostic::new(
        code::RENDER_GPU_STALLED,
        format!(
            "the GPU finished no work for {} seconds while the engine waited for it; other \
             programs on this machine may be affected too",
            WAIT_SLICE.as_secs() * u64::from(STALL_SLICES)
        ),
    )
    .with_help(
        "the last change of the scene is the likely cause; restart the host, and restart the \
         machine if the screen stays frozen",
    )
}

/// What waiting code is told once the GPU is stalled, `None` before: a lost device is the cause of
/// the stall and is named first. Validation errors stay queued.
fn stalled_fault(faults: &Mutex<GpuFaults>) -> Option<Diagnostic> {
    let mut faults = lock_faults(faults);
    if faults.stalled { faults.take() } else { None }
}

/// [`Gpu::wait`] over its parts. `arm` runs before the first poll and returns whether the work
/// submitted by then has finished. `keep_queue` runs once, on the wait that finds the stall.
fn wait_on<R: FnMut() -> bool>(
    faults: &Mutex<GpuFaults>,
    mut poll_slice: impl FnMut() -> Result<wgpu::PollStatus, wgpu::PollError>,
    arm: impl FnOnce() -> R,
    finished: impl FnMut() -> u64,
    limit: Option<u32>,
    keep_queue: impl FnOnce(),
) -> Result<Result<(), wgpu::PollError>, Diagnostic> {
    if let Some(fault) = stalled_fault(faults) {
        return Err(fault);
    }
    let mut reached = arm();
    // A poll waits for the newest submission, which another thread can keep moving: this wait is
    // over once its own target is.
    let slice = || match poll_slice() {
        Ok(_) => Ok(true),
        Err(wgpu::PollError::Timeout) => Ok(reached()),
        Err(error) => Err(error),
    };
    match wait_for_progress(slice, finished, limit) {
        Waited::Done => Ok(Ok(())),
        Waited::Failed(error) => Ok(Err(error)),
        Waited::Stalled => {
            let first = !std::mem::replace(&mut lock_faults(faults).stalled, true);
            if first {
                keep_queue();
            }
            Err(stalled_fault(faults).unwrap_or_else(stall_fault))
        }
    }
}

/// [`Gpu::take_fault`] over the device's sink and this context's failed frame. The frame's failure
/// is a symptom: whatever the sink holds is its cause and replaces it.
pub(crate) fn take_over(
    faults: &Mutex<GpuFaults>,
    failed: &Mutex<Option<Diagnostic>>,
) -> Option<Diagnostic> {
    let symptom = failed.lock().unwrap_or_else(PoisonError::into_inner).take();
    lock_faults(faults).take().or(symptom)
}

impl Gpu {
    /// Fails the frame this context is preparing: the next [`take_fault`](Gpu::take_fault), and so
    /// the next submitting method, returns `fault` once. For work recorded ahead of the frame that
    /// draws it. A context [`share`](Gpu::share)d from this one is not affected.
    ///
    /// # Example (requires a GPU adapter)
    /// ```no_run
    /// use ludion_core::{codes::code, diagnostics::Diagnostic};
    ///
    /// let gpu = ludion_render_graph::Gpu::request().unwrap();
    /// gpu.fail_frame(Diagnostic::new(code::RENDER_READBACK_FAILED, "the bake did not finish"));
    /// assert!(gpu.take_fault().is_some());
    /// assert!(gpu.take_fault().is_none());
    /// ```
    pub fn fail_frame(&self, fault: Diagnostic) {
        *self.failed.lock().unwrap_or_else(PoisonError::into_inner) = Some(fault);
    }

    /// Submits `commands` and counts their end as progress: a [`wait`](Gpu::wait) is not a stall
    /// while submits keep finishing. The engine submits through here, never through the queue.
    ///
    /// # Example (requires a GPU adapter)
    /// ```no_run
    /// let gpu = ludion_render_graph::Gpu::request().unwrap();
    /// let encoder = gpu.device().create_command_encoder(&Default::default());
    /// gpu.submit(encoder.finish());
    /// ```
    pub fn submit(&self, commands: wgpu::CommandBuffer) {
        self.queue.submit([commands]);
        let finished = Arc::clone(&self.finished_submits);
        self.queue.on_submitted_work_done(move || {
            finished.fetch_add(1, Ordering::Relaxed);
        });
    }

    /// What a wait that already found the GPU stalled answers (`L2013`, or `L2011` if the device is
    /// lost as well), for code about to submit without waiting.
    ///
    /// # Example (requires a GPU adapter)
    /// ```no_run
    /// let gpu = ludion_render_graph::Gpu::request().unwrap();
    /// assert!(gpu.stall().is_none());
    /// ```
    pub fn stall(&self) -> Option<Diagnostic> {
        stalled_fault(&self.faults)
    }

    /// Blocks until the GPU has finished everything submitted before the call and the map callbacks
    /// of that work have run, however much another thread submits meanwhile. The only way the
    /// engine waits for the GPU.
    ///
    /// The inner `Err` is a poll that failed; the caller says what that means for it.
    ///
    /// # Errors
    /// `L2013` if the GPU finishes nothing for 60 seconds of the wait (never on a software
    /// adapter), or `L2011` if the device is lost as well. It is
    /// sticky: every later wait and [`take_fault`](Gpu::take_fault) return it at once. Nothing
    /// mapped by the stalled work arrives, so return before receiving from a `map_async` channel.
    ///
    /// # Example (requires a GPU adapter)
    /// ```no_run
    /// let gpu = ludion_render_graph::Gpu::request().unwrap();
    /// gpu.queue().submit([]);
    /// gpu.wait().expect("the GPU makes progress").expect("the device polls");
    /// ```
    pub fn wait(&self) -> Result<Result<(), wgpu::PollError>, Diagnostic> {
        wait_on(
            &self.faults,
            || {
                self.device.poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(WAIT_SLICE),
                })
            },
            || {
                let reached = Arc::new(AtomicBool::new(false));
                let set = Arc::clone(&reached);
                self.queue
                    .on_submitted_work_done(move || set.store(true, Ordering::Release));
                move || reached.load(Ordering::Acquire)
            },
            || self.finished_submits.load(Ordering::Relaxed),
            self.stall_limit,
            // wgpu waits without a limit when its queue is dropped, so dropping a hung `Gpu` would
            // hang the process on its way out. This clone is never dropped.
            || std::mem::forget(self.queue.clone()),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// Runs the rule over a script: poll `n` (from 1) is done at `done_at`, and the finished count
    /// steps during poll `progress_at`. Returns the outcome and the polls made.
    fn run(done_at: u32, progress_at: u32, limit: Option<u32>) -> (Waited<()>, u32) {
        let polls = Cell::new(0);
        let waited = wait_for_progress(
            || {
                polls.set(polls.get() + 1);
                Ok(polls.get() == done_at)
            },
            || u64::from(polls.get() >= progress_at),
            limit,
        );
        (waited, polls.get())
    }

    const NEVER: u32 = u32::MAX;

    #[test]
    fn a_finished_wait_polls_once() {
        assert_eq!(run(1, NEVER, Some(60)), (Waited::Done, 1));
    }

    #[test]
    fn work_done_within_the_limit_is_no_stall() {
        assert_eq!(run(59, NEVER, Some(60)), (Waited::Done, 59));
    }

    #[test]
    fn the_limit_in_slices_without_progress_is_a_stall() {
        assert_eq!(run(NEVER, NEVER, Some(60)), (Waited::Stalled, 60));
    }

    #[test]
    fn a_finished_submit_restarts_the_count() {
        assert_eq!(run(119, 59, Some(60)), (Waited::Done, 119));
        assert_eq!(run(NEVER, 59, Some(60)), (Waited::Stalled, 119));
    }

    #[test]
    fn a_failed_poll_comes_back_at_once() {
        let mut polls = 0;
        let waited = wait_for_progress(
            || {
                polls += 1;
                Err("gone")
            },
            || 0,
            Some(60),
        );
        assert_eq!((waited, polls), (Waited::Failed("gone"), 1));
    }

    #[test]
    fn without_a_limit_the_wait_goes_on() {
        assert_eq!(run(10_000, NEVER, None), (Waited::Done, 10_000));
    }

    #[test]
    fn only_a_hardware_adapter_has_a_limit() {
        assert_eq!(stall_limit(false), Some(60));
        assert_eq!(stall_limit(true), None);
    }

    /// One wait on `faults` whose every poll returns `poll`; counts the polls and the kept queues.
    fn wait_scripted(
        faults: &Mutex<GpuFaults>,
        poll: impl Fn() -> Result<wgpu::PollStatus, wgpu::PollError>,
        polls: &Cell<u32>,
        kept: &Cell<u32>,
    ) -> Result<Result<(), wgpu::PollError>, Diagnostic> {
        wait_on(
            faults,
            || {
                polls.set(polls.get() + 1);
                poll()
            },
            || || false,
            || 0,
            Some(STALL_SLICES),
            || kept.set(kept.get() + 1),
        )
    }

    #[test]
    fn timeouts_become_a_sticky_stall_that_keeps_the_queue_once() {
        let faults = Mutex::new(GpuFaults::default());
        let (polls, kept) = (Cell::new(0), Cell::new(0));
        let timeout = || Err(wgpu::PollError::Timeout);

        let fault = wait_scripted(&faults, timeout, &polls, &kept).unwrap_err();
        assert_eq!(fault.code, code::RENDER_GPU_STALLED);
        assert_eq!((polls.get(), kept.get()), (60, 1));

        let again = wait_scripted(&faults, timeout, &polls, &kept).unwrap_err();
        assert_eq!(again.code, code::RENDER_GPU_STALLED);
        assert_eq!(
            (polls.get(), kept.get()),
            (60, 1),
            "a stalled GPU is not asked again"
        );
        for _ in 0..2 {
            let taken = lock_faults(&faults).take().expect("the stall stays");
            assert_eq!(taken.code, code::RENDER_GPU_STALLED);
        }
    }

    #[test]
    fn the_entry_target_ends_a_wait_whose_every_poll_times_out() {
        let faults = Mutex::new(GpuFaults::default());
        let polls = Cell::new(0);

        let waited = wait_on(
            &faults,
            || {
                polls.set(polls.get() + 1);
                Err(wgpu::PollError::Timeout)
            },
            || {
                assert_eq!(polls.get(), 0, "the target is taken before the first poll");
                || polls.get() >= 3
            },
            || 0,
            Some(STALL_SLICES),
            || panic!("no stall"),
        );
        assert!(matches!(waited, Ok(Ok(()))), "{waited:?}");
        assert_eq!(polls.get(), 3);
    }

    #[test]
    fn a_stalled_gpu_takes_no_new_target() {
        let faults = Mutex::new(GpuFaults::default());
        lock_faults(&faults).stalled = true;

        let waited = wait_on(
            &faults,
            || -> Result<wgpu::PollStatus, wgpu::PollError> { panic!("polled") },
            || -> fn() -> bool { panic!("armed") },
            || 0,
            Some(STALL_SLICES),
            || panic!("kept twice"),
        );
        assert_eq!(waited.unwrap_err().code, code::RENDER_GPU_STALLED);
    }

    #[test]
    fn a_lost_device_is_named_before_the_stall_that_follows_it() {
        let faults = Mutex::new(GpuFaults::default());
        let (polls, kept) = (Cell::new(0), Cell::new(0));
        let timeout = || Err(wgpu::PollError::Timeout);
        lock_faults(&faults).lost = Some("reset".to_owned());
        lock_faults(&faults).validation.push("boom".to_owned());

        for _ in 0..2 {
            let fault = wait_scripted(&faults, timeout, &polls, &kept).unwrap_err();
            assert_eq!(fault.code, code::RENDER_DEVICE_LOST);
        }
        assert_eq!((polls.get(), kept.get()), (60, 1));
        assert_eq!(lock_faults(&faults).validation, ["boom"]);
    }

    #[test]
    fn a_wait_that_ends_leaves_no_fault_and_keeps_nothing() {
        let faults = Mutex::new(GpuFaults::default());
        let (polls, kept) = (Cell::new(0), Cell::new(0));

        let done = wait_scripted(&faults, || Ok(wgpu::PollStatus::QueueEmpty), &polls, &kept);
        assert!(matches!(done, Ok(Ok(()))), "{done:?}");
        let wrong = || Err(wgpu::PollError::WrongSubmissionIndex(2, 1));
        let failed = wait_scripted(&faults, wrong, &polls, &kept);
        assert!(
            matches!(failed, Ok(Err(wgpu::PollError::WrongSubmissionIndex(2, 1)))),
            "{failed:?}"
        );
        assert_eq!(kept.get(), 0);
        assert!(lock_faults(&faults).take().is_none());
    }

    #[test]
    fn a_failed_frame_is_reported_once_and_gives_way_to_its_causes() {
        let faults = Mutex::new(GpuFaults::default());
        let failed = Mutex::new(None);
        let symptom = || Some(Diagnostic::new(code::RENDER_READBACK_FAILED, "no bake"));
        let take = || take_over(&faults, &failed).map(|fault| fault.code);

        *failed.lock().unwrap() = symptom();
        assert_eq!(take(), Some(code::RENDER_READBACK_FAILED));
        assert_eq!(take(), None);

        *failed.lock().unwrap() = symptom();
        lock_faults(&faults).validation.push("boom".to_owned());
        assert_eq!(take(), Some(code::RENDER_GPU_ERROR));
        assert_eq!(take(), None, "the cause used up its symptom");

        *failed.lock().unwrap() = symptom();
        lock_faults(&faults).stalled = true;
        assert_eq!(take(), Some(code::RENDER_GPU_STALLED));
        assert_eq!(take(), Some(code::RENDER_GPU_STALLED));
    }

    #[test]
    fn a_stall_ranks_under_a_lost_device_and_over_validation_errors() {
        let mut faults = GpuFaults::default();
        faults.validation.push("boom".to_owned());
        faults.stalled = true;
        assert_eq!(faults.take().unwrap().code, code::RENDER_GPU_STALLED);
        faults.lost = Some("reset".to_owned());
        assert_eq!(faults.take().unwrap().code, code::RENDER_DEVICE_LOST);
    }
}

#[cfg(test)]
mod gpu_tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use crate::execute::Gpu;

    /// The real poll and target, with a second thread submitting small work until the wait is over.
    #[test]
    fn needs_gpu_a_wait_ends_while_another_thread_keeps_submitting() {
        let gpu = match Gpu::request() {
            Ok(gpu) => gpu,
            Err(diagnostic) => {
                ludion_core::require_gpu::skip_no_adapter(true);
                eprintln!("SKIPPED wait: no GPU adapter available: {diagnostic}");
                return;
            }
        };
        let submit_small = || {
            let encoder = gpu.device().create_command_encoder(&Default::default());
            gpu.submit(encoder.finish());
        };
        let over = AtomicBool::new(false);

        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..5_000 {
                    if over.load(Ordering::Acquire) {
                        break;
                    }
                    submit_small();
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
            submit_small();
            let waited = gpu.wait();
            over.store(true, Ordering::Release);
            assert!(matches!(waited, Ok(Ok(()))), "{waited:?}");
        });
    }
}
