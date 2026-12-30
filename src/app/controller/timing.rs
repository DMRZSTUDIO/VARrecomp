//! Time forecasts are advisory. Never used for disk admission or replacement.
use super::{Controller, JobKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const MIB: u128 = 1 << 20;
// Repack measurements assume backups are moved in place.
pub(super) const REPACK_TIMING_KEY: &str = "repack_timing_move";

/// Approximate bytes processed: input + write + two verification passes and
/// a fixed per-package setup cost. A backup rename doesn't copy the input.
pub(super) fn work(input: u64, output: u64) -> u128 {
    MIB + u128::from(input) + 3 * u128::from(output)
}

#[derive(Debug, Default, Copy, Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct RepackTiming {
    pub(super) samples: u32,
    micros_per_mib: u64,
}
impl RepackTiming {
    pub(super) fn load(payload: &Value) -> Self {
        payload
            .get(REPACK_TIMING_KEY)
            .and_then(|v| serde_json::from_value::<Self>(v.clone()).ok())
            .filter(|t| {
                (1..=64).contains(&t.samples) && (50..=30_000_000).contains(&t.micros_per_mib)
            })
            .unwrap_or_default()
    }
    pub(super) fn observe(&mut self, units: u128, elapsed: Duration) {
        if units == 0 || elapsed.is_zero() {
            return;
        }
        // Weight by volume and cap history to follow changes of disk/workload.
        let value = (elapsed.as_micros() * MIB / units).clamp(50, 30_000_000) as u64;
        let w = (units / MIB).clamp(1, 16) as u32;
        let total = self.samples + w;
        self.micros_per_mib = (self.micros_per_mib * u64::from(self.samples)
            + value * u64::from(w))
            / u64::from(total);
        self.samples = total.min(64);
    }
    fn rate(&self) -> u64 {
        // A cold start uses a conservative nominal 160 MiB/s effective throughput.
        if self.samples == 0 {
            6250
        } else {
            self.micros_per_mib
        }
    }
    fn duration(&self, units: u128, checks: usize, check_us: u64) -> Duration {
        estimate(units, self.rate(), checks, check_us)
    }
}

fn estimate(units: u128, rate: u64, checks: usize, check_us: u64) -> Duration {
    let us = units.saturating_mul(rate.into()) / MIB + checks as u128 * u128::from(check_us);
    Duration::from_micros(us.min(u64::MAX.into()) as u64)
}

/// One timestamped observation per second, independent of file count and FPS.
/// Only the aggregate cost of verified files survives the end of the job.
#[derive(Default)]
pub(super) struct Forecast {
    started: Option<Instant>,
    samples: VecDeque<(Instant, u128)>,
    rate: f64,
    verified: u128,
    elapsed: Duration,
    display: Option<(Instant, Duration)>,
}

impl Forecast {
    pub(super) fn start(&mut self, now: Instant, history: RepackTiming) {
        self.started = Some(now);
        self.rate = history.rate() as f64;
        self.samples.push_back((now, 0));
    }

    pub(super) fn record_success(&mut self, units: u128, elapsed: Duration) {
        self.verified += units;
        self.elapsed += elapsed;
    }

    pub(super) fn finish(&mut self, history: &mut RepackTiming) {
        history.observe(self.verified, self.elapsed);
        *self = Self::default();
    }

    fn update_rate(&mut self, now: Instant, done: u128) -> u64 {
        let Some(start) = self.started else {
            return RepackTiming::default().rate();
        };
        let age = now.saturating_duration_since(start).as_secs_f64();
        let delta = now.saturating_duration_since(self.samples.back().unwrap().0);
        if delta < Duration::from_secs(1) {
            return self.rate.round() as u64;
        }
        while self
            .samples
            .front()
            .is_some_and(|&(t, _)| now.saturating_duration_since(t) > Duration::from_secs(30))
        {
            self.samples.pop_front();
        }
        if done > 0 {
            let cumulative = done as f64 / age;
            let recent = self.samples.front().map_or(cumulative, |&(t, base)| {
                done.saturating_sub(base) as f64 / (now - t).as_secs_f64()
            });
            // Blend bytes/second, not per-file averages. A single slow item
            // cannot set the pace for the rest of a long batch.
            let speed = 0.4 * cumulative + 0.6 * recent;
            let target = (1e6 * MIB as f64 / speed).clamp(50., 30_000_000.);
            let seconds = delta.as_secs_f64().min(5.);
            let weight = (1. - (-seconds / 4.).exp()) * (age / 5.).min(1.);
            let limit = if age <= 10. { 0.15 } else { 0.04 } * self.rate * seconds;
            self.rate += ((target - self.rate) * weight).clamp(-limit, limit);
        }
        self.samples.push_back((now, done));
        self.rate.round() as u64
    }
}

impl Effort {
    fn credit(self, (stage, done, total): (&str, u64, u64)) -> u128 {
        let main = self.units;
        let portion = |units: u128| {
            if total == 0 {
                0
            } else {
                (units as f64 * (done.min(total) as f64 / total as f64)) as u128
            }
        };
        match stage {
            "repack" => portion(main / 2),
            "verify_index" => main / 2,
            "verify" => main / 2 + portion(main / 4),
            "hash" => main - main / 4 + portion(main / 4),
            "backup" => main,
            _ => 0,
        }
        .min(self.units)
    }
}

/// The worker already needs exact sizes for disk admission. Reuse those
/// numbers here; the UI never opens files or rescans a selection per frame.
#[derive(Default, Clone, Copy)]
struct Effort {
    units: u128,
    attempted: bool,
}

#[derive(Default)]
pub(super) struct Plan {
    files: VecDeque<Effort>,
    remaining: u128,
    total: u128,
    active_credit: u128,
}
impl Plan {
    pub(super) fn push(&mut self, units: u128) {
        self.files.push_back(Effort {
            units,
            attempted: units > 0,
        });
        self.remaining += units;
        self.total += units;
    }
    pub(super) fn push_file(&mut self, input: u64, output: u64) {
        self.push(work(input, output));
    }
    pub(super) fn push_failed(&mut self) {
        self.files.push_back(Effort {
            attempted: true,
            ..Effort::default()
        });
    }
    pub(super) fn needs_repack(&self) -> bool {
        self.files.front().is_some_and(|v| v.attempted)
    }
    pub(super) fn advance(&mut self) {
        if let Some(done) = self.files.pop_front() {
            self.remaining -= done.units;
            self.active_credit = 0;
        }
    }
}
impl Controller {
    /// Reuse the forecast's work estimate, including progress within a
    /// single large file. Changing ETA rates cannot make the line grow.
    pub(in crate::app) fn mascot_remaining_fraction(&self) -> f32 {
        let left = self.plan.remaining.saturating_sub(self.plan.active_credit);
        (left as f64 / self.plan.total.max(1) as f64) as f32
    }
    pub fn estimate_repack(&self) -> Option<Duration> {
        self.estimate_including_checks(self.selected.len())
    }
    fn estimate_including_checks(&self, checks: usize) -> Option<Duration> {
        if self.selected.is_empty() || self.backup_names_unknown {
            return None;
        }
        let units = self.cached_effort.get().unwrap_or_else(|| {
            let sum = self
                .selected
                .iter()
                .filter_map(|name| self.records.get(name))
                .filter(|r| r.fully_stored != Some(true) && (self.clear_readonly || !r.read_only))
                .map(|r| {
                    work(
                        r.fingerprint.size,
                        r.estimated_size.unwrap_or(r.fingerprint.size),
                    )
                })
                .sum();
            self.cached_effort.set(Some(sum));
            sum
        });
        Some(self.repack_timing.duration(units, checks, self.check_us()))
    }
    fn check_us(&self) -> u64 {
        if self.calculation_timing.samples == 0 {
            super::INITIAL_CALCULATION_US_PER_FILE
        } else {
            self.calculation_timing.micros_per_file
        }
    }
    pub fn repack_remaining(&mut self) -> Option<Duration> {
        self.remaining_at(Instant::now())
    }
    fn remaining_at(&mut self, now: Instant) -> Option<Duration> {
        if self.job_kind != Some(JobKind::Repack) || self.stopping() {
            return None;
        }
        if self.total > 0 && self.completed >= self.total {
            return Some(Duration::ZERO);
        }
        let snapshot = self.current_progress();
        let plan = &mut self.plan;
        if let Some(active) = plan.files.front() {
            // Across phase changes and lagging UI events a snapshot may be
            // blank. Retain this file's progress until its result arrives.
            plan.active_credit = plan.active_credit.max(active.credit(snapshot));
        }
        if let Some((time, shown)) = self.forecast.display
            && now.saturating_duration_since(time) < Duration::from_secs(1)
        {
            return Some(shown);
        }
        let value = if plan.files.is_empty() {
            let checked = if snapshot.0 == "preflight" {
                snapshot.1.min(snapshot.2) as usize
            } else {
                0
            };
            self.estimate_including_checks(self.selected.len().saturating_sub(checked))?
        } else {
            let left = plan.remaining.saturating_sub(plan.active_credit);
            let processed = self.forecast.verified + plan.active_credit;
            let rate = self.forecast.update_rate(now, processed);
            // Preflight has already scanned every selected package. The
            // measured repack rate includes per-file setup and verification.
            estimate(left, rate, 0, 0)
        };
        self.forecast.display = Some((now, value));
        Some(value)
    }
}

#[test]
fn timing_bounds_and_plan() {
    let mut rate = RepackTiming::default();
    let cost = work(10 << 20, 30 << 20);
    assert_eq!(cost, 101 * MIB);
    assert!(cost > work(10 << 20, 10 << 20));
    rate.observe(cost, Duration::from_secs(2));
    assert!((rate.duration(cost, 0, 0).as_secs_f32() - 2.).abs() < 0.01);
    assert_eq!(
        rate,
        RepackTiming::load(&serde_json::json!({(REPACK_TIMING_KEY): rate}))
    );
    assert_eq!(
        RepackTiming::load(&serde_json::json!({"repack_timing": rate})),
        RepackTiming::default()
    );
    assert_eq!(
        RepackTiming::load(
            &serde_json::json!({(REPACK_TIMING_KEY):{"samples":1,"micros_per_mib":0}})
        ),
        RepackTiming::default()
    );
    let mut plan = Plan::default();
    plan.push(cost);
    plan.push(0);
    assert!(plan.needs_repack());
    plan.advance();
    assert!(!plan.needs_repack());
    assert_eq!(plan.remaining, 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{progress, state::StateStore};

    #[test]
    fn a_finished_preflight_is_not_charged_again_for_ten_thousand_files() {
        let temp = tempfile::tempdir().unwrap();
        let mut c = Controller::new(StateStore::new(temp.path().to_owned()), false);
        c.job_kind = Some(JobKind::Repack);
        c.total = 10_000;
        let t = Instant::now();
        for i in 0..c.total {
            c.selected.insert(format!("fixture{i}"));
            c.plan.push(MIB);
        }
        let plan = std::mem::take(&mut c.plan);
        c.cached_effort.set(Some(plan.remaining));
        let _sink = c.progress.install();
        progress::begin("preflight", c.total as u64);
        progress::advance(c.total as u64);
        let checked = c.remaining_at(t).unwrap();
        assert_eq!(checked, Duration::from_millis(62_500));
        c.plan = plan;
        c.forecast.start(t, c.repack_timing);
        assert_eq!(c.remaining_at(t + Duration::from_secs(1)), Some(checked));
    }

    #[test]
    fn progress_credit_survives_output_directory_scan_and_lag() {
        let temp = tempfile::tempdir().unwrap();
        let mut c = Controller::new(StateStore::new(temp.path().to_owned()), false);
        c.job_kind = Some(JobKind::Repack);
        c.total = 1;
        c.current_file = "synthetic.var".into();
        c.plan.push(3200 * MIB);
        let t = Instant::now();
        c.forecast.start(t, c.repack_timing);
        let _scope = c.progress.install();
        c.progress.start_task(1);
        progress::begin("repack", 100);
        assert_eq!(c.remaining_at(t), Some(Duration::from_secs(20)));
        assert_eq!(c.mascot_remaining_fraction(), 1.0);
        progress::advance(10);
        assert_eq!(
            c.remaining_at(t + Duration::from_millis(999)),
            Some(Duration::from_secs(20))
        );
        assert_eq!(c.mascot_remaining_fraction(), 0.95);
        assert_eq!(
            c.remaining_at(t + Duration::from_secs(1)),
            Some(Duration::from_secs(19))
        );
        // No UI sample at the end of writing: the next phase itself must
        // carry forward half of the work, before the first payload byte.
        progress::begin("verify_index", 100);
        assert_eq!(
            c.remaining_at(t + Duration::from_secs(10)),
            Some(Duration::from_secs(10))
        );
        progress::begin("verify", 100);
        progress::advance(50);
        c.remaining_at(t + Duration::from_millis(10_500));
        c.progress.start_task(2);
        c.remaining_at(t + Duration::from_secs(11));
        assert_eq!(c.plan.active_credit, 2000 * MIB);
        assert_eq!(c.mascot_remaining_fraction(), 0.375);
        c.completed = 1;
        assert_eq!(
            c.remaining_at(t + Duration::from_secs(11)),
            Some(Duration::ZERO)
        );
        c.job_kind = None;
        assert_eq!(c.remaining_at(t + Duration::from_secs(11)), None);
    }

    #[test]
    fn thirty_second_history_damps_a_slow_file_but_tracks_sustained_change() {
        let mut f = Forecast::default();
        let t = Instant::now();
        f.start(t, RepackTiming::default());
        let mut done = 0;
        for sec in 1..=90 {
            let speed = if sec <= 30 { 160 } else { 80 };
            done += speed * MIB;
            let rate = f.update_rate(t + Duration::from_secs(sec), done);
            if sec == 31 {
                // A single half-speed second changes a ten-minute forecast
                // by < 3 s, not the old per-file jump of up to two minutes.
                let delta = estimate(96000 * MIB, rate, 0, 0).abs_diff(Duration::from_secs(600));
                assert!(delta < Duration::from_secs(3), "{delta:?}");
            }
            if sec == 90 {
                assert!((10400..12500).contains(&rate), "{rate}");
            }
            assert!(f.samples.len() <= 31);
        }
    }

    #[test]
    fn output_verification_and_backup_do_not_undo_completed_work() {
        for backup in [false, true] {
            let mut plan = Plan::default();
            plan.push_file(256 << 20, 400 << 20);
            let entry = plan.files[0];
            let mut last = 0;
            for stage in [
                "inspect",
                "repack",
                "verify_index",
                "verify",
                "hash",
                "backup",
            ] {
                if !backup && stage == "backup" {
                    break;
                }
                for percent in 0..=100 {
                    let done = entry.credit((stage, percent, 100));
                    assert!(done >= last && done <= entry.units);
                    last = done;
                }
            }
            assert_eq!(last, entry.units);
        }
    }
}
