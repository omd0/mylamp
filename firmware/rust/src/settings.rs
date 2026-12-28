//! Shared on-flash payload: 96 bytes of schedule, 96 bytes of Wi-Fi, and 4 bytes of time sync config.
use crate::schedule::{Schedule, Window, seconds};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Wifi([u8; 96]);

impl Wifi {
    fn valid(&self) -> bool {
        let Some((&len, rest)) = self.0.split_first() else {
            return false;
        };
        let (ssid, pass) = rest.split_at(32);
        let Some((name, padding)) = ssid.split_at_checked(usize::from(len)) else {
            return false;
        };
        let (password, tail) =
            pass.split_at(pass.iter().position(|b| *b == 0).unwrap_or(pass.len()));
        !name.is_empty()
            && !name.contains(&0)
            && password.len() >= 8
            && padding.iter().chain(tail).all(|b| *b == 0)
            && core::str::from_utf8(name).is_ok()
            && core::str::from_utf8(password).is_ok()
    }

    fn parse(ssid: &str, pass: &str) -> Option<Self> {
        fn unhex(input: &str, out: &mut [u8]) -> Option<()> {
            if !input.len().is_multiple_of(2) || input.len() / 2 > out.len() || !input.is_ascii() {
                return None;
            }
            for (chunk, byte) in input.as_bytes().as_chunks::<2>().0.iter().zip(out) {
                *byte = u8::from_str_radix(core::str::from_utf8(chunk).ok()?, 16).ok()?;
                if *byte == 0 {
                    return None;
                }
            }
            Some(())
        }
        let mut wifi = Self([0; 96]);
        let (len, rest) = wifi.0.split_first_mut()?;
        let (name, password) = rest.split_at_mut(32);
        unhex(ssid, name)?;
        unhex(pass, password)?;
        *len = u8::try_from(ssid.len() / 2).ok()?;
        wifi.valid().then_some(wifi)
    }

    fn from_plain(ssid: &str, pass: &str) -> Option<Self> {
        let name = ssid.as_bytes();
        let secret = pass.as_bytes();
        if name.is_empty()
            || name.len() > 32
            || secret.len() < 8
            || secret.len() > 63
            || name.contains(&0)
            || secret.contains(&0)
            || name.contains(&b'\n')
            || secret.contains(&b'\n')
            || name.contains(&b'\r')
            || secret.contains(&b'\r')
        {
            return None;
        }
        let mut wifi = Self([0; 96]);
        wifi.0[0] = u8::try_from(name.len()).ok()?;
        wifi.0[1..=name.len()].copy_from_slice(name);
        wifi.0[33..33 + secret.len()].copy_from_slice(secret);
        wifi.valid().then_some(wifi)
    }

    fn credentials(&self) -> Option<(&str, &str)> {
        if !self.valid() {
            return None;
        }
        let len = usize::from(self.0[0]);
        let ssid = core::str::from_utf8(&self.0[1..=len]).ok()?;
        let pass_area = &self.0[33..];
        let pass_len = pass_area
            .iter()
            .position(|b| *b == 0)
            .unwrap_or(pass_area.len());
        let pass = core::str::from_utf8(&pass_area[..pass_len]).ok()?;
        Some((ssid, pass))
    }
}

/// Automatic time synchronization (NTP) settings.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TimeConfig {
    /// Whether the lamp automatically syncs time over NTP when online.
    pub auto_sync: bool,
    /// Offset from UTC in minutes (`-720..=840`).
    pub tz_offset_min: i16,
}

impl Default for TimeConfig {
    fn default() -> Self {
        Self {
            auto_sync: true,
            tz_offset_min: 0,
        }
    }
}

impl TimeConfig {
    #[must_use]
    pub const fn encode(self) -> [u8; 4] {
        let off = self.tz_offset_min.to_le_bytes();
        [if self.auto_sync { 1 } else { 0 }, off[0], off[1], 0]
    }

    #[must_use]
    pub const fn decode(bytes: [u8; 4]) -> Option<Self> {
        if bytes[0] > 1 || bytes[3] != 0 {
            return None;
        }
        let tz_offset_min = i16::from_le_bytes([bytes[1], bytes[2]]);
        if tz_offset_min < -720 || tz_offset_min > 840 {
            return None;
        }
        Some(Self {
            auto_sync: bytes[0] == 1,
            tz_offset_min,
        })
    }

    /// Convert a Unix UTC timestamp (seconds) into local seconds since midnight (`0..86400`).
    #[must_use]
    pub fn local_seconds(self, unix_utc_secs: u64) -> u32 {
        let day_secs = (unix_utc_secs % 86_400).cast_signed();
        let offset_secs = i64::from(self.tz_offset_min) * 60;
        let local = (day_secs + offset_secs).rem_euclid(86_400);
        u32::try_from(local).unwrap_or_default()
    }
}

/// Fajr alert style: steady glow (`0`), smooth breathing pulse (`1`), or crisp flash (`2`).
pub const FAJR_STEADY: u8 = 0;
pub const FAJR_PULSE: u8 = 1;
pub const FAJR_FLASH: u8 = 2;

/// 7-day Fajr wake-up alarm settings sourced from the Athan API.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FajrConfig {
    pub enabled: bool,
    /// `0` = steady, `1` = smooth pulse, `2` = crisp flash.
    pub alert_mode: u8,
    pub offset_min: i8,
    pub duration_min: u8,
    pub brightness: u8,
    pub warmth: u8,
    pub count: u8,
    /// Minutes since midnight (`0..1440`) for up to 7 consecutive days starting from sync day.
    pub days: [u16; 7],
}

impl Default for FajrConfig {
    fn default() -> Self {
        Self::default_const()
    }
}

impl FajrConfig {
    #[must_use]
    pub const fn default_const() -> Self {
        Self {
            enabled: false,
            alert_mode: FAJR_PULSE,
            offset_min: 0,
            duration_min: 15,
            brightness: 70,
            warmth: 65,
            count: 0,
            days: [0; 7],
        }
    }

    #[must_use]
    pub const fn valid(&self) -> bool {
        if self.alert_mode > FAJR_FLASH
            || self.offset_min < -60
            || self.offset_min > 60
            || self.duration_min == 0
            || self.duration_min > 60
            || self.brightness == 0
            || self.brightness > 100
            || self.warmth > 100
            || self.count > 7
        {
            return false;
        }
        let mut i = 0;
        while i < self.count as usize {
            if self.days[i] >= 1440 {
                return false;
            }
            i += 1;
        }
        true
    }

    #[must_use]
    pub const fn encode(self) -> [u8; 24] {
        let mut out = [0_u8; 24];
        out[0] = if self.enabled { 1 } else { 0 };
        out[1] = self.alert_mode;
        out[2] = self.offset_min.cast_unsigned();
        out[3] = self.duration_min;
        out[4] = self.brightness;
        out[5] = self.warmth;
        out[6] = self.count;
        out[7] = 0;
        let mut i = 0;
        while i < 7 {
            let b = self.days[i].to_le_bytes();
            out[8 + i * 2] = b[0];
            out[8 + i * 2 + 1] = b[1];
            i += 1;
        }
        out
    }

    #[must_use]
    pub const fn decode(bytes: [u8; 24]) -> Option<Self> {
        if bytes[0] > 1 || bytes[1] > FAJR_FLASH || bytes[7] != 0 {
            return None;
        }
        let mut days = [0_u16; 7];
        let mut i = 0;
        while i < 7 {
            days[i] = u16::from_le_bytes([bytes[8 + i * 2], bytes[8 + i * 2 + 1]]);
            i += 1;
        }
        let cfg = Self {
            enabled: bytes[0] == 1,
            alert_mode: bytes[1],
            offset_min: bytes[2].cast_signed(),
            duration_min: bytes[3],
            brightness: bytes[4],
            warmth: bytes[5],
            count: bytes[6],
            days,
        };
        if cfg.valid() { Some(cfg) } else { None }
    }

    /// Return wake-up PWM duty `(cool, warm)` if `local_secs` is inside the active Fajr window.
    #[must_use]
    pub fn wake_output(&self, local_secs: u32, day_index: usize) -> Option<(u16, u16)> {
        if !self.enabled || self.count == 0 {
            return None;
        }
        let idx = day_index.min(usize::from(self.count) - 1);
        let fajr_min = i32::from(self.days[idx]);
        let start_min = (fajr_min + i32::from(self.offset_min)).rem_euclid(1440);
        let end_min = (start_min + i32::from(self.duration_min)).rem_euclid(1440);
        let cur_min = i32::try_from((local_secs / 60) % 1440).unwrap_or_default();
        let active = if start_min < end_min {
            cur_min >= start_min && cur_min < end_min
        } else {
            cur_min >= start_min || cur_min < end_min
        };
        if !active {
            return None;
        }
        if self.alert_mode != FAJR_STEADY && local_secs.is_multiple_of(2) {
            return Some((0, 0));
        }
        crate::duties(u16::from(self.brightness), u16::from(self.warmth))
    }
}

/// Settings are updated as one snapshot; credentials deliberately have no Debug implementation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    schedule: Schedule,
    wifi: Wifi,
    time: TimeConfig,
    fajr: FajrConfig,
}

impl Default for Settings {
    fn default() -> Self {
        Self::default_const()
    }
}

impl Settings {
    /// Const constructor for static shared state.
    #[must_use]
    pub const fn default_const() -> Self {
        Self {
            schedule: Schedule::default_const(),
            wifi: Wifi([0; 96]),
            time: TimeConfig {
                auto_sync: true,
                tz_offset_min: 0,
            },
            fajr: FajrConfig::default_const(),
        }
    }

    /// Serialize the versioned record's payload without the volatile clock.
    #[must_use]
    pub fn encode(self) -> [u8; 192] {
        let mut bytes = [0; 192];
        let (rows, wifi) = bytes.split_at_mut(96);
        self.schedule.encode(rows);
        wifi.copy_from_slice(&self.wifi.0);
        bytes
    }

    /// Reject invalid times, overlaps or malformed credentials on boot.
    #[must_use]
    pub fn decode(bytes: [u8; 192]) -> Option<Self> {
        let (rows, credentials) = bytes.split_at(96);
        let wifi = Wifi(credentials.try_into().ok()?);
        if wifi.0 != [0; 96] && !wifi.valid() {
            return None;
        }
        Some(Self {
            schedule: Schedule::decode(rows)?,
            wifi,
            time: TimeConfig::default(),
            fajr: FajrConfig::default_const(),
        })
    }

    /// Serialize the v2 record payload including time synchronization settings.
    #[must_use]
    pub fn encode_v2(self) -> [u8; 196] {
        let mut bytes = [0; 196];
        bytes[..192].copy_from_slice(&self.encode());
        bytes[192..196].copy_from_slice(&self.time.encode());
        bytes
    }

    /// Decode a v2 record payload including time synchronization settings.
    #[must_use]
    pub fn decode_v2(bytes: [u8; 196]) -> Option<Self> {
        let base: [u8; 192] = bytes[..192].try_into().ok()?;
        let time_bytes: [u8; 4] = bytes[192..196].try_into().ok()?;
        let mut settings = Self::decode(base)?;
        settings.time = TimeConfig::decode(time_bytes)?;
        Some(settings)
    }

    /// Serialize the v3 record payload including time sync and 7-day Fajr wake-up settings.
    #[must_use]
    pub fn encode_v3(self) -> [u8; 220] {
        let mut bytes = [0; 220];
        bytes[..196].copy_from_slice(&self.encode_v2());
        bytes[196..220].copy_from_slice(&self.fajr.encode());
        bytes
    }

    /// Decode a v3 record payload including time sync and 7-day Fajr wake-up settings.
    #[must_use]
    pub fn decode_v3(bytes: [u8; 220]) -> Option<Self> {
        let base: [u8; 196] = bytes[..196].try_into().ok()?;
        let fajr_bytes: [u8; 24] = bytes[196..220].try_into().ok()?;
        let mut settings = Self::decode_v2(base)?;
        settings.fajr = FajrConfig::decode(fajr_bytes)?;
        Some(settings)
    }

    /// Return the current 7-day Fajr wake-up configuration.
    #[must_use]
    pub const fn fajr_config(&self) -> FajrConfig {
        self.fajr
    }

    /// Replace the Fajr wake-up configuration after validation.
    #[must_use]
    pub const fn with_fajr(mut self, fajr: FajrConfig) -> Option<Self> {
        if !fajr.valid() {
            return None;
        }
        self.fajr = fajr;
        Some(self)
    }

    /// Return stored Wi-Fi credentials if configured and valid.
    #[must_use]
    pub fn wifi_credentials(&self) -> Option<(&str, &str)> {
        self.wifi.credentials()
    }

    /// Replace stored Wi-Fi credentials using plain UTF-8 strings.
    #[must_use]
    pub fn with_wifi(mut self, ssid: &str, pass: &str) -> Option<Self> {
        self.wifi = Wifi::from_plain(ssid, pass)?;
        Some(self)
    }

    /// Return the current automatic time synchronization configuration.
    #[must_use]
    pub const fn time_config(&self) -> TimeConfig {
        self.time
    }

    /// Update automatic time synchronization settings (`tz_offset_min` in `-720..=840`).
    #[must_use]
    pub const fn with_time_config(mut self, auto_sync: bool, tz_offset_min: i16) -> Option<Self> {
        if tz_offset_min < -720 || tz_offset_min > 840 {
            return None;
        }
        self.time = TimeConfig {
            auto_sync,
            tz_offset_min,
        };
        Some(self)
    }

    /// Return the active schedule windows.
    pub fn schedule_windows(&self) -> impl Iterator<Item = Window> {
        self.schedule.windows()
    }

    /// Replace the schedule from validated windows.
    #[must_use]
    pub fn with_schedule_windows(mut self, windows: &[Window]) -> Option<Self> {
        self.schedule = Schedule::from_windows(windows)?;
        Some(self)
    }

    /// Parse one USB line into a candidate snapshot and optional local clock update.
    #[must_use]
    pub fn command(mut self, line: &str) -> Option<(Self, Option<u32>)> {
        let mut fields = line.split(' ');
        let clock = match fields.next()? {
            "S1" => {
                let time = seconds(fields.next()?)?;
                self.schedule = Schedule::parse(fields)?;
                Some(time)
            }
            "T1" => {
                let time = seconds(fields.next()?)?;
                if fields.next().is_some() {
                    return None;
                }
                Some(time)
            }
            "W1" => {
                self.wifi = Wifi::parse(fields.next()?, fields.next()?)?;
                if fields.next().is_some() {
                    return None;
                }
                None
            }
            _ => return None,
        };
        Some((self, clock))
    }

    /// Fail dark before synchronization. Elapsed time comes from the monotonic timer.
    /// When the Fajr wake-up window is active, it overrides the regular schedule.
    #[must_use]
    pub fn output(&self, clock: Option<(u32, u64)>) -> (u16, u16) {
        self.output_with_fajr_day(clock, None)
    }

    /// Compute PWM output using an explicit Fajr day index (`0..=6`) anchored separately from clock sync.
    #[must_use]
    pub fn output_with_fajr_day(&self, clock: Option<(u32, u64)>, fajr_day: Option<usize>) -> (u16, u16) {
        let Some((start, elapsed)) = clock else {
            return (0, 0);
        };
        let total = u64::from(start) + elapsed;
        let local_secs = u32::try_from(total % 86_400).unwrap_or_default();
        let day_index = fajr_day.unwrap_or_else(|| usize::try_from(total / 86_400).unwrap_or(0));
        if let Some(wake) = self.fajr.wake_output(local_secs, day_index) {
            return wake;
        }
        self.schedule
            .output((local_secs / 60).try_into().unwrap_or_default())
    }
}
