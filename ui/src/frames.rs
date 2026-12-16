use gpui::profiler::{
    FRAME_BUDGET_FLOOR, FrameTiming, PresentTiming,
    journal::{ForegroundEvent as Event, ForegroundJournalEntry as Entry, IntervalBoundary},
};
use serde_json::json;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(250);
const REPORT_INTERVAL: Duration = Duration::from_secs(60);

pub(super) fn start(cx: &gpui::App) {
    let mut collector = cx.foreground_journal().collector();
    let (shutdown, requests) = mpsc::sync_channel::<async_channel::Sender<()>>(1);
    if let Err(error) = std::thread::Builder::new()
        .name("frame-monitor".into())
        .spawn(move || {
            let mut monitor = Monitor::default();
            loop {
                let done = match requests.recv_timeout(POLL) {
                    Ok(done) => Some(done),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                for entry in collector.collect_unseen().entries {
                    monitor.observe(entry);
                }
                monitor.report(Instant::now());
                if let Some(done) = done {
                    let _ = done.try_send(());
                    break;
                }
            }
        })
    {
        eprintln!("Could not start frame monitor: {error}");
        return;
    }
    cx.on_app_quit(move |_| {
        let (done, finished) = async_channel::bounded(1);
        let _ = shutdown.try_send(done);
        async move {
            let _ = finished.recv().await;
        }
    })
    .detach();
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1_000.0
}

#[derive(Default)]
struct Bucket<T> {
    last_report: Option<Instant>,
    pending: T,
}

impl<T: Default> Bucket<T> {
    fn take(&mut self, now: Instant, affected: bool) -> Option<T> {
        if !affected
            || self
                .last_report
                .is_some_and(|last| now.duration_since(last) < REPORT_INTERVAL)
        {
            return None;
        }
        self.last_report = Some(now);
        Some(std::mem::take(&mut self.pending))
    }
}

#[derive(Default)]
struct Overruns {
    count: u64,
    worst: Duration,
}

impl Overruns {
    fn record(&mut self, elapsed: Duration) {
        if elapsed > FRAME_BUDGET_FLOOR {
            self.count += 1;
            self.worst = self.worst.max(elapsed);
        }
    }
}

#[derive(Default)]
struct Animation {
    dips: Overruns,
    frames: u64,
    draws: u64,
    elapsed: Duration,
    draw: Duration,
    submit: Duration,
    blocked: Duration,
    refresh: Duration,
}

#[derive(Default)]
struct Rendering {
    work: Overruns,
    draws: Overruns,
    submits: Overruns,
    blocked: Duration,
}

#[derive(Default)]
struct Monitor {
    animation: Bucket<Animation>,
    render: Bucket<Rendering>,
    tasks: Bucket<Overruns>,
    inputs: Bucket<Overruns>,
    lost: Bucket<u64>,
}

impl Monitor {
    fn observe(&mut self, entry: Entry) {
        match entry {
            Entry::Boundary(IntervalBoundary::Presented(p)) => {
                self.present(&p.presentation, Some(&p.frame));
            }
            Entry::Event(Event::Present(p)) => self.present(&p, None),
            Entry::Event(Event::Draw(frame)) => {
                self.render.pending.draws.record(frame.draw_duration());
            }
            Entry::Event(Event::TaskPoll(task)) => self.tasks.pending.record(task.poll_duration()),
            Entry::Event(Event::Input(input)) => {
                self.inputs
                    .pending
                    .record(input.end.duration_since(input.start));
            }
            Entry::Discontinuity { lost } => self.lost.pending += lost,
            _ => {}
        }
    }

    fn present(&mut self, timing: &PresentTiming, frame: Option<&FrameTiming>) {
        let submit = timing.present_duration();
        let render = &mut self.render.pending;
        render.submits.record(submit);
        let mut blocked = Duration::ZERO;
        if let Some(frame) = frame {
            // Without a platform signal the wait since invalidation can include idle time.
            let draw = frame.draw_duration();
            let work = frame.work(timing.present_start).unwrap_or(draw);
            render.work.record(work);
            if let Some(start) = frame.work_start() {
                blocked = frame.draw_start.saturating_duration_since(start);
            }
            if work > FRAME_BUDGET_FLOOR || submit > FRAME_BUDGET_FLOOR {
                render.work.worst = render.work.worst.max(work);
                render.draws.worst = render.draws.worst.max(draw);
                render.submits.worst = render.submits.worst.max(submit);
                render.blocked = render.blocked.max(blocked);
            }
        }
        if let Some(interval) = timing.animation_interval {
            let animation = &mut self.animation.pending;
            animation.frames += 1;
            animation.draws += u64::from(frame.is_some());
            animation.elapsed += interval;
            if interval > FRAME_BUDGET_FLOOR && interval > animation.dips.worst {
                animation.draw = frame.map(FrameTiming::draw_duration).unwrap_or_default();
                animation.submit = submit;
                animation.blocked = blocked;
                animation.refresh = frame.and_then(|f| f.refresh_interval).unwrap_or_default();
            }
            animation.dips.record(interval);
        }
    }

    fn report(&mut self, now: Instant) {
        if let Some(a) = self
            .animation
            .take(now, self.animation.pending.dips.count > 0)
        {
            crate::telemetry::slow(
                "UI animation below 120 FPS",
                json!({
                    "dips": a.dips.count,
                    "active_intervals": a.frames,
                    "redrawn_frames": a.draws,
                    "mean_submission_fps": a.frames as f64 / a.elapsed.as_secs_f64(),
                    "worst_interval_ms": ms(a.dips.worst),
                    "lowest_fps": 1.0 / a.dips.worst.as_secs_f64(),
                    "draw_ms": ms(a.draw),
                    "submit_ms": ms(a.submit),
                    "blocked_ms": ms(a.blocked),
                    "refresh_interval_ms": ms(a.refresh),
                }),
            );
        }
        let r = &self.render.pending;
        let slow = r.work.count > 0 || r.draws.count > 0 || r.submits.count > 0;
        if let Some(r) = self.render.take(now, slow) {
            crate::telemetry::slow(
                "Slow UI rendering",
                json!({
                    "work_overruns": r.work.count,
                    "draw_overruns": r.draws.count,
                    "submit_overruns": r.submits.count,
                    "worst_work_ms": ms(r.work.worst),
                    "worst_draw_ms": ms(r.draws.worst),
                    "worst_submit_ms": ms(r.submits.worst),
                    "worst_blocked_ms": ms(r.blocked),
                }),
            );
        }
        for (name, samples) in [
            ("Slow UI foreground task", &mut self.tasks),
            ("Slow UI input dispatch", &mut self.inputs),
        ] {
            if let Some(s) = samples.take(now, samples.pending.count > 0) {
                crate::telemetry::slow(name, json!({"overruns": s.count, "worst_ms": ms(s.worst)}));
            }
        }
        if let Some(lost) = self.lost.take(now, self.lost.pending > 0) {
            crate::telemetry::slow(
                "UI profiler journal overflow",
                json!({"lost_entries": lost}),
            );
        }
    }
}
