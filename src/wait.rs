use std::io::{self, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::actions::Record as Claim;
use crate::actions::artifacts::ArtifactError;
use crate::actions::collect;
use crate::actions::observe::{Observer, Terminal};
use crate::github::ReadIssue;
use crate::journal::{Id, Journal};
use crate::output::{self, Error, Format, Record, WaitEnd};
use crate::status;

const POLL_INTERVAL: Duration = Duration::from_secs(12);
const INTERRUPT_INTERVAL: Duration = Duration::from_millis(100);

pub(crate) fn run(
    id: Id,
    timeout: Duration,
    format: Format,
    stdout: &mut impl Write,
    progress: &mut impl Write,
) -> io::Result<u8> {
    let Some(signal) = Interrupt::install() else {
        let record = Record::status_error(id, None, Error::WaitSignalUnavailable, None).into_wait();
        output::write(stdout, format, &record)?;
        return Ok(record.code());
    };
    run_with_clock(id, timeout, format, stdout, progress, &signal)
}

pub(crate) fn run_with_clock(
    id: Id,
    timeout: Duration,
    format: Format,
    stdout: &mut impl Write,
    progress: &mut impl Write,
    clock: &impl Clock,
) -> io::Result<u8> {
    report(format, stdout, progress, |update| {
        observe(
            id,
            &Timing::new(clock, timeout),
            Mode::Follow,
            || status::load(id),
            |record, initial| {
                if initial && !matches!(format, Format::Terminal) {
                    return Ok(());
                }
                update(record)
            },
        )
    })
}

pub(crate) fn for_agent(
    id: Id,
    timeout: Duration,
    journal: Journal,
    claim: Claim,
) -> io::Result<Record> {
    let Some(signal) = Interrupt::install() else {
        return Ok(Record::status_error(id, None, Error::WaitSignalUnavailable, None).into_wait());
    };
    observe(
        id,
        &Timing::new(&signal, timeout),
        Mode::Follow,
        || Ok((journal, claim)),
        |_, _| Ok(()),
    )
}

#[derive(Clone, Copy)]
enum Mode {
    Follow,
    Poll { initial: bool },
}

/// Read one attempt and collect its receipt if terminal. The batch owns the poll interval.
pub(crate) fn poll(
    id: Id,
    timing: &Timing<'_, impl Clock>,
    initial: bool,
    load: impl FnOnce() -> Result<(Journal, Claim), Error>,
) -> io::Result<Record> {
    observe(id, timing, Mode::Poll { initial }, load, |_, _| Ok(()))
}

fn observe(
    id: Id,
    timing: &Timing<'_, impl Clock>,
    mode: Mode,
    load: impl FnOnce() -> Result<(Journal, Claim), Error>,
    mut progress: impl FnMut(&Record, bool) -> io::Result<()>,
) -> io::Result<Record> {
    let record = match load() {
        Ok((journal, claim)) => match status::saved_binding(&journal, &claim) {
            Ok(binding) => {
                let mut record = status::bound(id, &claim, binding).into_wait();
                progress(&record, true)?;
                let observer = timing.remaining().and_then(|_| {
                    Observer::with_budget(&claim, binding, || timing.remaining().map(Some))
                });
                let end = match timing.remaining().and(observer) {
                    Ok(observer) => {
                        let end = follow(&observer, timing, mode, &mut record, |record| {
                            progress(record, false)
                        })?;
                        let end = match end {
                            WaitEnd::Terminal(Terminal::Completed) => {
                                let budget = || {
                                    timing
                                        .remaining()
                                        .map(Some)
                                        .map_err(|_| ArtifactError::TransportFailure)
                                };
                                match timing.remaining() {
                                    Ok(_) => {
                                        let result = collect::read(
                                            &journal,
                                            &claim,
                                            binding,
                                            &observer,
                                            record.receipt_producer(),
                                            &budget,
                                        );
                                        match timing.remaining() {
                                            Ok(_) => WaitEnd::Collected(result),
                                            Err(reason) => WaitEnd::Read(reason),
                                        }
                                    }
                                    Err(reason) => WaitEnd::Read(reason),
                                }
                            }
                            _ => end,
                        };
                        record.quota_exhausted = observer.exhausted();
                        end
                    }
                    Err(reason) => WaitEnd::Read(reason),
                };
                record.finish_wait(end)
            }
            Err(error) => {
                Record::status_error(id, Some(claim.repository().1.to_string()), error, None)
                    .into_wait()
            }
        },
        Err(error) => Record::status_error(id, None, error, None).into_wait(),
    };
    Ok(record)
}

pub(crate) fn report(
    format: Format,
    stdout: &mut impl Write,
    progress: &mut impl Write,
    follow: impl FnOnce(&mut dyn FnMut(&Record) -> io::Result<()>) -> io::Result<Record>,
) -> io::Result<u8> {
    let mut sequence = 1;
    let record = follow(&mut |record| match format {
        Format::Terminal => {
            output::wait_progress(progress, record)?;
            progress.flush()
        }
        Format::Json => Ok(()),
        Format::Jsonl => {
            output::event(stdout, sequence, "progress", record)?;
            sequence += 1;
            stdout.flush()
        }
    })?;
    match format {
        Format::Jsonl => output::event(stdout, sequence, "result", &record)?,
        _ => output::write(stdout, format, &record)?,
    }
    Ok(record.code())
}

fn follow(
    observer: &Observer<'_>,
    timing: &Timing<'_, impl Clock>,
    mode: Mode,
    record: &mut Record,
    mut progress: impl FnMut(&Record) -> io::Result<()>,
) -> io::Result<WaitEnd> {
    // A dispatch acknowledgement can precede visibility of the run and its jobs.
    // Retry only those reads, and only before the first verified timeline.
    let mut visibility_delays: &[u64] = match mode {
        Mode::Poll { initial: false } => &[],
        _ => &[1, 2, 4],
    };
    loop {
        let reply = observer.read(|| timing.remaining().map(Some));
        let mut timeline = match timing.remaining().and(reply) {
            Ok(timeline) => timeline,
            Err(ReadIssue::MissingOrInaccessible) if !observer.exhausted() => {
                let Some((&seconds, rest)) = visibility_delays.split_first() else {
                    return Ok(WaitEnd::Read(ReadIssue::MissingOrInaccessible));
                };
                visibility_delays = rest;
                if let Err(reason) = timing.pause_for(Duration::from_secs(seconds)) {
                    return Ok(WaitEnd::Read(reason));
                }
                continue;
            }
            Err(reason) => return Ok(WaitEnd::Read(reason)),
        };
        visibility_delays = &[];
        let terminal = match timeline.terminal() {
            Ok(terminal) => terminal,
            Err(reason) => return Ok(WaitEnd::Read(reason)),
        };
        timeline.jobs.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        if record.update_timeline(timeline) {
            progress(record)?;
        }
        if let Some(terminal) = terminal {
            return Ok(WaitEnd::Terminal(terminal));
        }
        if observer.exhausted() {
            return Ok(WaitEnd::Read(ReadIssue::RateLimited));
        }
        if matches!(mode, Mode::Poll { .. }) {
            return Ok(WaitEnd::Pending);
        }
        if let Err(reason) = timing.pause() {
            return Ok(WaitEnd::Read(reason));
        }
    }
}

pub(crate) trait Clock {
    fn now(&self) -> Instant;
    fn interrupted(&self) -> bool;
    fn sleep(&self, delay: Duration);
}

pub(crate) struct Timing<'a, C> {
    clock: &'a C,
    deadline: Instant,
}

impl<'a, C: Clock> Timing<'a, C> {
    pub(crate) fn new(clock: &'a C, timeout: Duration) -> Self {
        Timing {
            clock,
            deadline: clock.now() + timeout,
        }
    }

    pub(crate) fn remaining(&self) -> Result<Duration, ReadIssue> {
        if self.clock.interrupted() {
            return Err(ReadIssue::WaitInterrupted);
        }
        let remaining = self.deadline.saturating_duration_since(self.clock.now());
        if remaining.is_zero() {
            return Err(ReadIssue::WaitTimedOut);
        }
        Ok(remaining)
    }

    pub(crate) fn pause(&self) -> Result<(), ReadIssue> {
        let mut jitter = [0; 1];
        let _ = getrandom::fill(&mut jitter);
        self.pause_for(POLL_INTERVAL + Duration::from_millis(u64::from(jitter[0]) * 4))
    }

    pub(crate) fn pause_for(&self, delay: Duration) -> Result<(), ReadIssue> {
        let next = self.clock.now() + delay;
        loop {
            let remaining = self.remaining()?;
            let until_poll = next.saturating_duration_since(self.clock.now());
            if until_poll.is_zero() {
                return Ok(());
            }
            self.clock
                .sleep(remaining.min(until_poll).min(INTERRUPT_INTERVAL));
        }
    }
}

static INTERRUPTS: AtomicUsize = AtomicUsize::new(0);
static HANDLER: Mutex<Option<Handler>> = Mutex::new(None);

pub(crate) struct Interrupt(usize);

impl Clock for Interrupt {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn interrupted(&self) -> bool {
        INTERRUPTS.load(Ordering::Relaxed) != self.0
    }

    fn sleep(&self, delay: Duration) {
        std::thread::sleep(delay);
    }
}

struct Handler {
    previous: libc::sigaction,
    waiters: usize,
}

extern "C" fn interrupt(_: libc::c_int) {
    INTERRUPTS.fetch_add(1, Ordering::Relaxed);
}

impl Interrupt {
    pub(crate) fn install() -> Option<Self> {
        let mut handler = HANDLER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let start = INTERRUPTS.load(Ordering::Relaxed);
        if let Some(active) = &mut *handler {
            active.waiters += 1;
        } else {
            *handler = Some(Handler::install()?);
        }
        Some(Self(start))
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        let mut handler = HANDLER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(active) = &mut *handler {
            active.waiters -= 1;
            if active.waiters == 0 {
                *handler = None;
            }
        }
    }
}

impl Handler {
    fn install() -> Option<Self> {
        // The handler only touches a lock-free atomic.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            libc::sigemptyset(&mut action.sa_mask);
            action.sa_sigaction = interrupt as *const () as usize;
            let mut previous = std::mem::MaybeUninit::uninit();
            if libc::sigaction(libc::SIGINT, &action, previous.as_mut_ptr()) != 0 {
                return None;
            }
            Some(Self {
                previous: previous.assume_init(),
                waiters: 1,
            })
        }
    }
}

impl Drop for Handler {
    fn drop(&mut self) {
        unsafe { libc::sigaction(libc::SIGINT, &self.previous, std::ptr::null_mut()) };
    }
}
