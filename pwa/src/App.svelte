<script>
  import { onMount } from 'svelte';
  import { validate, clock } from './schedule.js';

  const storageKey = 'mylamp-schedule-v1';
  const settingsKey = 'mylamp-settings-v1';
  const fajrKey = 'mylamp-fajr-v1';
  const hostKey = 'mylamp-host-v1';
  const isLocalHost = typeof window !== 'undefined' && (
    window.location.hostname === 'mylamp.local' ||
    /^(\d{1,3}\.){3}\d{1,3}$/.test(window.location.hostname) ||
    window.location.hostname === 'localhost'
  );
  // On Cloudflare Worker / hosted origin, use same-origin `/api/athan` proxy (zero CORS!).
  // In Vite dev, use `/athan` dev proxy. Directly on ESP32, fall back to api.athan.omd0.dev.
  const athanBase = import.meta.env.DEV
    ? '/athan'
    : (isLocalHost ? 'https://api.athan.omd0.dev' : '/api/athan');

  const cities = [
    { slug: 'riyadh', label: 'Riyadh' },
    { slug: 'jeddah', label: 'Jeddah' },
    { slug: 'makkah', label: 'Makkah' },
    { slug: 'madinah', label: 'Madinah' },
    { slug: 'dammam', label: 'Dammam' },
    { slug: 'khobar', label: 'Khobar' },
    { slug: 'abha', label: 'Abha' },
    { slug: 'tabuk', label: 'Tabuk' },
    { slug: 'taif', label: 'Taif' },
    { slug: 'buraidah', label: 'Buraidah' }
  ];

  const tzOptions = [
    { label: 'UTC−08:00 (Pacific)', value: -480 },
    { label: 'UTC−05:00 (Eastern)', value: -300 },
    { label: 'UTC+00:00 (London / UTC)', value: 0 },
    { label: 'UTC+01:00 (Central Europe)', value: 60 },
    { label: 'UTC+02:00 (Cairo / EET)', value: 120 },
    { label: 'UTC+03:00 (Riyadh / AST)', value: 180 },
    { label: 'UTC+04:00 (Dubai / GST)', value: 240 },
    { label: 'UTC+05:30 (India / IST)', value: 330 },
    { label: 'UTC+08:00 (Singapore / CST)', value: 480 },
    { label: 'UTC+09:00 (Tokyo / JST)', value: 540 }
  ];

  const presets = [
    { label: 'Morning', brightness: 65, warmth: 45 },
    { label: 'Focus', brightness: 95, warmth: 15 },
    { label: 'Evening', brightness: 45, warmth: 80 },
    { label: 'Night', brightness: 12, warmth: 98 }
  ];

  let tab = $state('manual'); // 'manual' | 'schedule' | 'fajr' | 'time'
  let cache = $state('Preparing offline cache…');
  let status = $state('');
  let statusTone = $state('neutral'); // 'neutral' | 'ok' | 'error'
  let manualMode = $state('auto'); // 'on' | 'off' | 'auto'
  let manualBrightness = $state(65);
  let manualWarmth = $state(60);
  let manualStatus = $state('');
  let manualTone = $state('neutral');
  let manualTimer = null;
  let orbDragging = $state(false);
  let orbOffsetX = $state(0);
  let orbOffsetY = $state(0);
  let orbDragState = null;
  let lastLiveSendAt = 0;
  let settingsStatus = $state('');
  let settingsTone = $state('neutral');
  let fajrStatus = $state('');
  let fajrTone = $state('neutral');
  let lampClock = $state('');
  let lampSynced = $state(false);
  let lampIp = $state('');
  let activeHost = $state('');
  let isSecure = $state(typeof window !== 'undefined' && window.isSecureContext);
  let hideHttpsBanner = $state(false);
  let busy = $state(false);
  let dirty = $state(false);
  let draft = $state([]);
  let selectedIndex = $state(0);
  let autoSync = $state(true);
  let tzOffsetMin = $state(0);
  let nowMin = $state(currentMinutes());

  // 7-day Fajr wake-up state
  let fajrEnabled = $state(false);
  let fajrMode = $state('pulse'); // 'steady' | 'pulse' | 'flash'
  let fajrTesting = $state(false);
  let fajrTestTimer = null;
  let fajrCity = $state('riyadh');
  let fajrOffsetDir = $state('before'); // 'before' | 'after'
  let fajrOffsetMins = $state(0); // 0..60
  let fajrDuration = $state(15);
  let fajrBrightness = $state(75);
  let fajrWarmth = $state(60);
  let fajrDays = $state([]); // [{ date, fajr }]
  let fajrManual = $state('05:12');
  let fetchingFajr = $state(false);

  const signedFajrOffset = $derived(
    fajrOffsetDir === 'before' ? -Math.abs(Number(fajrOffsetMins) || 0) : Math.abs(Number(fajrOffsetMins) || 0)
  );

  function currentMinutes() {
    const d = new Date();
    return d.getHours() * 60 + d.getMinutes();
  }

  function toMinutes(value) {
    if (typeof value !== 'string' || !/^([01]\d|2[0-3]):[0-5]\d$/.test(value)) return 0;
    return Number(value.slice(0, 2)) * 60 + Number(value.slice(3));
  }

  function warmthToColor(warmth) {
    const w = Math.max(0, Math.min(100, Number(warmth) || 0)) / 100;
    // Interpolate cool daylight #a8d4ff -> neutral #fff6e6 -> warm amber #ff9f3f
    let r, g, b;
    if (w < 0.5) {
      const t = w / 0.5;
      r = Math.round(168 + (255 - 168) * t);
      g = Math.round(212 + (246 - 212) * t);
      b = Math.round(255 + (230 - 255) * t);
    } else {
      const t = (w - 0.5) / 0.5;
      r = 255;
      g = Math.round(246 + (159 - 246) * t);
      b = Math.round(230 + (63 - 230) * t);
    }
    return `rgb(${r}, ${g}, ${b})`;
  }

  function warmthToKelvin(warmth) {
    const w = Math.max(0, Math.min(100, Number(warmth) || 0));
    return Math.round(6500 - (w / 100) * 3800);
  }

  function intervalSegments(item) {
    const start = toMinutes(item.start);
    const end = toMinutes(item.end);
    if (start === end) return [];
    if (end > start) {
      return [{ left: (start / 1440) * 100, width: ((end - start) / 1440) * 100 }];
    }
    // Overnight wrap past midnight
    return [
      { left: (start / 1440) * 100, width: ((1440 - start) / 1440) * 100 },
      { left: 0, width: (end / 1440) * 100 }
    ];
  }

  const selected = $derived(
    draft.length > 0 ? draft[Math.min(selectedIndex, draft.length - 1)] : null
  );

  const previewColor = $derived(
    tab === 'manual'
      ? (manualMode === 'off' ? '#2a3535' : warmthToColor(manualWarmth))
      : (selected ? warmthToColor(selected.warmth) : '#2a3535')
  );

  const previewIntensity = $derived(
    tab === 'manual'
      ? (manualMode === 'on'
        ? Math.max(0.18, Math.min(1, (Number(manualBrightness) || 0) / 100))
        : (manualMode === 'auto' ? 0.25 : 0))
      : (selected ? Math.max(0.18, Math.min(1, (Number(selected.brightness) || 0) / 100)) : 0)
  );

  const previewKelvin = $derived(
    selected ? warmthToKelvin(selected.warmth) : null
  );

  const manualKelvin = $derived(warmthToKelvin(manualWarmth));

  function formatMinutes(total) {
    const wrapped = ((total % 1440) + 1440) % 1440;
    const h = Math.floor(wrapped / 60);
    const m = wrapped % 60;
    return `${String(h).padStart(2, '0')}:${String(m).padStart(2, '0')}`;
  }

  function todayIso() {
    const d = new Date();
    return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
  }

  function addMonthStr(ym) {
    const [y, m] = ym.split('-').map(Number);
    return m === 12 ? `${y + 1}-01` : `${y}-${String(m + 1).padStart(2, '0')}`;
  }

  async function fetchFajrWeek() {
    if (fetchingFajr) return;
    fetchingFajr = true;
    fajrTone = 'neutral';
    fajrStatus = 'Fetching 7-day Fajr schedule…';
    try {
      const today = todayIso();
      const startMonth = today.slice(0, 7);
      const url = `${athanBase}/v1/prayer-times/${encodeURIComponent(fajrCity.trim().toLowerCase())}/range?start=${startMonth}&months=1`;
      const res = await fetch(url);
      if (!res.ok) throw new Error(`Athan API returned HTTP ${res.status}.`);
      const data = await res.json();
      let days = Array.isArray(data.days) ? data.days : [];
      let upcoming = days.filter(d => d.date >= today && d.times?.fajr).slice(0, 7);

      if (upcoming.length < 7) {
        const nextUrl = `${athanBase}/v1/prayer-times/${encodeURIComponent(fajrCity.trim().toLowerCase())}/range?start=${addMonthStr(startMonth)}&months=1`;
        const nextRes = await fetch(nextUrl);
        if (nextRes.ok) {
          const nextData = await nextRes.json();
          const more = Array.isArray(nextData.days) ? nextData.days : [];
          upcoming = [...upcoming, ...more.filter(d => d.times?.fajr)].slice(0, 7);
        }
      }

      if (upcoming.length === 0) throw new Error('No Fajr times found for this city.');
      fajrDays = upcoming.map(d => ({ date: d.date, fajr: d.times.fajr }));
      fajrManual = fajrDays[0].fajr;
      fajrTone = 'ok';
      fajrStatus = `Loaded ${fajrDays.length} days for ${fajrCity}.`;
    } catch (error) {
      fajrTone = 'error';
      fajrStatus = error instanceof TypeError
        ? 'Blocked by CORS or offline. Enable CORS on api.athan.omd0.dev or use manual time below.'
        : error.message;
    } finally {
      fetchingFajr = false;
    }
  }

  function saveFajr() {
    const minutesList = fajrDays.length > 0
      ? fajrDays.slice(0, 7).map(d => toMinutes(d.fajr))
      : [toMinutes(fajrManual)];
    void postJson(
      '/api/fajr',
      {
        enabled: fajrEnabled,
        mode: fajrMode,
        pulse: fajrMode !== 'steady',
        offsetMin: signedFajrOffset,
        durationMin: Number(fajrDuration),
        brightness: Number(fajrBrightness),
        warmth: Number(fajrWarmth),
        days: minutesList
      },
      fajrEnabled ? `Fajr wake-up saved (${fajrMode}, ${minutesList.length} day${minutesList.length === 1 ? '' : 's'}).` : 'Fajr wake-up disabled.',
      'fajr'
    );
  }

  async function toggleFajrTest() {
    if (fajrTestTimer) {
      clearTimeout(fajrTestTimer);
      fajrTestTimer = null;
    }
    const nextActive = !fajrTesting;
    fajrTesting = nextActive;
    fajrTone = 'neutral';
    fajrStatus = nextActive ? `Testing ${fajrMode} alarm for 10s…` : 'Stopping alarm test…';
    try {
      const response = await lampFetch('/api/fajr/test', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(
          nextActive
            ? {
                active: true,
                mode: fajrMode,
                brightness: Number(fajrBrightness),
                warmth: Number(fajrWarmth)
              }
            : { active: false }
        )
      });
      if (!response.ok) {
        const detail = (await response.text().catch(() => '')).trim();
        throw new Error(detail || `Lamp rejected test (HTTP ${response.status}).`);
      }
      if (nextActive) {
        fajrTone = 'ok';
        fajrStatus = `Previewing "${fajrMode}" (${fajrBrightness}% · ${warmthToKelvin(fajrWarmth)}K) for 10s.`;
        fajrTestTimer = setTimeout(() => {
          fajrTesting = false;
          fajrTestTimer = null;
          if (fajrTone === 'ok') fajrStatus = 'Alarm preview finished.';
        }, 10_000);
      } else {
        fajrTone = 'ok';
        fajrStatus = 'Alarm preview stopped.';
      }
    } catch (error) {
      fajrTesting = false;
      fajrTone = 'error';
      fajrStatus = `Not confirmed: ${error.message}`;
    }
  }

  function lampCandidates() {
    const list = [];
    const add = (base) => {
      if (!list.includes(base) && (base === '' || window.location.origin !== base)) {
        list.push(base);
      }
    };
    if (isLocalHost) {
      add('');
    }
    if (activeHost && (activeHost.startsWith('http://') || activeHost.startsWith('https://'))) {
      add(activeHost);
    }
    const localProtos = window.location.protocol === 'https:'
      ? (isLocalHost ? ['https:'] : ['http:', 'https:'])
      : ['http:'];
    for (const proto of localProtos) {
      if (lampIp && /^(\d{1,3}\.){3}\d{1,3}$/.test(lampIp)) {
        add(`${proto}//${lampIp}`);
      }
      add(`${proto}//mylamp.local`);
    }
    return list;
  }

  async function lampFetch(path, options = {}) {
    let lastError;
    for (const base of lampCandidates()) {
      const controller = new AbortController();
      const timer = setTimeout(() => controller.abort(), 3500);
      try {
        const init = { ...options, signal: controller.signal };
        // Chrome Local Network Access: lets an HTTPS page reach http://mylamp.local or a LAN IP
        // via a one-click permission prompt instead of the "Insecure content" site setting.
        if (base.startsWith('http:') && window.location.protocol === 'https:') {
          init.targetAddressSpace = 'local';
        }
        const res = await fetch(`${base}${path}`, init);
        clearTimeout(timer);
        if (res.ok || res.status >= 400 && res.status < 500) {
          activeHost = base || window.location.host;
          return res;
        }
        lastError = new Error(`HTTP ${res.status}`);
      } catch (err) {
        clearTimeout(timer);
        lastError = err;
      }
    }
    throw lastError || new TypeError('Lamp unreachable');
  }

  async function discoverLampIp() {
    if (isLocalHost || import.meta.env.DEV) return;
    try {
      const controller = new AbortController();
      const timer = setTimeout(() => controller.abort(), 2500);
      const res = await fetch('/api/discover', { signal: controller.signal, cache: 'no-store' });
      clearTimeout(timer);
      if (!res.ok) return;
      const data = await res.json();
      if (typeof data.ip === 'string' && /^(\d{1,3}\.){3}\d{1,3}$/.test(data.ip)) {
        lampIp = data.ip;
        try { localStorage.setItem(hostKey, lampIp); } catch { /* ignore */ }
      }
    } catch {
      // Offline or discovery unavailable; fall back to saved IP / mDNS.
    }
  }

  async function loadState() {
    await discoverLampIp();
    try {
      const response = await lampFetch('/api/state');
      if (!response.ok) return;
      const data = await response.json();
      if (typeof data.ip === 'string' && data.ip) {
        lampIp = data.ip;
        try { localStorage.setItem(hostKey, lampIp); } catch { /* ignore */ }
      }
      if (Array.isArray(data.intervals)) {
        draft = data.intervals.slice(0, 12).filter(item => item && typeof item === 'object');
        if (selectedIndex >= draft.length) selectedIndex = Math.max(0, draft.length - 1);
      }
      if (typeof data.autoSync === 'boolean') autoSync = data.autoSync;
      if (typeof data.tzOffsetMin === 'number') tzOffsetMin = data.tzOffsetMin;
      if (typeof data.synced === 'boolean') lampSynced = data.synced;
      if (typeof data.clock === 'string') lampClock = data.clock;
      if (data.fajr && typeof data.fajr === 'object') {
        if (typeof data.fajr.enabled === 'boolean') fajrEnabled = data.fajr.enabled;
        if (data.fajr.mode === 'steady' || data.fajr.mode === 'pulse' || data.fajr.mode === 'flash') {
          fajrMode = data.fajr.mode;
        } else if (typeof data.fajr.pulse === 'boolean') {
          fajrMode = data.fajr.pulse ? 'pulse' : 'steady';
        }
        if (typeof data.fajr.offsetMin === 'number') {
          fajrOffsetDir = data.fajr.offsetMin < 0 ? 'before' : 'after';
          fajrOffsetMins = Math.abs(data.fajr.offsetMin);
        }
        if (typeof data.fajr.durationMin === 'number') fajrDuration = data.fajr.durationMin;
        if (typeof data.fajr.brightness === 'number') fajrBrightness = data.fajr.brightness;
        if (typeof data.fajr.warmth === 'number') fajrWarmth = data.fajr.warmth;
      }
      if (data.manual && typeof data.manual === 'object') {
        if (data.manual.mode === 'on' || data.manual.mode === 'off' || data.manual.mode === 'auto') {
          manualMode = data.manual.mode;
        }
        if (typeof data.manual.brightness === 'number') manualBrightness = data.manual.brightness;
        if (typeof data.manual.warmth === 'number') manualWarmth = data.manual.warmth;
      }
      dirty = false;
    } catch {
      // Offline or preview mode; keep local draft.
    }
  }

  onMount(() => {
    if (import.meta.env.DEV) {
      cache = 'Dev mode';
    } else if ('serviceWorker' in navigator) {
      navigator.serviceWorker.register('./sw.js')
        .then(() => navigator.serviceWorker.ready)
        .then(() => { cache = 'Ready offline'; })
        .catch(() => { cache = 'Offline unavailable'; });
    } else {
      cache = 'Online only';
    }
    void loadState();
    const tick = setInterval(() => { nowMin = currentMinutes(); }, 60_000);
    return () => clearInterval(tick);
  });

  try {
    const saved = JSON.parse(localStorage.getItem(storageKey) || '[]');
    if (Array.isArray(saved)) draft = saved.slice(0, 12).filter(item => item && typeof item === 'object');
    const savedSettings = JSON.parse(localStorage.getItem(settingsKey) || 'null');
    if (savedSettings && typeof savedSettings === 'object') {
      if (typeof savedSettings.autoSync === 'boolean') autoSync = savedSettings.autoSync;
      if (typeof savedSettings.tzOffsetMin === 'number') tzOffsetMin = savedSettings.tzOffsetMin;
    } else {
      tzOffsetMin = -new Date().getTimezoneOffset();
    }
    const savedHost = localStorage.getItem(hostKey);
    if (savedHost) lampIp = savedHost;
    const savedFajr = JSON.parse(localStorage.getItem(fajrKey) || 'null');
    if (savedFajr && typeof savedFajr === 'object') {
      if (typeof savedFajr.enabled === 'boolean') fajrEnabled = savedFajr.enabled;
      if (savedFajr.mode === 'steady' || savedFajr.mode === 'pulse' || savedFajr.mode === 'flash') {
        fajrMode = savedFajr.mode;
      } else if (typeof savedFajr.pulse === 'boolean') {
        fajrMode = savedFajr.pulse ? 'pulse' : 'steady';
      }
      if (typeof savedFajr.city === 'string') fajrCity = savedFajr.city;
      if (typeof savedFajr.offset === 'number') {
        fajrOffsetDir = savedFajr.offset < 0 ? 'before' : 'after';
        fajrOffsetMins = Math.abs(savedFajr.offset);
      }
      if (typeof savedFajr.duration === 'number') fajrDuration = savedFajr.duration;
      if (typeof savedFajr.brightness === 'number') fajrBrightness = savedFajr.brightness;
      if (typeof savedFajr.warmth === 'number') fajrWarmth = savedFajr.warmth;
      if (Array.isArray(savedFajr.days)) fajrDays = savedFajr.days.slice(0, 7);
      if (typeof savedFajr.manual === 'string') fajrManual = savedFajr.manual;
    }
  } catch {
    statusTone = 'error';
    status = 'Browser backup could not be read. Your lamp schedule was not changed.';
  }

  $effect(() => {
    try { localStorage.setItem(storageKey, JSON.stringify(draft)); }
    catch {
      statusTone = 'error';
      status = 'Browser backup could not be saved.';
    }
  });

  $effect(() => {
    try { localStorage.setItem(settingsKey, JSON.stringify({ autoSync, tzOffsetMin })); }
    catch {
      settingsTone = 'error';
      settingsStatus = 'Could not save time settings backup.';
    }
  });

  $effect(() => {
    try {
      localStorage.setItem(fajrKey, JSON.stringify({
        enabled: fajrEnabled,
        mode: fajrMode,
        pulse: fajrMode !== 'steady',
        city: fajrCity,
        offset: signedFajrOffset,
        duration: fajrDuration,
        brightness: fajrBrightness,
        warmth: fajrWarmth,
        days: fajrDays,
        manual: fajrManual
      }));
    } catch {
      // Ignore storage quota errors
    }
  });

  function markDirty() {
    dirty = true;
    if (statusTone === 'ok') status = '';
  }

  function addInterval() {
    if (draft.length >= 12 || busy) return;
    const lastEnd = draft.length > 0 ? draft[draft.length - 1].end : '08:00';
    const nextStart = lastEnd;
    const endHour = (Math.floor(toMinutes(nextStart) / 60) + 3) % 24;
    const nextEnd = `${String(endHour).padStart(2, '0')}:${nextStart.slice(3)}`;
    draft.push({ start: nextStart, end: nextEnd, brightness: 60, warmth: 55 });
    selectedIndex = draft.length - 1;
    markDirty();
  }

  function removeInterval(i) {
    draft.splice(i, 1);
    if (selectedIndex >= draft.length) {
      selectedIndex = Math.max(0, draft.length - 1);
    }
    markDirty();
  }

  function applyPreset(preset) {
    if (!selected) {
      draft.push({ start: '08:00', end: '12:00', brightness: preset.brightness, warmth: preset.warmth });
      selectedIndex = 0;
    } else {
      selected.brightness = preset.brightness;
      selected.warmth = preset.warmth;
    }
    markDirty();
  }

  async function postJson(path, payload, success, target = 'schedule') {
    if (busy) return;
    busy = true;
    const setMsg = (msg, tone) => {
      if (target === 'settings') {
        settingsStatus = msg;
        settingsTone = tone;
      } else if (target === 'fajr') {
        fajrStatus = msg;
        fajrTone = tone;
      } else {
        status = msg;
        statusTone = tone;
      }
    };
    setMsg('Sending to lamp…', 'neutral');
    try {
      const response = await lampFetch(path, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
      });
      if (!response.ok) {
        const detail = (await response.text().catch(() => '')).trim();
        throw new Error(detail || `Lamp rejected request (HTTP ${response.status}).`);
      }
      if (path === '/api/schedule') dirty = false;
      if (path === '/api/clock' || path === '/api/schedule') {
        lampSynced = true;
        lampClock = clock();
      }
      setMsg(success, 'ok');
    } catch (error) {
      const message = error instanceof TypeError || error?.name === 'AbortError'
        ? (window.location.protocol === 'https:' && !isLocalHost
          ? 'Lamp unreachable on local Wi-Fi. Make sure you are on home Wi-Fi and tap Allow when Chrome asks to access devices on your local network, or enter the lamp IP in the Time tab.'
          : 'Lamp unreachable via mDNS or saved local IP. Check Wi-Fi or update IP in Time tab.')
        : error.message;
      setMsg(`Not confirmed: ${message}`, 'error');
    } finally {
      busy = false;
    }
  }

  async function sendManual(nextMode = manualMode, nextBrightness = manualBrightness, nextWarmth = manualWarmth) {
    if (manualTimer) {
      clearTimeout(manualTimer);
      manualTimer = null;
    }
    manualMode = nextMode;
    manualBrightness = Number(nextBrightness);
    manualWarmth = Number(nextWarmth);
    manualTone = 'neutral';
    manualStatus = 'Updating lamp…';
    try {
      const response = await lampFetch('/api/manual', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          mode: manualMode,
          brightness: manualBrightness,
          warmth: manualWarmth
        })
      });
      if (!response.ok) {
        const detail = (await response.text().catch(() => '')).trim();
        throw new Error(detail || `Lamp rejected request (HTTP ${response.status}).`);
      }
      manualTone = 'ok';
      manualStatus = manualMode === 'on'
        ? `Lamp ON · ${manualBrightness}% · ${warmthToKelvin(manualWarmth)}K`
        : (manualMode === 'off' ? 'Lamp turned OFF (manual override).' : 'Returned to automatic schedule.');
    } catch (error) {
      const message = error instanceof TypeError || error?.name === 'AbortError'
        ? 'Lamp unreachable on local Wi-Fi. Check connection or update IP in Time tab.'
        : error.message;
      manualTone = 'error';
      manualStatus = `Not confirmed: ${message}`;
    }
  }

  function scheduleManualSend() {
    manualMode = 'on';
    if (manualTimer) clearTimeout(manualTimer);
    manualTimer = setTimeout(() => {
      manualTimer = null;
      void sendManual('on', manualBrightness, manualWarmth);
    }, 120);
  }

  function toggleManualPower() {
    void sendManual(manualMode === 'on' ? 'off' : 'on', manualBrightness, manualWarmth);
  }

  function handleOrbPointerDown(event) {
    if (event.button !== 0 && event.pointerType === 'mouse') return;
    event.currentTarget.setPointerCapture(event.pointerId);
    orbDragState = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      startBrightness: Number(manualBrightness),
      startWarmth: Number(manualWarmth),
      moved: false
    };
    orbDragging = true;
    orbOffsetX = 0;
    orbOffsetY = 0;
  }

  function handleOrbPointerMove(event) {
    if (!orbDragState || orbDragState.pointerId !== event.pointerId) return;
    const dx = event.clientX - orbDragState.startX;
    const dy = event.clientY - orbDragState.startY;
    if (!orbDragState.moved && Math.hypot(dx, dy) >= 8) {
      orbDragState.moved = true;
    }
    if (!orbDragState.moved) return;

    // Gentle magnetic puck offset following finger (±16px)
    orbOffsetX = Math.max(-16, Math.min(16, dx * 0.12));
    orbOffsetY = Math.max(-16, Math.min(16, dy * 0.12));

    // Ultra-fine control (~10 swipes for full 0..100% sweep):
    // Horizontal swipe -> CCT / Warmth (0..100), Vertical swipe (up = brighter) -> Brightness (1..100)
    const nextWarmth = Math.round(Math.max(0, Math.min(100, orbDragState.startWarmth + (dx / 1600) * 100)));
    const nextBrightness = Math.round(Math.max(1, Math.min(100, orbDragState.startBrightness - (dy / 1600) * 100)));
    if (nextWarmth !== manualWarmth || nextBrightness !== manualBrightness || manualMode !== 'on') {
      manualMode = 'on';
      manualWarmth = nextWarmth;
      manualBrightness = nextBrightness;
      const now = Date.now();
      if (now - lastLiveSendAt >= 90) {
        lastLiveSendAt = now;
        void sendManual('on', manualBrightness, manualWarmth);
      } else {
        scheduleManualSend();
      }
    }
  }

  function handleOrbPointerEnd(event) {
    if (!orbDragState || orbDragState.pointerId !== event.pointerId) return;
    const wasMoved = orbDragState.moved;
    orbDragState = null;
    orbDragging = false;
    orbOffsetX = 0;
    orbOffsetY = 0;
    if (!wasMoved) {
      toggleManualPower();
    } else {
      void sendManual('on', manualBrightness, manualWarmth);
    }
  }

  function applyManualPreset(preset) {
    void sendManual('on', preset.brightness, preset.warmth);
  }

  function apply() {
    try {
      validate(draft);
      const intervals = draft.map(item => ({
        start: item.start,
        end: item.end,
        brightness: Number(item.brightness),
        warmth: Number(item.warmth)
      }));
      void postJson('/api/schedule', { clock: clock(), intervals }, 'Saved to lamp and clock synced.');
    } catch (error) {
      statusTone = 'error';
      status = error.message;
    }
  }

  function syncClock() {
    void postJson('/api/clock', { clock: clock() }, 'Lamp clock synced.', 'settings');
  }

  let updatingApp = $state(false);

  async function updateApp() {
    if (updatingApp) return;
    updatingApp = true;
    cache = 'Updating…';
    try {
      if ('serviceWorker' in navigator) {
        const regs = await navigator.serviceWorker.getRegistrations();
        await Promise.all(regs.map(r => r.unregister()));
      }
      if ('caches' in window) {
        const keys = await caches.keys();
        await Promise.all(keys.map(k => caches.delete(k)));
      }
    } catch {
      // Ignore cache/SW cleanup errors and still force reload
    }
    const url = new URL(window.location.href);
    url.searchParams.set('_v', String(Date.now()));
    window.location.replace(url.toString());
  }

  function saveSettings() {
    void postJson(
      '/api/settings',
      { autoSync, tzOffsetMin: Number(tzOffsetMin) },
      autoSync ? 'Auto time sync enabled (checks every 6h).' : 'Auto time sync turned off.',
      'settings'
    );
  }
</script>

<div
  class="ambient-bg"
  style="--glow-color: {previewColor}; --glow-alpha: {(tab === 'manual' ? manualMode !== 'off' : Boolean(selected)) ? (previewIntensity * 0.28).toFixed(2) : '0.06'}"
  aria-hidden="true"
></div>

<div class="shell">
  <header class="topbar">
    <div class="brand">
      <img src="./lamp-192.png" width="32" height="32" alt="">
      <span>MyLamp</span>
    </div>
    <div class="status-pill" title="Offline cache status">
      <span class={['dot', lampSynced && 'synced']}></span>
      <span>{lampSynced && lampClock ? lampClock.slice(0, 5) : cache}</span>
      <button
        type="button"
        class="icon-btn"
        style="padding: 2px 4px; margin-left: 2px; line-height: 1;"
        title="Update PWA & clear cache"
        aria-label="Update PWA"
        disabled={updatingApp}
        onclick={updateApp}
      >
        ↻
      </button>
    </div>
  </header>

  {#if !isSecure && isLocalHost && !hideHttpsBanner}
    <section class="card https-banner" aria-label="Enable HTTPS for PWA installation">
      <div class="card-head">
        <h2>Enable HTTPS & Offline PWA</h2>
        <button type="button" class="icon-btn" onclick={() => { hideHttpsBanner = true; }} aria-label="Dismiss">✕</button>
      </div>
      <p class="note">
        Install the lamp's Root CA once (in Chrome Authorities or phone settings), then open the secure HTTPS address directly from ESP32:
      </p>
      <div class="https-actions">
        <a class="btn-secondary link-btn" href="/ca.crt" download="mylamp-ca.crt">1. Download CA Cert</a>
        <a class="btn-primary link-btn" href={`https://${window.location.hostname}/`}>2. Open HTTPS</a>
      </div>
    </section>
  {/if}

  <nav class="tabs tabs-4" aria-label="Primary">
    <button
      type="button"
      class={{ active: tab === 'manual' }}
      onclick={() => { tab = 'manual'; }}
    >
      <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
        <path d="M12 2v10"/>
        <path d="M18.4 6.6a9 9 0 1 1-12.77.04"/>
      </svg>
      Manual
    </button>
    <button
      type="button"
      class={{ active: tab === 'schedule' }}
      onclick={() => { tab = 'schedule'; }}
    >
      <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
        <circle cx="12" cy="12" r="9"/>
        <path d="M12 7v5l3 2"/>
      </svg>
      Schedule
    </button>
    <button
      type="button"
      class={{ active: tab === 'fajr' }}
      onclick={() => { tab = 'fajr'; }}
    >
      <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
        <path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/>
      </svg>
      Fajr
    </button>
    <button
      type="button"
      class={{ active: tab === 'time' }}
      onclick={() => { tab = 'time'; }}
    >
      <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
        <path d="M12 3v2m0 14v2M4.9 4.9l1.4 1.4m11.4 11.4 1.4 1.4M3 12h2m14 0h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/>
        <circle cx="12" cy="12" r="4"/>
      </svg>
      Time
    </button>
  </nav>

  {#if tab === 'manual'}
    <section class="hero" aria-label="Manual lamp control">
      <div class={['orb-stage', orbDragging && 'is-dragging']}>
        <span class="orb-axis axis-top" aria-hidden="true">Bright +</span>
        <span class="orb-axis axis-bottom" aria-hidden="true">Dim −</span>
        <span class="orb-axis axis-left" aria-hidden="true">Cool</span>
        <span class="orb-axis axis-right" aria-hidden="true">Warm</span>
        <button
          type="button"
          class={['orb-wrap orb-btn orb-draggable', orbDragging && 'is-dragging']}
          onpointerdown={handleOrbPointerDown}
          onpointermove={handleOrbPointerMove}
          onpointerup={handleOrbPointerEnd}
          onpointercancel={handleOrbPointerEnd}
          aria-label="Tap to toggle power, drag up or down for brightness, drag left or right for color temperature"
        >
          <div
            class="orb-halo"
            style="--orb-color: {previewColor}; --orb-opacity: {manualMode === 'on' ? (previewIntensity * 0.72).toFixed(2) : '0.08'}; transform: translate3d({orbOffsetX}px, {orbOffsetY}px, 0)"
          ></div>
          <div
            class={['orb', manualMode !== 'on' && 'is-off', orbDragging && 'is-dragging']}
            style="--orb-color: {previewColor}; --orb-opacity: {manualMode === 'on' ? Math.max(0.35, previewIntensity).toFixed(2) : '0.18'}; transform: translate3d({orbOffsetX}px, {orbOffsetY}px, 0) scale({orbDragging ? 1.06 : 1})"
          >
            {#if manualMode === 'on'}
              <span class="orb-value">{manualBrightness}%</span>
              <span class="orb-sub">{manualKelvin}K</span>
            {:else if manualMode === 'off'}
              <span class="orb-value off">OFF</span>
              <span class="orb-sub">Tap or drag</span>
            {:else}
              <span class="orb-value">AUTO</span>
              <span class="orb-sub">Schedule</span>
            {/if}
          </div>
        </button>
      </div>

      <div class="hero-meta">
        <p class="hero-title">
          {manualMode === 'on' ? 'Manual Light On' : (manualMode === 'off' ? 'Manual Light Off' : 'Following Schedule')}
        </p>
        <p class="hero-caption">
          Tap to toggle · Drag ↕ brightness · Drag ↔ color temp
        </p>
      </div>
    </section>

    <section class="card" aria-label="Power mode">
      <div class="card-head">
        <h2>Mode</h2>
        <span class="hint">{manualMode.toUpperCase()}</span>
      </div>
      <div class="seg-toggle seg-toggle-3">
        <button
          type="button"
          class={{ active: manualMode === 'on' }}
          onclick={() => sendManual('on', manualBrightness, manualWarmth)}
        >
          On
        </button>
        <button
          type="button"
          class={{ active: manualMode === 'off' }}
          onclick={() => sendManual('off', manualBrightness, manualWarmth)}
        >
          Off
        </button>
        <button
          type="button"
          class={{ active: manualMode === 'auto' }}
          onclick={() => sendManual('auto', manualBrightness, manualWarmth)}
        >
          Auto
        </button>
      </div>
    </section>

    <section class="presets" aria-label="Quick manual presets">
      {#each presets as preset}
        <button
          type="button"
          class="preset-chip"
          onclick={() => applyManualPreset(preset)}
        >
          <span class="preset-dot" style="background: {warmthToColor(preset.warmth)}; opacity: {0.4 + (preset.brightness / 100) * 0.6}"></span>
          <span>{preset.label}</span>
        </button>
      {/each}
    </section>

    <section class="card editor-card" aria-label="Manual brightness and warmth">
      <div class="card-head">
        <h2>Light Output</h2>
        <span class="hint">Full 10-bit PWM</span>
      </div>

      <div class="slider-group">
        <div class="slider-head">
          <label for="manual-brightness-slider">Brightness</label>
          <span class="mono">{manualBrightness}%</span>
        </div>
        <input
          id="manual-brightness-slider"
          class="slider brightness"
          type="range"
          min="1"
          max="100"
          bind:value={manualBrightness}
          oninput={scheduleManualSend}
        >
      </div>

      <div class="slider-group">
        <div class="slider-head">
          <label for="manual-warmth-slider">Color temperature</label>
          <span class="mono">{manualKelvin}K</span>
        </div>
        <input
          id="manual-warmth-slider"
          class="slider warmth"
          type="range"
          min="0"
          max="100"
          bind:value={manualWarmth}
          oninput={scheduleManualSend}
        >
        <div class="slider-ends" aria-hidden="true">
          <span>Cool daylight</span>
          <span>Warm amber</span>
        </div>
      </div>
    </section>

    {#if manualStatus}
      <p class={['toast', manualTone]} role="status" aria-live="polite">{manualStatus}</p>
    {/if}
  {:else if tab === 'schedule'}
    <!-- Hero Lamp Visualizer -->
    <section class="hero" aria-label="Selected light preview">
      <div class="orb-wrap">
        <div
          class="orb-halo"
          style="--orb-color: {previewColor}; --orb-opacity: {selected ? (previewIntensity * 0.65).toFixed(2) : '0.08'}"
        ></div>
        <div
          class={['orb', !selected && 'is-off']}
          style="--orb-color: {previewColor}; --orb-opacity: {selected ? Math.max(0.35, previewIntensity).toFixed(2) : '0.18'}"
        >
          {#if selected}
            <span class="orb-value">{selected.brightness}%</span>
            <span class="orb-sub">{previewKelvin}K</span>
          {:else}
            <span class="orb-value off">OFF</span>
            <span class="orb-sub">No schedule</span>
          {/if}
        </div>
      </div>

      <div class="hero-meta">
        {#if selected}
          <p class="hero-title">Interval {Math.min(selectedIndex, draft.length - 1) + 1} · {selected.start} – {selected.end}</p>
        {:else}
          <p class="hero-title">Lamp stays dark</p>
        {/if}
        <p class="hero-caption">
          {#if dirty}
            Unsaved changes in browser
          {:else}
            {draft.length} of 12 daily intervals
          {/if}
        </p>
      </div>
    </section>

    <!-- 24-Hour Timeline -->
    <section class="card timeline-card" aria-label="24-hour schedule timeline">
      <div class="card-head">
        <h2>24-Hour Timeline</h2>
        <span class="hint">{draft.length}/12</span>
      </div>
      <div class="timeline" role="list">
        {#each draft as item, i}
          {#each intervalSegments(item) as seg}
            <button
              type="button"
              class={['segment', i === selectedIndex && 'selected']}
              style="left: {seg.left}%; width: {Math.max(1.2, seg.width)}%; background: {warmthToColor(item.warmth)}; opacity: {0.35 + (Number(item.brightness) / 100) * 0.65}"
              title="Interval {i + 1}: {item.start}–{item.end} ({item.brightness}%)"
              aria-label="Select interval {i + 1}"
              onclick={() => { selectedIndex = i; }}
            ></button>
          {/each}
        {/each}
        <div class="now-marker" style="left: {(nowMin / 1440) * 100}%" title="Current local time"></div>
      </div>
      <div class="timeline-labels" aria-hidden="true">
        <span>00</span><span>06</span><span>12</span><span>18</span><span>24</span>
      </div>
    </section>

    <!-- Quick Mood Presets -->
    <section class="presets" aria-label="Quick light presets">
      {#each presets as preset}
        <button
          type="button"
          class="preset-chip"
          onclick={() => applyPreset(preset)}
        >
          <span class="preset-dot" style="background: {warmthToColor(preset.warmth)}; opacity: {0.4 + (preset.brightness / 100) * 0.6}"></span>
          <span>{preset.label}</span>
        </button>
      {/each}
    </section>

    <!-- Active Interval Editor -->
    {#if selected}
      <section class="card editor-card" aria-label="Edit selected interval">
        <div class="card-head">
          <h2>Edit Interval {Math.min(selectedIndex, draft.length - 1) + 1}</h2>
          <button
            type="button"
            class="icon-btn danger"
            aria-label="Remove interval {Math.min(selectedIndex, draft.length - 1) + 1}"
            onclick={() => removeInterval(Math.min(selectedIndex, draft.length - 1))}
          >
            Remove
          </button>
        </div>

        <div class="time-grid">
          <label class="field">
            <span>Start time</span>
            <input type="time" bind:value={selected.start} oninput={markDirty} required>
          </label>
          <label class="field">
            <span>End time</span>
            <input type="time" bind:value={selected.end} oninput={markDirty} required>
          </label>
        </div>

        <div class="slider-group">
          <div class="slider-head">
            <label for="brightness-slider">Brightness</label>
            <span class="mono">{selected.brightness}%</span>
          </div>
          <input
            id="brightness-slider"
            class="slider brightness"
            type="range"
            min="1"
            max="100"
            bind:value={selected.brightness}
            oninput={markDirty}
          >
        </div>

        <div class="slider-group">
          <div class="slider-head">
            <label for="warmth-slider">Color temperature</label>
            <span class="mono">{previewKelvin}K</span>
          </div>
          <input
            id="warmth-slider"
            class="slider warmth"
            type="range"
            min="0"
            max="100"
            bind:value={selected.warmth}
            oninput={markDirty}
          >
          <div class="slider-ends" aria-hidden="true">
            <span>Cool daylight</span>
            <span>Warm amber</span>
          </div>
        </div>
      </section>
    {/if}

    <!-- Compact Interval List -->
    <section class="card list-card" aria-label="All intervals">
      <div class="card-head">
        <h2>Intervals</h2>
        <button
          type="button"
          class="btn-ghost"
          id="add"
          disabled={draft.length >= 12 || busy}
          onclick={addInterval}
        >
          + Add interval
        </button>
      </div>

      {#if draft.length === 0}
        <p class="empty-state">
          No intervals yet. Add one above, or tap a preset to start. Applying an empty schedule clears the lamp.
        </p>
      {:else}
        <div class="interval-list">
          {#each draft as item, i}
            <button
              type="button"
              class={['interval-row', i === selectedIndex && 'selected']}
              onclick={() => { selectedIndex = i; }}
            >
              <span
                class="row-swatch"
                style="background: {warmthToColor(item.warmth)}; opacity: {0.35 + (Number(item.brightness) / 100) * 0.65}"
              ></span>
              <span class="row-time">{item.start} – {item.end}</span>
              <span class="row-meta">{item.brightness}% · {warmthToKelvin(item.warmth)}K</span>
            </button>
          {/each}
        </div>
      {/if}
    </section>

    {#if status}
      <p class={['toast', statusTone === 'ok' && 'ok', statusTone === 'error' && 'error']} role="status" aria-live="polite">
        {status}
      </p>
    {/if}

    <div class="action-bar">
      <button type="button" class="btn-primary" id="apply" disabled={busy} onclick={apply}>
        {busy ? 'Saving…' : dirty ? 'Apply schedule' : 'Save & sync schedule'}
      </button>
    </div>
  {:else if tab === 'fajr'}
    <!-- Fajr Wake-Up View -->
    <section class="card" aria-labelledby="fajr-title">
      <div class="card-head">
        <h2 id="fajr-title">Fajr Wake-Up (7 Days)</h2>
        <span class="hint">Umm al-Qura</span>
      </div>
      <p class="note">
        Loads a full week of Fajr prayer times from Athan API and saves them on the lamp so it runs independently for 7 days.
      </p>

      <label class="switch-row">
        <div>
          <span class="switch-title">Enable Fajr wake-up</span>
          <span class="switch-sub">Overrides dark schedule during wake window</span>
        </div>
        <input class="switch" type="checkbox" bind:checked={fajrEnabled} disabled={busy}>
      </label>

      <div class="field spaced-top">
        <span>Alarm style</span>
        <div class="seg-toggle seg-toggle-3" role="group" aria-label="Fajr alarm style">
          <button
            type="button"
            class={{ active: fajrMode === 'steady' }}
            onclick={() => { fajrMode = 'steady'; }}
            disabled={busy}
          >Steady</button>
          <button
            type="button"
            class={{ active: fajrMode === 'pulse' }}
            onclick={() => { fajrMode = 'pulse'; }}
            disabled={busy}
          >Pulse</button>
          <button
            type="button"
            class={{ active: fajrMode === 'flash' }}
            onclick={() => { fajrMode = 'flash'; }}
            disabled={busy}
          >Flash</button>
        </div>
        <span class="hint" style="margin-top: 4px;">
          {fajrMode === 'steady'
            ? 'Gentle continuous light'
            : (fajrMode === 'pulse' ? 'Smooth breathing wave every ~2.4s' : 'Sharp rapid flash (0.4s on / 0.4s off)')}
        </span>
      </div>

      <div class="time-grid spaced-top">
        <label class="field">
          <span>City</span>
          <select bind:value={fajrCity} disabled={busy || fetchingFajr}>
            {#each cities as c}
              <option value={c.slug}>{c.label}</option>
            {/each}
          </select>
        </label>
        <div class="field">
          <span>Week schedule</span>
          <button type="button" class="btn-secondary full-h" disabled={fetchingFajr || busy} onclick={fetchFajrWeek}>
            {fetchingFajr ? 'Loading…' : 'Fetch 7 days'}
          </button>
        </div>
      </div>

      <div class="field spaced-top">
        <span>Wake timing relative to Fajr</span>
        <div class="offset-row">
          <div class="seg-toggle" role="group" aria-label="Before or after Fajr">
            <button
              type="button"
              class={{ active: fajrOffsetDir === 'before' }}
              onclick={() => { fajrOffsetDir = 'before'; }}
              disabled={busy}
            >Before</button>
            <button
              type="button"
              class={{ active: fajrOffsetDir === 'after' }}
              onclick={() => { fajrOffsetDir = 'after'; }}
              disabled={busy}
            >After</button>
          </div>
          <label class="inline-mins">
            <input type="number" min="0" max="60" bind:value={fajrOffsetMins} disabled={busy}>
            <span>min</span>
          </label>
        </div>
      </div>

      <div class="time-grid spaced-top">
        <label class="field">
          <span>Duration (min)</span>
          <input type="number" min="1" max="60" bind:value={fajrDuration} disabled={busy}>
        </label>
        <div class="field">
          <span>Summary</span>
          <div class="offset-summary">
            {#if Number(fajrOffsetMins) === 0}
              Exact Fajr time
            {:else}
              {Math.abs(Number(fajrOffsetMins))} min {fajrOffsetDir} Fajr
            {/if}
          </div>
        </div>
      </div>

      <div class="slider-group">
        <div class="slider-head">
          <label for="fajr-brightness">Wake brightness</label>
          <span class="mono">{fajrBrightness}%</span>
        </div>
        <input id="fajr-brightness" class="slider brightness" type="range" min="1" max="100" bind:value={fajrBrightness}>
      </div>

      <div class="slider-group">
        <div class="slider-head">
          <label for="fajr-warmth">Color temperature</label>
          <span class="mono">{warmthToKelvin(fajrWarmth)}K</span>
        </div>
        <input id="fajr-warmth" class="slider warmth" type="range" min="0" max="100" bind:value={fajrWarmth}>
      </div>

      {#if fajrDays.length > 0}
        <div class="fajr-days">
          {#each fajrDays as d}
            <div class="fajr-row">
              <span class="mono">{d.date.slice(5)}</span>
              <span class="hint">Fajr {d.fajr}</span>
              <span class="wake-time">Wake {formatMinutes(toMinutes(d.fajr) + signedFajrOffset)}</span>
            </div>
          {/each}
        </div>
      {:else}
        <label class="field spaced-top">
          <span>Manual fallback Fajr time</span>
          <input type="time" bind:value={fajrManual} disabled={busy}>
        </label>
      {/if}

      <div class="time-grid spaced-top">
        <button
          type="button"
          class="btn-secondary full"
          id="test-fajr"
          disabled={busy}
          onclick={toggleFajrTest}
        >
          {fajrTesting ? 'Stop test' : 'Test alarm (10s)'}
        </button>
        <button type="button" class="btn-primary full" id="save-fajr" disabled={busy} onclick={saveFajr}>
          Save Fajr to lamp
        </button>
      </div>

      {#if fajrStatus}
        <p class={['toast', fajrTone === 'ok' && 'ok', fajrTone === 'error' && 'error']} role="status" aria-live="polite">
          {fajrStatus}
        </p>
      {/if}
    </section>
  {:else}
    <!-- Time & Sync View -->
    <section class="card time-hero">
      <span class="label-eyebrow">Lamp Clock</span>
      <div class="clock-readout">{lampSynced && lampClock ? lampClock : '--:--:--'}</div>
      <p class="hint">
        {lampSynced ? 'Synced with local time' : 'Not synced yet — sync once or enable NTP'}
      </p>
      <div class="row-actions">
        <button type="button" class="btn-secondary" id="sync" disabled={busy} onclick={syncClock}>
          Sync clock now
        </button>
      </div>
    </section>

    <section class="card settings-card" aria-labelledby="time-title">
      <h2 id="time-title">Automatic NTP Sync</h2>
      <p class="note">
        The lamp runs independently from its flash schedule with no continuous network stream. When enabled, it checks NTP on startup and once every 6 hours.
      </p>

      <label class="switch-row">
        <div>
          <span class="switch-title">Auto sync over Wi-Fi</span>
          <span class="switch-sub">Uses pool.ntp.org (UDP 123)</span>
        </div>
        <input class="switch" type="checkbox" bind:checked={autoSync} disabled={busy}>
      </label>

      <label class="field spaced">
        <span>Timezone offset</span>
        <select bind:value={tzOffsetMin} disabled={busy}>
          {#each tzOptions as option}
            <option value={option.value}>{option.label}</option>
          {/each}
          {#if !tzOptions.some(option => option.value === tzOffsetMin)}
            <option value={tzOffsetMin}>UTC{tzOffsetMin >= 0 ? '+' : ''}{tzOffsetMin / 60}</option>
          {/if}
        </select>
      </label>

      <button type="button" class="btn-primary full" id="save-settings" disabled={busy} onclick={saveSettings}>
        Save time settings
      </button>

      {#if settingsStatus}
        <p class={['toast', settingsTone === 'ok' && 'ok', settingsTone === 'error' && 'error']} role="status" aria-live="polite">
          {settingsStatus}
        </p>
      {/if}
    </section>

    <section class="card" aria-labelledby="conn-title">
      <div class="card-head">
        <h2 id="conn-title">Connection Fallback</h2>
        <span class="hint">{activeHost || 'Offline'}</span>
      </div>
      <p class="note">
        Connects to <strong>mylamp.local</strong> first and auto-saves the lamp's dynamic LAN IP (no fixed IP needed).
        {#if window.location.protocol === 'https:' && !isLocalHost}
          Chrome will ask once to allow access to devices on your local network — tap <em>Allow</em>.
        {/if}
      </p>
      <label class="field">
        <span>Fallback local IP</span>
        <input
          type="text"
          placeholder="192.168.1.42"
          bind:value={lampIp}
          onchange={() => { try { localStorage.setItem(hostKey, lampIp.trim()); } catch { /* ignore */ } }}
        >
      </label>
    </section>

    <section class="card" aria-labelledby="app-update-title">
      <div class="card-head">
        <h2 id="app-update-title">App Update</h2>
        <span class="hint">{cache}</span>
      </div>
      <p class="note">
        Clears the offline PWA cache and downloads the latest version without erasing your saved schedule or lamp IP.
      </p>
      <button type="button" class="btn-secondary full" disabled={updatingApp} onclick={updateApp}>
        {updatingApp ? 'Updating app…' : 'Update PWA now'}
      </button>
    </section>
  {/if}
</div>
