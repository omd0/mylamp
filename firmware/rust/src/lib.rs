//! Hardware-independent lamp calculations.
#![no_std]

pub mod record;
mod schedule;
mod settings;
#[cfg(test)]
mod settings_tests;
pub mod tls13;
pub mod touch;
pub use schedule::{Window, parse_minute, parse_seconds};
pub use settings::{FajrConfig, Settings, TimeConfig};

/// Maximum 10-bit LEDC PWM duty count (100% duty).
pub const MAX_DUTY: u16 = 1023;

/// Split a 10-bit duty budget between cool and warm channels, in that order.
/// Returns `None` for percentages outside 0..=100.
#[must_use]
pub const fn duties(brightness: u16, warmth: u16) -> Option<(u16, u16)> {
    if brightness > 100 || warmth > 100 {
        return None;
    }
    // Use u32 intermediates: 100 * 1023 + 50 = 102,350 > u16::MAX.
    let total = (brightness as u32 * MAX_DUTY as u32 + 50) / 100;
    let warm = (total * warmth as u32 + 50) / 100;
    #[allow(clippy::cast_possible_truncation)]
    Some(((total - warm) as u16, warm as u16))
}

#[cfg(test)]
mod tests {
    use super::duties;

    #[test]
    fn channel_order_rounding_and_input_limits() {
        assert_eq!(duties(100, 0), Some((1023, 0)));
        assert_eq!(duties(100, 100), Some((0, 1023)));
        assert_eq!(duties(1, 50), Some((5, 5)));
        assert_eq!(duties(50, 25), Some((384, 128)));
        assert_eq!(duties(101, 0), None);
        assert_eq!(duties(0, 101), None);
    }

    #[test]
    fn warmth_never_changes_total_brightness() {
        for brightness in 0..=100 {
            let expected = (f64::from(brightness) * 10.23).round();
            for warmth in 0..=100 {
                let Some((cool, warm)) = duties(brightness, warmth) else {
                    panic!("valid percentage rejected");
                };
                assert_eq!(f64::from(cool + warm), expected);
            }
        }
    }
}
