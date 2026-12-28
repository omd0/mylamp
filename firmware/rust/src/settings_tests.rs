use crate::Settings;

#[test]
fn shared_flash_round_trip_preserves_both_settings_in_either_order() -> Result<(), &'static str> {
    let initial = Settings::default();
    let wifi = "W1 686f6d65 3132333435363738";
    let schedule = "S1 23:59:59 22:00-00:00,50,25 00:00-00:01,100,100";
    let (network, _) = initial.command(wifi).ok_or("valid settings rejected")?;
    let (both, clock) = network.command(schedule).ok_or("valid settings rejected")?;
    let (timed, _) = initial.command(schedule).ok_or("valid settings rejected")?;
    assert!(both != network && both != timed);
    assert!(timed.command(wifi).ok_or("valid settings rejected")?.0 == both);
    let restored = Settings::decode(both.encode()).ok_or("valid settings rejected")?;
    assert!(restored == both);
    assert_eq!(restored.output(None), (0, 0));
    let (synced, now) = restored
        .command("T1 23:59:59")
        .ok_or("valid settings rejected")?;
    assert!(synced == both);
    assert_eq!(now, clock);
    let now = now.ok_or("missing clock")?;
    let at = |elapsed| synced.output(Some((now, elapsed)));
    assert_eq!(at(0), (384, 128));
    assert_eq!(at(1), (0, 1023));
    assert_eq!(at(61), (0, 0));
    assert_eq!(at(86400), (384, 128));
    assert!(
        restored
            .command("S1 12:00:00")
            .ok_or("valid settings rejected")?
            .0
            == network
    );
    Ok(())
}

#[test]
fn overnight_intervals_reject_overlap_but_allow_touching_edges() -> Result<(), &'static str> {
    let settings = Settings::default();
    let (overnight, _) = settings
        .command("S1 00:00:00 22:00-06:00,25,0 06:00-07:00,25,100")
        .ok_or("valid settings rejected")?;
    assert_eq!(overnight.output(Some((0, 0))), (256, 0));
    assert_eq!(overnight.output(Some((0, 21600))), (0, 256));
    for invalid in [
        "S1 24:00:00",
        "T1 12:59:60",
        "S1 12:00:00 22:00-06:00,25,0 05:59-08:00,50,50",
        "S1 00:00:00 00:00-00:00,10,50",
        "S1 00:00:00 00:00-23:59,10,101",
        "W1 00 3132333435363738",
        "W1 6162 3132",
    ] {
        assert!(settings.command(invalid).is_none());
    }
    assert!(Settings::decode([255; 192]).is_none());
    Ok(())
}

#[test]
fn time_config_and_wifi_plain_round_trip() -> Result<(), &'static str> {
    let settings = Settings::default()
        .with_wifi("MyHomeWifi", "supersecret")
        .ok_or("valid wifi rejected")?
        .with_time_config(true, 180)
        .ok_or("valid time config rejected")?;
    assert_eq!(
        settings.wifi_credentials(),
        Some(("MyHomeWifi", "supersecret"))
    );
    assert!(settings.time_config().auto_sync);
    assert_eq!(settings.time_config().tz_offset_min, 180);
    // 23:00 UTC + 3h = 02:00 local (7200s)
    assert_eq!(settings.time_config().local_seconds(23 * 3600), 2 * 3600);
    let restored = Settings::decode_v2(settings.encode_v2()).ok_or("v2 decode failed")?;
    assert!(restored == settings);
    assert!(settings.with_time_config(true, 900).is_none());
    assert!(settings.with_wifi("bad\nname", "12345678").is_none());
    Ok(())
}

#[test]
fn fajr_wakeup_and_pulse_override() -> Result<(), &'static str> {
    let mut days = [0_u16; 7];
    days[0] = 5 * 60 + 12; // 05:12
    days[1] = 5 * 60 + 13; // 05:13
    let fajr = crate::FajrConfig {
        enabled: true,
        alert_mode: 1,
        offset_min: 0,
        duration_min: 15,
        brightness: 100,
        warmth: 100,
        count: 2,
        days,
    };
    let settings = Settings::default().with_fajr(fajr).ok_or("valid fajr rejected")?;
    // Even seconds pulse off, odd seconds glow warm full.
    assert_eq!(settings.output(Some((5 * 3600 + 12 * 60, 0))), (0, 0));
    assert_eq!(settings.output(Some((5 * 3600 + 12 * 60, 1))), (0, 1023));
    // Outside window -> off.
    assert_eq!(settings.output(Some((5 * 3600 + 30 * 60, 1))), (0, 0));
    let restored = Settings::decode_v3(settings.encode_v3()).ok_or("v3 decode failed")?;
    assert!(restored == settings);
    Ok(())
}
