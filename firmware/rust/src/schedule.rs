//! Daily local-time windows, with exclusive end times and midnight wrap.
use crate::duties;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Window {
    pub start: u16,
    pub end: u16,
    pub brightness: u16,
    pub warmth: u16,
}

impl Window {
    fn contains(self, minute: u16) -> bool {
        if self.start < self.end {
            (self.start..self.end).contains(&minute)
        } else {
            minute >= self.start || minute < self.end
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Schedule([Window; 12]);

impl Schedule {
    pub(crate) const fn default_const() -> Self {
        Self(
            [Window {
                start: 0,
                end: 0,
                brightness: 0,
                warmth: 0,
            }; 12],
        )
    }

    fn insert(&mut self, next: Window) -> Option<()> {
        if next.start >= 1440
            || next.end >= 1440
            || next.start == next.end
            || !(1..=100).contains(&next.brightness)
            || next.warmth > 100
        {
            return None;
        }
        for slot in &mut self.0 {
            if slot.brightness == 0 {
                *slot = next;
                return Some(());
            }
            if slot.contains(next.start) || next.contains(slot.start) {
                return None;
            }
        }
        None
    }

    pub(crate) fn parse(rows: impl Iterator<Item = impl AsRef<str>>) -> Option<Self> {
        let mut schedule = Self::default();
        for row in rows {
            let (times, levels) = row.as_ref().split_once(',')?;
            let (start, end) = times.split_once('-')?;
            let (brightness, warmth) = levels.split_once(',')?;
            schedule.insert(Window {
                start: minute(start)?,
                end: minute(end)?,
                brightness: decimal(brightness)?,
                warmth: decimal(warmth)?,
            })?;
        }
        Some(schedule)
    }

    pub(crate) fn encode(self, out: &mut [u8]) {
        for (window, dest) in self.0.iter().zip(out.as_chunks_mut::<8>().0) {
            let values = [window.start, window.end, window.brightness, window.warmth];
            for (field, value) in dest.as_chunks_mut::<2>().0.iter_mut().zip(values) {
                field.copy_from_slice(&value.to_le_bytes());
            }
        }
    }

    pub(crate) fn decode(data: &[u8]) -> Option<Self> {
        let mut schedule = Self::default();
        for row in data.as_chunks::<8>().0 {
            if *row == [0; 8] {
                continue;
            }
            let [start, end, brightness, warmth] = row.as_chunks::<2>().0 else {
                return None;
            };
            schedule.insert(Window {
                start: u16::from_le_bytes(*start),
                end: u16::from_le_bytes(*end),
                brightness: u16::from_le_bytes(*brightness),
                warmth: u16::from_le_bytes(*warmth),
            })?;
        }
        Some(schedule)
    }

    pub(crate) fn output(self, minute: u16) -> (u16, u16) {
        self.0
            .iter()
            .find(|slot| slot.brightness != 0 && slot.contains(minute))
            .and_then(|slot| duties(slot.brightness, slot.warmth))
            .unwrap_or_default()
    }

    pub(crate) fn windows(self) -> impl Iterator<Item = Window> {
        self.0.into_iter().filter(|slot| slot.brightness != 0)
    }

    pub(crate) fn from_windows(windows: &[Window]) -> Option<Self> {
        let mut schedule = Self::default();
        for &w in windows {
            schedule.insert(w)?;
        }
        Some(schedule)
    }
}

#[must_use]
pub fn parse_minute(s: &str) -> Option<u16> {
    minute(s)
}

#[must_use]
pub fn parse_seconds(s: &str) -> Option<u32> {
    seconds(s)
}

fn decimal(value: &str) -> Option<u16> {
    value
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| value.parse().ok())
        .flatten()
}

fn minute(s: &str) -> Option<u16> {
    let (h, m) = s.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m) = (decimal(h)?, decimal(m)?);
    (h < 24 && m < 60).then(|| h * 60 + m)
}

pub(crate) fn seconds(s: &str) -> Option<u32> {
    let (time, sec) = s.rsplit_once(':')?;
    if sec.len() != 2 {
        return None;
    }
    let sec = decimal(sec)?;
    if sec >= 60 {
        return None;
    }
    Some(u32::from(minute(time)?) * 60 + u32::from(sec))
}
