//! Hardware-independent capacitive touch button state machine (e.g. TTP223 / 3-pin module).
//!
//! Behavior:
//! - If the Fajr wake-up alarm is currently active: single tap dismisses **today's** alarm only.
//! - Otherwise:
//!   - Single tap toggles manual ON/OFF override.
//!   - Double tap (within 400 ms) returns to automatic schedule mode.

/// Debounce duration in milliseconds.
pub const DEBOUNCE_MS: u64 = 40;
/// Maximum interval between two taps to be treated as a double-tap.
pub const DOUBLE_TAP_MS: u64 = 400;

/// Resulting high-level action from a touch interaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchEvent {
    SingleTap,
    DoubleTap,
}

/// Manual lamp override mode triggered by touch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverrideMode {
    #[default]
    Auto,
    ForceOn,
    ForceOff,
}

/// Stateful debouncer and tap detector.
#[derive(Clone, Copy, Default)]
pub struct TouchDetector {
    stable: bool,
    raw_last: bool,
    changed_at_ms: u64,
    pending_tap_at_ms: Option<u64>,
}

impl TouchDetector {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            stable: false,
            raw_last: false,
            changed_at_ms: 0,
            pending_tap_at_ms: None,
        }
    }

    /// Feed a new raw sample (`active == true` when touched) at timestamp `now_ms`.
    #[must_use]
    pub fn update(&mut self, active: bool, now_ms: u64) -> Option<TouchEvent> {
        if active != self.raw_last {
            self.raw_last = active;
            self.changed_at_ms = now_ms;
        }

        if self.stable != self.raw_last && now_ms.saturating_sub(self.changed_at_ms) >= DEBOUNCE_MS
        {
            self.stable = self.raw_last;
            // Register tap on release edge (or falling edge of touch).
            if !self.stable {
                if let Some(first_at) = self.pending_tap_at_ms
                    && now_ms.saturating_sub(first_at) <= DOUBLE_TAP_MS
                {
                    self.pending_tap_at_ms = None;
                    return Some(TouchEvent::DoubleTap);
                }
                self.pending_tap_at_ms = Some(now_ms);
            }
        }

        if let Some(first_at) = self.pending_tap_at_ms
            && now_ms.saturating_sub(first_at) > DOUBLE_TAP_MS
        {
            self.pending_tap_at_ms = None;
            return Some(TouchEvent::SingleTap);
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_and_double_tap_detection() {
        let mut d = TouchDetector::new();
        // Press & release once
        assert_eq!(d.update(true, 0), None);
        assert_eq!(d.update(true, 50), None);
        assert_eq!(d.update(false, 80), None);
        assert_eq!(d.update(false, 130), None); // release registered, waiting for possible 2nd tap
        assert_eq!(d.update(false, 600), Some(TouchEvent::SingleTap));

        // Double tap within 400 ms
        assert_eq!(d.update(true, 1000), None);
        assert_eq!(d.update(true, 1050), None);
        assert_eq!(d.update(false, 1080), None);
        assert_eq!(d.update(false, 1130), None);
        assert_eq!(d.update(true, 1200), None);
        assert_eq!(d.update(true, 1250), None);
        assert_eq!(d.update(false, 1280), None);
        assert_eq!(d.update(false, 1330), Some(TouchEvent::DoubleTap));
    }
}
