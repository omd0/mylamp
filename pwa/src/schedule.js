export function validate(draft) {
  const ranges = [];
  for (let i = 0; i < draft.length; i++) {
    const item = draft[i];
    const time = value => typeof value === 'string' && /^([01]\d|2[0-3]):[0-5]\d$/.test(value);
    const integer = (value, min, max) => /^\d+$/.test(String(value)) && Number(value) >= min && Number(value) <= max;
    if (!time(item.start) || !time(item.end) || item.start === item.end ||
        !integer(item.brightness, 1, 100) || !integer(item.warmth, 0, 100)) {
      throw new Error(`Check interval ${i + 1}: use different valid times, brightness 1–100 and warmth 0–100.`);
    }
    const minutes = value => Number(value.slice(0, 2)) * 60 + Number(value.slice(3));
    const start = minutes(item.start);
    const end = minutes(item.end);
    const parts = end > start ? [[start, end]] : [[start, 1440], [0, end]];
    for (const [a, b] of parts) {
      if (a === b) continue;
      if (ranges.some(([c, d]) => a < d && c < b)) throw new Error(`Interval ${i + 1} overlaps another interval.`);
      ranges.push([a, b]);
    }
  }
}

export function clock() {
  const now = new Date();
  return [now.getHours(), now.getMinutes(), now.getSeconds()].map(n => String(n).padStart(2, '0')).join(':');
}
