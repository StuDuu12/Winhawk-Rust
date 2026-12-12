use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PomodoroPhase {
    Focus,
    ShortBreak,
}

#[derive(Debug, Clone)]
pub struct PomodoroTimer {
    pub phase: PomodoroPhase,
    pub running: bool,
    pub remaining: Duration,
    pub total: Duration,
    pub completed_sessions: u32,
    last_tick: Option<Instant>,
}

impl Default for PomodoroTimer {
    fn default() -> Self {
        Self::new(25 * 60, 5 * 60)
    }
}

impl PomodoroTimer {
    pub const DEFAULT_FOCUS_SECS: u64 = 25 * 60;
    pub const DEFAULT_BREAK_SECS: u64 = 5 * 60;

    pub fn new(focus_secs: u64, _break_secs: u64) -> Self {
        let total = Duration::from_secs(focus_secs.max(60));
        Self {
            phase: PomodoroPhase::Focus,
            running: false,
            remaining: total,
            total,
            completed_sessions: 0,
            last_tick: None,
        }
    }

    pub fn toggle(&mut self, now: Instant) {
        if self.running {
            self.tick(now);
            self.running = false;
            self.last_tick = None;
        } else {
            self.running = true;
            self.last_tick = Some(now);
        }
    }

    pub fn reset(&mut self) {
        self.running = false;
        self.last_tick = None;
        self.total = match self.phase {
            PomodoroPhase::Focus => Duration::from_secs(Self::DEFAULT_FOCUS_SECS),
            PomodoroPhase::ShortBreak => Duration::from_secs(Self::DEFAULT_BREAK_SECS),
        };
        self.remaining = self.total;
    }

    pub fn switch_phase(&mut self) {
        self.phase = match self.phase {
            PomodoroPhase::Focus => PomodoroPhase::ShortBreak,
            PomodoroPhase::ShortBreak => PomodoroPhase::Focus,
        };
        self.reset();
    }

    /// Advances the timer. Returns `Some(completed_phase)` when a phase finishes.
    pub fn tick(&mut self, now: Instant) -> Option<PomodoroPhase> {
        if !self.running {
            return None;
        }
        let prev = self.last_tick.unwrap_or(now);
        self.last_tick = Some(now);
        let elapsed = now.saturating_duration_since(prev);
        if elapsed >= self.remaining {
            let finished = self.phase;
            if finished == PomodoroPhase::Focus {
                self.completed_sessions = self.completed_sessions.saturating_add(1);
            }
            self.phase = match self.phase {
                PomodoroPhase::Focus => PomodoroPhase::ShortBreak,
                PomodoroPhase::ShortBreak => PomodoroPhase::Focus,
            };
            self.total = match self.phase {
                PomodoroPhase::Focus => Duration::from_secs(Self::DEFAULT_FOCUS_SECS),
                PomodoroPhase::ShortBreak => Duration::from_secs(Self::DEFAULT_BREAK_SECS),
            };
            self.remaining = self.total;
            self.running = false;
            self.last_tick = None;
            Some(finished)
        } else {
            self.remaining -= elapsed;
            None
        }
    }

    pub fn formatted_mm_ss(&self) -> String {
        let secs = self.remaining.as_secs();
        let mins = secs / 60;
        let rem = secs % 60;
        format!("{mins:02}:{rem:02}")
    }

    pub fn progress(&self) -> f32 {
        let total = self.total.as_secs_f32();
        if total <= 0.0 {
            return 0.0;
        }
        (1.0 - (self.remaining.as_secs_f32() / total)).clamp(0.0, 1.0)
    }

    pub fn phase_label(&self) -> &'static str {
        match self.phase {
            PomodoroPhase::Focus => "Focus",
            PomodoroPhase::ShortBreak => "Break",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pomodoro_counts_down_and_completes_focus_phase() {
        let start = Instant::now();
        let mut timer = PomodoroTimer::new(60, 300);
        assert_eq!(timer.formatted_mm_ss(), "01:00");
        assert!(!timer.running);

        timer.toggle(start);
        assert!(timer.running);
        assert_eq!(timer.tick(start + Duration::from_secs(15)), None);
        assert_eq!(timer.formatted_mm_ss(), "00:45");
        assert!((timer.progress() - 0.25).abs() < 0.01);

        let done = timer.tick(start + Duration::from_secs(60));
        assert_eq!(done, Some(PomodoroPhase::Focus));
        assert_eq!(timer.completed_sessions, 1);
        assert_eq!(timer.phase, PomodoroPhase::ShortBreak);
        assert!(!timer.running);
        assert_eq!(timer.formatted_mm_ss(), "05:00");
    }

    #[test]
    fn pomodoro_pause_preserves_remaining_time() {
        let start = Instant::now();
        let mut timer = PomodoroTimer::new(120, 300);
        timer.toggle(start);
        timer.tick(start + Duration::from_secs(30));
        timer.toggle(start + Duration::from_secs(30)); // pause
        assert!(!timer.running);
        assert_eq!(timer.tick(start + Duration::from_secs(90)), None);
        assert_eq!(timer.formatted_mm_ss(), "01:30");

        timer.reset();
        assert_eq!(timer.formatted_mm_ss(), "25:00");
    }
}
