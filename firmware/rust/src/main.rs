//! ESP32-C3 daily lamp controller with AP setup, STA HTTP server, mDNS, and incremental NTP.
#![no_std]
#![no_main]

use core::fmt::Write;
use embassy_executor::Spawner;
use embassy_time::{Instant, Timer};
use esp_hal::{
    flash::Flash,
    gpio::{DriveMode, Input, InputConfig, Pull},
    ledc::{
        LSGlobalClkSource, Ledc, LowSpeed,
        channel::{self, ChannelHW, ChannelIFace},
        timer::{self, TimerIFace},
    },
    time::Rate,
    timer::timg::TimerGroup,
    usb::usb_serial_jtag::UsbSerialJtag,
};
use mylamp::touch::{OverrideMode, TouchDetector, TouchEvent};
use panic_halt as _;

/// Active polarity for the external capacitive touch sensor on GPIO7 (true = Active-HIGH).
const TOUCH_ACTIVE_HIGH: bool = true;
/// Fallback manual-on output (cool, warm) on the 10-bit PWM scale (0..=1023).
const MANUAL_ON_DUTY: (u16, u16) = (266, 399);

mod net;
mod oled;
mod storage;
mod tls;
#[cfg(feature = "web")]
mod web;

esp_bootloader_esp_idf::esp_app_desc!();

#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    esp_alloc::heap_allocator!(size: 72 * 1024);
    let p = esp_hal::init(esp_hal::Config::default());
    esp_rtos::start(TimerGroup::new(p.TIMG0).timer0);
    #[cfg(feature = "web")]
    core::hint::black_box(web::FILES);
    let mut ledc = Ledc::new(p.LEDC);
    ledc.set_global_slow_clock(LSGlobalClkSource::APBClk);
    let mut pwm = ledc.timer::<LowSpeed>(timer::Number::Timer0);
    if pwm
        .configure(timer::config::Config {
            duty: timer::config::Duty::Duty10Bit,
            clock_source: timer::LSClockSource::APBClk,
            frequency: Rate::from_khz(25),
        })
        .is_err()
    {
        halt().await;
    }
    let mut cool = ledc.channel(channel::Number::Channel0, p.GPIO0);
    let mut warm = ledc.channel(channel::Number::Channel1, p.GPIO1);
    for output in [&mut cool, &mut warm] {
        if output
            .configure(channel::config::Config {
                timer: &pwm,
                duty_pct: 0,
                drive_mode: DriveMode::PushPull,
            })
            .is_err()
        {
            halt().await;
        }
    }
    let Ok(mut usb) = UsbSerialJtag::new(
        p.USB_DEVICE,
        p.GPIO19,
        p.GPIO18,
        esp_hal::usb::usb_serial_jtag::Config::default(),
    ) else {
        halt().await
    };
    let Ok(mut flash) = Flash::new(p.FLASH, esp_hal::flash::Config::default()) else {
        halt().await;
    };
    storage::confirm_ota(&mut flash);
    let mut settings = {
        let Ok(mut region) = storage::open(&mut flash) else {
            halt().await;
        };
        let Ok(loaded) = storage::load(&mut region) else {
            halt().await;
        };
        loaded
    };
    {
        let mut f = storage::FLASH.lock().await;
        *f = Some(flash);
    }
    let mut clock: Option<(u32, Instant)> = None;
    let mut previous = (0_u16, 0_u16);
    let mut fade_start = (0_u16, 0_u16);
    let mut fade_target = (0_u16, 0_u16);
    let mut fade_started_at = Instant::now();
    let mut fade_duration_ms = 0_u64;
    let mut line = [0_u8; 256];
    let mut used = 0;

    // External capacitive touch sensor on GPIO7 (safe pin: avoids PWM 0/1 and reserved 3-6).
    let touch_pull = if TOUCH_ACTIVE_HIGH {
        Pull::Down
    } else {
        Pull::Up
    };
    let touch_pin = Input::new(p.GPIO7, InputConfig::default().with_pull(touch_pull));
    let mut touch = TouchDetector::new();
    let mut dismissed_fajr_day: Option<usize> = None;

    // Onboard 0.42" 72x40 SSD1306 OLED (SDA=GPIO5, SCL=GPIO6, addr=0x3C).
    let mut display = oled::Oled::new(p.I2C0, p.GPIO5, p.GPIO6);
    let mut shown_ip: Option<[u8; 4]> = None;
    let mut ip_hide_at: Option<Instant> = None;

    // Seed shared state and spawn Wi-Fi / HTTP / mDNS / NTP task.
    {
        let mut guard = net::STATE.lock().await;
        guard.settings = settings;
    }
    if let Ok(token) = wifi_task(spawner, p.WIFI, settings) {
        spawner.spawn(token);
    }

    loop {
        // Persist any changes made by the HTTP server.
        let (
            fajr_day,
            clock_snap,
            ip_snap,
            is_ap,
            mut manual_mode,
            manual_brightness,
            manual_warmth,
            fajr_preview,
        ) = {
            let mut guard = net::STATE.lock().await;
            if guard.dirty {
                let candidate = guard.settings;
                let saved = {
                    let mut f_guard = storage::FLASH.lock().await;
                    f_guard.as_mut().is_some_and(|flash| {
                        storage::open(flash)
                            .and_then(|mut region| storage::save(&mut region, &candidate))
                            .is_ok()
                    })
                };
                if saved {
                    settings = candidate;
                    guard.dirty = false;
                }
            } else {
                settings = guard.settings;
            }
            if guard.clock.is_some() {
                clock = guard.clock;
            }
            if let Some(prev) = guard.fajr_preview
                && Instant::now() >= prev.until
            {
                guard.fajr_preview = None;
            }
            let f_day = guard
                .fajr_anchor
                .map(|at| usize::try_from(at.elapsed().as_secs() / 86_400).unwrap_or(0));
            (
                f_day,
                clock,
                guard.local_ip.map(|ip| ip.octets()),
                guard.is_ap,
                guard.manual_mode,
                guard.manual_brightness,
                guard.manual_warmth,
                guard.fajr_preview,
            )
        };

        // Show IP briefly on the OLED after connecting, then turn the screen off.
        if let Some(ref mut oled) = display {
            if let Some(ip) = ip_snap
                && shown_ip != Some(ip)
            {
                oled.show_ip(ip, is_ap);
                shown_ip = Some(ip);
                ip_hide_at = Some(Instant::now() + embassy_time::Duration::from_secs(60));
            }
            if let Some(hide_at) = ip_hide_at
                && Instant::now() >= hide_at
            {
                oled.sleep();
                ip_hide_at = None;
            }
        }

        let mut packet = [0; 64];
        if let Ok(count) = usb.read_buffered(&mut packet) {
            for &byte in &packet[..count] {
                if byte != b'\n' {
                    if let Some(slot) = line.get_mut(used) {
                        *slot = byte;
                        used += 1;
                    } else {
                        used = line.len() + 1;
                    }
                    continue;
                }
                let candidate = line
                    .get(..used)
                    .and_then(|s| core::str::from_utf8(s).ok())
                    .and_then(|s| settings.command(s));
                line.fill(0);
                used = 0;
                let accepted = match candidate {
                    Some((next, sync)) => {
                        let save_ok = if next != settings {
                            let mut f_guard = storage::FLASH.lock().await;
                            f_guard.as_mut().is_some_and(|flash| {
                                storage::open(flash)
                                    .and_then(|mut region| storage::save(&mut region, &next))
                                    .is_ok()
                            })
                        } else {
                            true
                        };
                        if save_ok {
                            settings = next;
                            if let Some(seconds) = sync {
                                clock = Some((seconds, Instant::now()));
                            }
                            true
                        } else {
                            false
                        }
                    }
                    None => false,
                };
                if accepted {
                    let mut guard = net::STATE.lock().await;
                    guard.settings = settings;
                    guard.clock = clock;
                }
                if usb
                    .write_str(if accepted { "OK\n" } else { "ERR\n" })
                    .is_err()
                {
                    break;
                }
            }
        }
        let now_ms = Instant::now().as_millis();
        let touched = if TOUCH_ACTIVE_HIGH {
            touch_pin.is_high()
        } else {
            touch_pin.is_low()
        };
        let clock_eval = clock_snap.map(|(seconds, start)| (seconds, start.elapsed().as_secs()));
        let fajr_active = clock_eval.is_some_and(|(start, elapsed)| {
            let total = u64::from(start) + elapsed;
            let local_secs = u32::try_from(total % 86_400).unwrap_or_default();
            let day_idx = fajr_day.unwrap_or_else(|| usize::try_from(total / 86_400).unwrap_or(0));
            dismissed_fajr_day != Some(day_idx)
                && settings.fajr_config().wake_output(local_secs, day_idx).is_some()
        });

        if let Some(event) = touch.update(touched, now_ms) {
            match event {
                TouchEvent::SingleTap => {
                    if fajr_active {
                        if let Some((start, elapsed)) = clock_eval {
                            let day_idx = fajr_day
                                .unwrap_or_else(|| usize::try_from((u64::from(start) + elapsed) / 86_400).unwrap_or(0));
                            dismissed_fajr_day = Some(day_idx);
                        }
                        manual_mode = OverrideMode::ForceOff;
                    } else {
                        manual_mode = match manual_mode {
                            OverrideMode::ForceOff => OverrideMode::ForceOn,
                            OverrideMode::ForceOn => OverrideMode::ForceOff,
                            OverrideMode::Auto => {
                                if previous == (0, 0) {
                                    OverrideMode::ForceOn
                                } else {
                                    OverrideMode::ForceOff
                                }
                            }
                        };
                    }
                }
                TouchEvent::DoubleTap => {
                    manual_mode = OverrideMode::Auto;
                }
            }
            let mut guard = net::STATE.lock().await;
            guard.manual_mode = manual_mode;
        }

        let (next, force_duration_ms) = if let Some(prev) = fajr_preview {
            fajr_pattern_duty(prev.alert_mode, prev.brightness, prev.warmth, now_ms)
        } else if fajr_active && matches!(manual_mode, OverrideMode::Auto) {
            let f = settings.fajr_config();
            fajr_pattern_duty(f.alert_mode, f.brightness, f.warmth, now_ms)
        } else {
            let target = match manual_mode {
                OverrideMode::ForceOn => {
                    mylamp::duties(u16::from(manual_brightness), u16::from(manual_warmth))
                        .unwrap_or(MANUAL_ON_DUTY)
                }
                OverrideMode::ForceOff => (0, 0),
                OverrideMode::Auto => {
                    if dismissed_fajr_day == fajr_day && fajr_day.is_some() {
                        // Temporarily suppress today's Fajr wake-up after dismissal.
                        let mut s = settings;
                        let mut f = s.fajr_config();
                        f.enabled = false;
                        if let Some(next_s) = s.with_fajr(f) {
                            s = next_s;
                        }
                        s.output_with_fajr_day(clock_eval, fajr_day)
                    } else {
                        settings.output_with_fajr_day(clock_eval, fajr_day)
                    }
                }
            };
            (target, None)
        };

        if next != fade_target {
            let max_delta = next.0.abs_diff(previous.0).max(next.1.abs_diff(previous.1));
            fade_start = previous;
            fade_target = next;
            fade_started_at = Instant::now();
            fade_duration_ms = force_duration_ms.unwrap_or(if max_delta > 300 {
                450
            } else if max_delta > 100 {
                300
            } else {
                160
            });
        }

        let applied = if previous == fade_target || fade_duration_ms == 0 {
            fade_target
        } else {
            let elapsed = fade_started_at.elapsed().as_millis();
            if elapsed >= fade_duration_ms {
                fade_target
            } else {
                // Smoothstep ease-in-out in 10-bit fixed-point (0..=1024): 3p^2 - 2p^3.
                let p = u32::try_from((elapsed * 1024) / fade_duration_ms)
                    .unwrap_or(1024)
                    .min(1024);
                let p2 = (p * p) >> 10;
                let p3 = (p2 * p) >> 10;
                let ease = (3 * p2).saturating_sub(2 * p3).min(1024);
                (
                    lerp_duty(fade_start.0, fade_target.0, ease),
                    lerp_duty(fade_start.1, fade_target.1, ease),
                )
            }
        };

        if applied != previous {
            // Lower the outgoing channel before raising its replacement.
            if applied.0 <= previous.0 {
                cool.set_duty_hw(applied.0.into());
                warm.set_duty_hw(applied.1.into());
            } else {
                warm.set_duty_hw(applied.1.into());
                cool.set_duty_hw(applied.0.into());
            }
            previous = applied;
        }
        Timer::after_millis(15).await;
    }
}

fn fajr_pattern_duty(
    alert_mode: u8,
    brightness: u8,
    warmth: u8,
    now_ms: u64,
) -> ((u16, u16), Option<u64>) {
    let full = mylamp::duties(u16::from(brightness), u16::from(warmth)).unwrap_or(MANUAL_ON_DUTY);
    match alert_mode {
        0 => (full, Some(600)), // Steady gentle rise
        2 => {
            // Crisp flash: 400ms ON / 400ms OFF, instant snap (0ms fade).
            let target = if (now_ms % 800) < 400 { full } else { (0, 0) };
            (target, Some(0))
        }
        _ => {
            // Smooth breathing pulse: 1200ms smooth rise / 1200ms smooth dim.
            let target = if (now_ms % 2400) < 1200 {
                full
            } else {
                (full.0 / 25, full.1 / 25)
            };
            (target, Some(1050))
        }
    }
}

fn lerp_duty(start: u16, target: u16, ease_1024: u32) -> u16 {
    let delta = i32::from(target) - i32::from(start);
    let step = (delta * i32::try_from(ease_1024).unwrap_or(1024)) / 1024;
    u16::try_from((i32::from(start) + step).clamp(0, 1023)).unwrap_or(target)
}

#[embassy_executor::task]
async fn wifi_task(
    spawner: Spawner,
    wifi: esp_hal::peripherals::WIFI<'static>,
    initial: mylamp::Settings,
) {
    net::start(spawner, wifi, initial).await;
}

async fn halt() -> ! {
    core::future::pending().await
}
