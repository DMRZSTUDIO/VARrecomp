//! One 16px factory for the whole repack. File events never queue up for playback.
use super::controller::MascotStatus;
use eframe::egui::{self, Color32, Rect, epaint::Mesh, pos2};
use std::time::{Duration, Instant};

const STEP: Duration = Duration::from_millis(40);
const ENTER: usize = 8;
const MIN_WORK: usize = 3;
const NORMAL_WORK: usize = 17;
const POP: usize = 5;
const FLEX: usize = 12;
const WINDUP: usize = 3;
const DASH: usize = POP + FLEX + WINDUP;
const EXIT: usize = DASH + 5;
const FIXED: usize = ENTER + EXIT;
const NORMAL: usize = FIXED + NORMAL_WORK;
const WIDTH: usize = 283;
const HEIGHT: usize = 16;
const CENTER: i32 = 142;
const OUTLET: i32 = CENTER + 26;
const SPACING: i32 = 21;
const LINE: usize = 5;

#[derive(Clone, Copy)]
pub(super) struct Job {
    pub run: u64,
    pub status: MascotStatus,
    pub eta: Option<Duration>,
    pub remaining: f32,
}

// Choose the nearest number of full cycles, then adjust just the gears.
// Re-evaluate at the next entrance, never rescale a pose already in flight.
fn work_frames(eta: Option<Duration>) -> usize {
    let Some(left) = eta else { return NORMAL_WORK };
    let frames = left.as_secs_f64() / STEP.as_secs_f64();
    let repeats = (frames / NORMAL as f64).round().max(1.);
    ((frames / repeats).round() as usize)
        .saturating_sub(FIXED)
        .max(MIN_WORK)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Enter(usize),
    Work(usize),
    Exit(usize),
}

struct Cycle {
    start: Instant,
    work: usize,
}
impl Cycle {
    fn phase(&self, frame: usize) -> Option<Phase> {
        if frame < ENTER {
            Some(Phase::Enter(frame))
        } else if frame < ENTER + self.work {
            Some(Phase::Work(frame - ENTER))
        } else {
            let age = frame - ENTER - self.work;
            (age < EXIT).then_some(Phase::Exit(age))
        }
    }
}

#[derive(Default)]
pub(super) struct Mascot {
    seen: Option<u64>,
    cycle: Option<Cycle>,
    #[cfg(feature = "synthetic-fixtures")]
    preview: Option<Phase>,
}

impl Mascot {
    pub(super) fn hide(&mut self, run: u64) {
        // Do not replay completed work when a hidden window reopens.
        self.seen = Some(run);
        self.cycle = None;
    }

    #[cfg(feature = "synthetic-fixtures")]
    pub(super) fn preview(&mut self, page: &str) {
        self.preview = Some(match page {
            "queue" => Phase::Work(4),
            "dash" => Phase::Exit(DASH + 1),
            "flex" => Phase::Exit(8),
            _ => unreachable!(),
        });
    }

    // Absolute elapsed time keeps the launch independent of repaint rate.
    // A very fast batch can arrive already finished, even on the first paint.
    fn advance(&mut self, now: Instant, job: Job) -> Option<(Phase, Duration)> {
        use MascotStatus::*;
        if matches!(job.status, Idle | Failed) {
            self.hide(job.run);
            return None;
        }
        if self.seen != Some(job.run) || (self.cycle.is_none() && job.status == Running) {
            self.seen = Some(job.run);
            self.cycle = Some(Cycle {
                start: now,
                work: work_frames(job.eta),
            });
        }
        let cycle = self.cycle.as_mut()?;
        let elapsed = now.saturating_duration_since(cycle.start);
        let frame = (elapsed.as_nanos() / STEP.as_nanos()) as usize;
        if job.status == Succeeded {
            // End the current machine dwell early if necessary. Once the door
            // opens its timestamp cannot change, even on a late result.
            // A result between paints must not consume part of the first pop.
            let boundary = elapsed.as_nanos().div_ceil(STEP.as_nanos()) as usize;
            cycle.work = cycle.work.min(boundary.saturating_sub(ENTER).max(MIN_WORK));
        }
        if let Some(phase) = cycle.phase(frame) {
            return Some((phase, STEP * (frame as u32 + 1) - elapsed));
        }
        if job.status == Succeeded {
            self.cycle = None;
            return None;
        }
        // Never run catch-up loops on wake or accumulate a backlog.
        *cycle = Cycle {
            start: now,
            work: work_frames(job.eta),
        };
        Some((Phase::Enter(0), STEP))
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, rect: Rect, job: Job) {
        if rect.width() < 96.0
            || rect.height() < HEIGHT as f32
            || !ui.is_rect_visible(rect)
            || ui.input(|i| i.viewport().minimized == Some(true))
        {
            self.hide(job.run);
            return;
        }
        let Some((phase, delay)) = self.advance(Instant::now(), job) else {
            return;
        };
        #[cfg(feature = "synthetic-fixtures")]
        let phase = self.preview.unwrap_or(phase);
        let remaining = if job.status == MascotStatus::Running {
            job.remaining
        } else {
            0.
        };
        let mesh = Stage::draw(phase, remaining, rect.width()).mesh(rect, ui.pixels_per_point());
        ui.painter().with_clip_rect(rect).add(mesh);
        ui.ctx().request_repaint_after(delay);
    }
}

// Half sprites mirrored at the tape seam. Integer pixel grid at 1x.
const HERO: &[&[u8]] = &[
    b"....lllt",
    b"....lllt",
    b".pp.yyyt",
    b".aa.yyyy",
    b"aa..kyyy",
    b"aa..ykky",
    b"aapaykky",
    b"aaaayyyy",
    b".aaayyyy",
    b"..aayyyy",
    b"....yyyy",
    b"....yyyy",
    b"....yyyy",
];
const IDLE: &[&[u8]] = &[
    b"...llt", b"..lllt", b"..yyyt", b"..yyyy", b"aaykky", b"a.yyyy", b"a.yyyy", b"a..yyy",
    b"a.....", b"aa....",
];
const WIDE: &[&[u8]] = &[
    b"...llt", b"..lllt", b"..yyyt", b"..yyyy", b"aaykky", b"a.ykky", b"a.ykky", b"a.yyyy",
    b"a..yyy", b"a.....", b"aa....",
];
struct Stage([[u8; WIDTH]; HEIGHT]);

impl Stage {
    fn empty() -> Self {
        Self([[0; WIDTH]; HEIGHT])
    }

    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, ink: u8) {
        let left = x.clamp(0, WIDTH as i32) as usize;
        let right = (x + w).clamp(0, WIDTH as i32) as usize;
        for row in y.max(0)..(y + h).min(HEIGHT as i32) {
            self.0[row as usize][left..right].fill(ink);
        }
    }

    fn pose(&mut self, rows: &[&[u8]], x: i32, up: i32) {
        let top = HEIGHT as i32 - up - rows.len() as i32;
        for (y, row) in rows.iter().enumerate() {
            for (i, &ink) in row.iter().rev().enumerate() {
                if ink != b'.' {
                    let y = top + y as i32;
                    self.rect(x - 1 - i as i32, y, 1, 1, ink);
                    self.rect(x + i as i32, y, 1, 1, ink);
                }
            }
        }
    }

    fn puff(&mut self, x: i32, y: i32, r: i32) {
        if r > 0 {
            self.rect(x - r, y - r + 1, r * 2 + 1, r * 2 - 1, b'*');
            self.rect(x - r + 1, y - r, r * 2 - 1, 1, b'*');
            self.rect(x - r + 1, y + r, r * 2 - 1, 1, b'p');
        }
    }

    fn draw(phase: Phase, remaining: f32, width: f32) -> Self {
        let mut stage = Self::empty();
        let half = (width.min(WIDTH as f32) / 2.) as i32;
        let slots = ((half - 10) / SPACING - 1).clamp(0, LINE as i32);
        let waiting = (remaining.clamp(0., 1.) * slots as f32).ceil() as i32;
        let enter = match phase {
            Phase::Enter(t) => t,
            _ => ENTER,
        };
        // The leading carton disappears behind the intake. The gear housing
        // is painted on top so the squashed carton never shows through it.
        for i in 0..=waiting {
            if i == 0 && enter == ENTER {
                continue;
            }
            let t = enter as f32 / ENTER as f32;
            let advance = (SPACING as f32 * t * t * (3. - 2. * t)).round() as i32;
            let x = CENTER - 5 - SPACING * (i + 1) + advance;
            let startled = matches!(phase, Phase::Exit(age) if (1..=4).contains(&age));
            let lift = if startled {
                2
            } else {
                i32::from((2..=5).contains(&enter))
            };
            stage.pose(if startled { WIDE } else { IDLE }, x, lift + 2);
        }
        stage.factory(phase);
        if let Phase::Exit(age) = phase {
            if age < DASH {
                stage.reveal(age)
            } else {
                stage.dash(age - DASH)
            }
        }
        stage
    }

    fn factory(&mut self, phase: Phase) {
        let spin = match phase {
            Phase::Work(t) => Some(t / 2),
            _ => None,
        };
        let x = CENTER - 10;
        let raised = i32::from(spin.is_some_and(|i| i % 2 == 1));
        // Intake, outlet, recessed housing, two feet and a status lamp.
        self.rect(x - 3, 6, 26, 8, b'd');
        self.rect(x - 3, 7, 26, 5, b'a');
        self.rect(x - 2, 7, 24, 6, b'v');
        self.rect(x, 4, 20, 11, b'd');
        self.rect(x + 1, 3 - raised, 18, 11 + raised, b'v');
        self.rect(x + 1, 3 - raised, 18, 1, b'p');
        self.rect(
            x + 7,
            1 - raised,
            6,
            2,
            if spin.is_some() { b'g' } else { b'y' },
        );
        for side in [x + 2, x + 16] {
            self.rect(side, 5, 2, 1, b'a');
            self.rect(side, 12, 2, 1, b'd');
            self.rect(side - 1, 15, 4, 1, b'a');
        }
        // Six teeth alternate between two orientations on a 10x10 grid.
        let gear: &[&[u8]] = if raised == 0 {
            &[
                b"....##....",
                b"...####...",
                b".########.",
                b"####..####",
                b".##....##.",
                b".##....##.",
                b"####..####",
                b".########.",
                b"...####...",
                b"....##....",
            ]
        } else {
            &[
                b"..#....#..",
                b"..######..",
                b"..######..",
                b".###..###.",
                b"###....###",
                b"###....###",
                b".###..###.",
                b"..######..",
                b"..######..",
                b"..#....#..",
            ]
        };
        for (y, row) in gear.iter().enumerate() {
            for (x, ink) in row.iter().enumerate() {
                if *ink == b'#' {
                    self.rect(CENTER - 5 + x as i32, 4 + y as i32, 1, 1, b'h');
                }
            }
        }
        if raised != 0 {
            for dir in [-1, 1] {
                self.rect(CENTER + 12 * dir, 2, 1, 2, b'p');
                self.rect(CENTER + 13 * dir, 1, 1, 1, b'p');
            }
        }
    }

    fn reveal(&mut self, age: usize) {
        if age >= 2 {
            let lift = [2, 3, 2, 1, 0].get(age - 2).copied().unwrap_or(1);
            self.pose(
                HERO,
                OUTLET - (age + 1).saturating_sub(POP + FLEX) as i32 * 2,
                lift,
            );
        }
        if age < POP {
            let r = [2., 4., 5., 6., 7.][age];
            let size = [2, 3, 3, 2, 1][age];
            match age {
                0 => self.puff(OUTLET - 8, 9, 3),
                1 | 2 => self.puff(OUTLET, 8, 5),
                _ => {}
            }
            for j in 0..8 {
                let (s, c) = ((j as f32 + 0.5) * std::f32::consts::FRAC_PI_4).sin_cos();
                let y = if age == 0 { 11 } else { 8 };
                self.puff(
                    OUTLET + (c * r).round() as i32,
                    y + (s * 0.86 * r).round() as i32,
                    size,
                );
                if age >= 2 {
                    self.rect(
                        OUTLET + (c * (r + 4.)).round() as i32,
                        8 + (s * 7.).round() as i32,
                        1,
                        1,
                        if j % 2 == 1 { b'*' } else { b'y' },
                    );
                }
            }
        }
        for (offset, x, y) in [(4, -9, 3), (7, 9, 4), (11, -10, 9)] {
            if (offset..offset + 4).contains(&age) {
                let r = [1, 2, 1, 1][age - offset];
                self.rect(OUTLET + x - r, y, 2 * r + 1, 1, b'y');
                self.rect(OUTLET + x, y - r, 1, 2 * r + 1, b'y');
                self.rect(OUTLET + x, y, 1, 1, b'*');
            }
        }
    }

    fn dash(&mut self, k: usize) {
        // Exactly three 40ms exposures, no running pose or vertical bounce.
        if k < 5 {
            let x = [182, 218, 269, 321, 361][k];
            let tail = [164, 176, 202, 231, 267][k];
            for (y, offset, ink) in [(4, 8, b'p'), (7, 0, b'y'), (10, 5, b'p')] {
                let left = tail + offset;
                self.rect(left, y, x - 7 - left, 1, ink);
            }
            if k < 3 {
                self.pose(HERO, x, 1);
                for d in [-1, 1] {
                    self.rect(165 - 2 * k as i32, 7 + 5 * d, 2, 1, b'y');
                    self.rect(163 - 2 * k as i32, 7 + 6 * d, 2, 1, b'*');
                }
            }
        }
        let t = k as i32;
        for (dx, dy, r) in [(0, 0, 3), (-5, -3, 2), (-4, 3, 2)] {
            self.puff(166 + dx - t, 8 + dy - t / 3, r - (t - 2).abs() / 2);
        }
    }

    // Merge solid rectangles, submit one mesh, and snap both edges to physical
    // pixels. Separate antialiased 1-point shapes blur the face at 125% DPI.
    fn mesh(&self, lane: Rect, scale: f32) -> Mesh {
        let origin = lane.center() - egui::vec2(WIDTH as f32, HEIGHT as f32) * 0.5;
        let snap = |p: f32| (p * scale).round() / scale;
        let mut mesh = Mesh::default();
        mesh.reserve_vertices(256 * 4);
        mesh.reserve_triangles(256 * 2);
        let mut pixels = self.0;
        for j in 0..HEIGHT {
            let row = pixels[j];
            let y = origin.y + j as f32;
            let mut x = 0;
            for run in row.chunk_by(|a, b| a == b) {
                let left = x;
                x += run.len();
                let color = match run[0] {
                    b'v' => Color32::from_rgb(113, 82, 178),
                    b'd' => Color32::from_rgb(73, 54, 117),
                    b'h' => Color32::from_rgb(231, 222, 255),
                    b'g' => Color32::from_rgb(124, 240, 127),
                    b'l' => Color32::from_rgb(255, 226, 136),
                    b't' => Color32::from_rgb(233, 102, 19),
                    b'y' => Color32::from_rgb(255, 202, 43),
                    b'k' => Color32::from_rgb(37, 20, 42),
                    b'a' => Color32::from_rgb(162, 155, 255),
                    b'*' => Color32::from_rgb(255, 241, 188),
                    b'p' => Color32::from_rgb(175, 169, 255),
                    _ => continue,
                };
                let mut bottom = y + 1.;
                for next in &mut pixels[j + 1..] {
                    if next[left..x] != *run {
                        break;
                    }
                    next[left..x].fill(0);
                    bottom += 1.;
                }
                mesh.add_colored_rect(
                    Rect::from_min_max(
                        pos2(snap(origin.x + left as f32), snap(y)),
                        pos2(snap(origin.x + x as f32), snap(bottom)),
                    ),
                    color,
                );
            }
        }
        mesh
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MascotStatus::*;

    fn job(status: MascotStatus, millis: u64) -> Job {
        Job {
            run: 1,
            status,
            eta: Some(Duration::from_millis(millis)),
            remaining: 1.,
        }
    }

    fn at(m: &mut Mascot, start: Instant, frame: usize, job: Job) -> Option<Phase> {
        m.advance(start + STEP * frame as u32, job).map(|v| v.0)
    }

    #[test]
    fn only_factory_dwell_and_cycle_count_follow_eta() {
        assert_eq!(work_frames(None), NORMAL_WORK);
        assert_eq!(work_frames(Some(Duration::MAX)), NORMAL_WORK);
        for (ms, length) in [
            (0, 36),
            (500, 36),
            (1500, 38),
            (2000, 50),
            (2400, 60),
            (3600, 45),
            (5000, 42),
            (30000, 50),
        ] {
            let mut m = Mascot::default();
            let start = Instant::now();
            let j = job(Running, ms);
            for f in 0..length {
                let phase = at(&mut m, start, f, j);
                let expected = if f < 8 {
                    Phase::Enter(f)
                } else if f < length - 25 {
                    Phase::Work(f - 8)
                } else {
                    Phase::Exit(f + 25 - length)
                };
                assert_eq!(phase, Some(expected), "{ms} ms frame {f}");
            }
            assert_eq!(at(&mut m, start, length, j), Some(Phase::Enter(0)));
        }
        assert_eq!(STEP * EXIT as u32, Duration::from_secs(1));
        assert_eq!(STEP * FLEX as u32, Duration::from_millis(480));
    }

    #[test]
    fn estimate_changes_only_apply_at_the_next_intake() {
        let t = Instant::now();
        let mut m = Mascot::default();
        let long = job(Running, 2400);
        let short = job(Running, 100);
        assert_eq!(at(&mut m, t, 0, long), Some(Phase::Enter(0)));
        assert_eq!(at(&mut m, t, 34, short), Some(Phase::Work(26)));
        assert_eq!(at(&mut m, t, 35, short), Some(Phase::Exit(0)));
        assert_eq!(at(&mut m, t, 59, short), Some(Phase::Exit(24)));
        assert_eq!(at(&mut m, t, 60, short), Some(Phase::Enter(0)));
        assert_eq!(at(&mut m, t, 71, long), Some(Phase::Exit(0)));
    }

    #[test]
    fn finish_at_any_phase_preserves_entrance_and_every_exit_frame_once() {
        for result in 0..=50 {
            let t = Instant::now();
            let mut m = Mascot::default();
            let mut entrance = vec![];
            let mut exit = vec![];
            for f in 0..120 {
                let j = job(if f < result { Running } else { Succeeded }, 2000);
                match at(&mut m, t, f, j) {
                    Some(Phase::Enter(a)) => entrance.push(a),
                    Some(Phase::Exit(a)) => exit.push(a),
                    _ => {}
                }
            }
            assert_eq!(entrance, (0..ENTER).collect::<Vec<_>>());
            assert_eq!(exit, (0..EXIT).collect::<Vec<_>>());
            assert!(m.cycle.is_none());
        }
    }

    #[test]
    fn result_between_frames_does_not_cut_the_first_pop_short() {
        let t = Instant::now();
        let mut m = Mascot::default();
        let done = job(Succeeded, 0);
        m.advance(t, job(Running, 2400));
        for ms in [961, 999] {
            assert_eq!(
                m.advance(t + Duration::from_millis(ms), done),
                Some((Phase::Work(16), Duration::from_millis(1000 - ms)))
            );
        }
        assert_eq!(
            m.advance(t + Duration::from_secs(1), done),
            Some((Phase::Exit(0), STEP))
        );
        assert_eq!(
            m.advance(t + Duration::from_millis(1999), done),
            Some((Phase::Exit(24), Duration::from_millis(1)))
        );
        assert!(m.advance(t + Duration::from_secs(2), done).is_none());
    }

    #[test]
    fn late_paints_use_wall_time_and_do_not_queue_old_cycles() {
        let t = Instant::now();
        let mut m = Mascot::default();
        let j = job(Running, 2000);
        m.advance(t, j);
        assert_eq!(
            m.advance(t + Duration::from_millis(1337), j),
            Some((Phase::Exit(8), Duration::from_millis(23)))
        );
        assert_eq!(at(&mut m, t, 45, j), Some(Phase::Exit(DASH)));
        assert_eq!(at(&mut m, t, 100_000, j), Some(Phase::Enter(0)));
        assert_eq!(at(&mut m, t, 100_001, job(Failed, 0)), None);
    }

    #[test]
    fn hidden_work_failures_and_skips_never_replay_a_finish() {
        let t = Instant::now();
        let mut m = Mascot::default();
        let running = job(Running, 2000);
        let done = job(Succeeded, 0);
        for interrupted in [Idle, Failed] {
            assert_eq!(at(&mut m, t, 0, running), Some(Phase::Enter(0)));
            assert_eq!(at(&mut m, t, 15, job(interrupted, 0)), None);
            assert_eq!(at(&mut m, t, 16, done), None);
        }
        m.hide(1);
        assert!(m.advance(t, done).is_none());
        assert!(m.advance(t, running).is_some());
        assert_eq!(
            at(&mut m, t, 27, Job { run: 2, ..done }),
            Some(Phase::Enter(0))
        );
    }

    #[test]
    fn weighted_queue_shrinks_without_moving_the_factory_or_pop() {
        let x = CENTER as usize;
        for (width, slots) in [(96., 0), (200., 3), (283., 5), (320., 5)] {
            let solo = Stage::draw(Phase::Exit(0), 0., width);
            for ratio in [0., 0.1, 0.4, 0.5, 0.95, 1.] {
                let stage = Stage::draw(Phase::Exit(0), ratio, width);
                for (row, expected) in stage.0.iter().zip(&solo.0) {
                    assert_eq!(row[x - 15..], expected[x - 15..]);
                }
                assert_eq!(stage.0[9][OUTLET as usize - 8], b'*');
                let count = (ratio * slots as f32).ceil() as usize;
                for i in 1..=LINE {
                    let position = x - 5 - i * SPACING as usize;
                    assert_eq!(
                        stage
                            .0
                            .iter()
                            .any(|row| row[position - 4..position + 4].contains(&b'k')),
                        i <= count
                    );
                }
            }
        }
    }

    #[test]
    fn carton_passes_behind_the_gear_and_flexes_before_launching() {
        let draw = |phase| Stage::draw(phase, 0., 283.);
        let unit = CENTER as usize;
        assert!(draw(Phase::Enter(0)).0[9][..unit - 13].contains(&b'y'));
        assert!(
            !draw(Phase::Enter(7))
                .0
                .iter()
                .any(|r| r[..unit - 13].contains(&b'y'))
        );
        let machine = draw(Phase::Work(0));
        assert_ne!(machine.0, draw(Phase::Work(2)).0);
        for f in POP..POP + FLEX {
            let pose = draw(Phase::Exit(f));
            assert!(pose.0[8][unit + 13..].contains(&b'k'));
            assert!(pose.0[9][unit + 13..].contains(&b'a'));
            assert_eq!(
                pose.0[9][unit - 12..unit + 12],
                machine.0[9][unit - 12..unit + 12]
            );
        }
        for f in 0..5 {
            let dash = draw(Phase::Exit(DASH + f));
            assert_eq!(dash.0.iter().any(|r| r[unit + 32..].contains(&b'k')), f < 3);
        }
    }

    fn pose(frame: usize) -> Stage {
        let clock = Cycle {
            start: Instant::now(),
            work: NORMAL_WORK,
        };
        Stage::draw(clock.phase(frame).unwrap(), 1., WIDTH as f32)
    }

    #[test]
    fn preview_pixels_and_mesh_budget() {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        let lane = Rect::from_min_size(pos2(8., 3.), egui::vec2(WIDTH as f32, 25.));
        let mut peak = 0;
        for f in 0..NORMAL {
            let stage = pose(f);
            hash.update(stage.0.as_flattened());
            for scale in [1., 1.25, 1.5, 2.] {
                let mesh = stage.mesh(lane, scale);
                assert!(mesh.is_valid());
                peak = peak.max(mesh.vertices.len() / 4);
                assert!(mesh.vertices.iter().all(|v| {
                    let p = v.pos * scale;
                    lane.expand(0.5 / scale).contains(v.pos)
                        && (p.x - p.x.round()).abs() < 0.001
                        && (p.y - p.y.round()).abs() < 0.001
                }));
            }
        }
        assert_eq!(
            format!("{:x}", hash.finalize()),
            "636aa037dfd3264dcf45e18fdf1255bdfbd92b4b5caae8b878e42ce0811e68f9"
        );
        eprintln!("peak rectangle count: {peak}");
        assert!(peak <= 256, "peak rectangle count: {peak}");
    }

    #[test]
    #[ignore = "print the production mesh as an RGBA strip for the design preview"]
    fn export_factory_frames() {
        let lane = Rect::from_min_size(pos2(0., 0.), egui::vec2(WIDTH as f32, 26.));
        let mut rgba =
            vec![crate::app::Theme::Original.palette().background.to_array(); WIDTH * 26 * NORMAL];
        for frame in 0..NORMAL {
            let mesh = pose(frame).mesh(lane, 1.);
            for quad in mesh.vertices.as_chunks::<4>().0 {
                let a = quad[0].pos;
                let b = quad[3].pos;
                for y in a.y as usize..b.y as usize {
                    let offset = WIDTH * (26 * frame + y);
                    rgba[offset + a.x as usize..offset + b.x as usize]
                        .fill(quad[0].color.to_array());
                }
            }
        }
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, WIDTH as u32, (26 * NORMAL) as u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(rgba.as_flattened())
                .unwrap();
        }
        print!("\nFACTORY_PNG=");
        for b in png {
            print!("{b:02x}");
        }
        println!();
    }

    #[test]
    fn report_render_time() {
        let lane = Rect::from_min_size(pos2(0., 0.), egui::vec2(WIDTH as f32, 25.));
        let count = NORMAL * 10;
        let start = Instant::now();
        for f in 0..count {
            std::hint::black_box(pose(f % NORMAL).mesh(lane, 1.));
        }
        eprintln!(
            "16px mascot CPU mesh build: {:?}/frame ({count} frames)",
            start.elapsed() / count as u32
        );
    }
}

// Opt-in, Windows-only, headless A/B. No game, user settings, graphics driver
// or application event loop is involved. Compare CPU-side egui frame building
// during repacking, not GPU utilization or the cost of the rest of the window.
#[cfg(all(test, windows))]
mod performance {
    use super::*;
    use crate::{archive, platform};
    use std::{
        env, fs,
        io::Write,
        process::Command,
        sync::{atomic::AtomicBool, mpsc},
        thread,
    };
    use windows::Win32::{
        Foundation::{FILETIME, HANDLE},
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    const CASE: &str = "VARRECOMP_TEST_MASCOT_BENCH_CHILD";
    const BATCH: usize = 8;

    fn cpu_ms() -> f64 {
        let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
        // SAFETY: current process pseudo-handle and four disjoint output slots.
        unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
            .unwrap()
        };
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        (ticks(kernel) + ticks(user)) as f64 / 10_000.
    }

    fn working_set() -> usize {
        // Win32 PROCESS_MEMORY_COUNTERS. Test-only binding to avoid enabling
        // a new Win32 feature in the shipped binary.
        #[repr(C)]
        #[derive(Default)]
        struct Counters {
            size: u32,
            faults: u32,
            peak: usize,
            current: usize,
            quotas_and_pagefile: [usize; 6],
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn K32GetProcessMemoryInfo(process: HANDLE, counters: *mut Counters, size: u32) -> i32;
        }
        let size = size_of::<Counters>() as u32;
        let mut stats = Counters {
            size,
            ..Default::default()
        };
        // SAFETY: the pseudo-handle needs no close; stats is writable for size bytes.
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut stats, size) };
        assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
        stats.current
    }

    fn sample(enabled: bool) -> [f64; 5] {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("warmup.var");
        let mut zip = ZipWriter::new(fs::File::create(&source).unwrap());
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        // Deterministic mixed entropy blocks. The source fixture, filesystem
        // warm-up and teardown are outside the measured interval.
        let mut block = vec![0; 65536];
        let mut seed = 12345u32;
        for b in &mut block[..16384] {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = (seed >> 24) as u8;
        }
        for i in 0..128 {
            zip.start_file(format!("item-{i}.bin"), opts).unwrap();
            zip.write_all(&block).unwrap();
        }
        drop(zip.finish().unwrap());
        let files: Vec<_> = (0..BATCH)
            .map(|i| {
                let path = temp.path().join(format!("synthetic.{i}.var"));
                fs::copy(&source, &path).unwrap();
                path
            })
            .collect();
        let repack = |path: &std::path::Path| {
            let fp = platform::fingerprint(path).unwrap();
            let result = archive::repack(path, &fp, true, &AtomicBool::new(false)).unwrap();
            assert!(result.verified && !result.skipped && result.backup_created);
        };
        repack(&source);
        let ctx = egui::Context::default();
        let mut mascot = Mascot::default();
        let mut paint = |completed| {
            let frame = ctx.run_ui(egui::RawInput::default(), |ui| {
                let lane = Rect::from_min_size(pos2(8., 8.), egui::vec2(283., 25.));
                ui.painter().rect_filled(lane, 0., Color32::BLACK);
                if enabled {
                    mascot.show(
                        ui,
                        lane,
                        Job {
                            run: 1,
                            status: MascotStatus::Running,
                            eta: None,
                            remaining: 1. - completed as f32 / BATCH as f32,
                        },
                    );
                }
            });
            std::hint::black_box(ctx.tessellate(frame.shapes, frame.pixels_per_point));
        };
        // Initialize egui fonts and tessellator in both cases.
        paint(0);
        let (tx, rx) = mpsc::channel();
        let initial = working_set();
        let mut peak = initial;
        let before = cpu_ms();
        let start = Instant::now();
        let worker = thread::spawn(move || {
            for path in files {
                repack(&path);
                tx.send(start.elapsed()).unwrap();
            }
        });
        let mut frames = 0;
        let mut completed = 0;
        let mut next = Instant::now();
        let elapsed = loop {
            if Instant::now() >= next {
                next = Instant::now() + STEP;
                paint(completed);
                frames += 1;
                peak = peak.max(working_set());
            }
            match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(t) => {
                    completed += 1;
                    if completed == BATCH as u64 {
                        break t;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => panic!("repack failed"),
            }
        };
        let cpu = cpu_ms() - before;
        peak = peak.max(working_set());
        worker.join().unwrap();
        [
            elapsed.as_secs_f64() * 1000.,
            cpu,
            peak as f64 / 1048576.,
            (peak - initial) as f64 / 1048576.,
            f64::from(frames),
        ]
    }

    #[test]
    #[ignore = "isolated synthetic CPU/working-set A/B; use --release --ignored --nocapture"]
    fn repack_benchmark() {
        if let Ok(mode) = env::var(CASE) {
            assert!(matches!(mode.as_str(), "on" | "off"));
            println!(
                "\nMASCOT_SAMPLE={}",
                serde_json::to_string(&sample(mode == "on")).unwrap()
            );
            return;
        }
        let mut results = [Vec::new(), Vec::new()];
        // Fresh process per sample, balanced ABBA/BAAB order. Wall time stops
        // at the worker's final verified replacement; neither case sleeps for
        // a finishing animation. Working-set values are sampled, not lifetime peaks.
        for i in [0, 1, 1, 0, 1, 0, 0, 1] {
            let mode = ["off", "on"][i];
            let child = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "app::mascot::performance::repack_benchmark",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(CASE, mode)
                .output()
                .unwrap();
            assert!(child.status.success(), "{child:?}");
            let text = String::from_utf8(child.stdout).unwrap();
            let row: [f64; 5] = serde_json::from_str(
                text.lines()
                    .find_map(|line| line.strip_prefix("MASCOT_SAMPLE="))
                    .unwrap(),
            )
            .unwrap();
            eprintln!(
                "{mode}: wall_ms, cpu_ms, sampled_ws_MiB, ws_increase_MiB, frames: {row:.3?}"
            );
            results[i].push(row);
        }
        for (mode, rows) in ["off", "on"].into_iter().zip(results) {
            let median: [f64; 5] = std::array::from_fn(|column| {
                let mut values: Vec<_> = rows.iter().map(|row| row[column]).collect();
                values.sort_by(f64::total_cmp);
                (values[1] + values[2]) / 2.
            });
            eprintln!(
                "median {mode}, 8 × 8 MiB, [wall_ms, cpu_ms, sampled_ws_MiB, ws_increase_MiB, frames] = {median:.3?}"
            );
        }
    }
}
