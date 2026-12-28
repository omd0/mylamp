const ATHAN_ORIGIN = 'https://api.athan.omd0.dev';
const PRIVATE_IPV4_RE = /^(10\.\d{1,3}\.\d{1,3}\.\d{1,3}|192\.168\.\d{1,3}\.\d{1,3}|172\.(1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3})$/;

function isValidPrivateIp(ip) {
  if (!ip || !PRIVATE_IPV4_RE.test(ip)) return false;
  return ip.split('.').every(n => Number(n) >= 0 && Number(n) <= 255);
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);

    // ESP32-C3 LAN IP beacon: registers its local IP under the home's public IP in edge cache.
    if (url.pathname === '/api/beacon') {
      const lanIp = (url.searchParams.get('ip') || '').trim();
      if (!isValidPrivateIp(lanIp)) {
        return new Response('Invalid IP', { status: 400 });
      }
      const pubIp = request.headers.get('CF-Connecting-IP') || 'unknown';
      const payload = JSON.stringify({ ip: lanIp, ts: Date.now() });
      const cache = caches.default;
      const makeEntry = () => new Response(payload, {
        headers: {
          'Content-Type': 'application/json',
          'Cache-Control': 'public, max-age=43200',
        },
      });
      await Promise.all([
        cache.put(new Request(`https://mylamp.omd0.dev/_beacon/${encodeURIComponent(pubIp)}`), makeEntry()),
        cache.put(new Request('https://mylamp.omd0.dev/_beacon/latest'), makeEntry()),
      ]);
      return new Response('OK', {
        status: 200,
        headers: { 'Cache-Control': 'no-store' },
      });
    }

    // PWA auto-discovery: returns the lamp's LAN IP for the caller's home network.
    if (url.pathname === '/api/discover') {
      const pubIp = request.headers.get('CF-Connecting-IP') || 'unknown';
      const cache = caches.default;
      const hit =
        (await cache.match(new Request(`https://mylamp.omd0.dev/_beacon/${encodeURIComponent(pubIp)}`))) ||
        (await cache.match(new Request('https://mylamp.omd0.dev/_beacon/latest')));
      const body = hit ? await hit.text() : JSON.stringify({ ip: null });
      return new Response(body, {
        status: 200,
        headers: {
          'Content-Type': 'application/json',
          'Cache-Control': 'no-store',
        },
      });
    }

    // Same-origin proxy for Athan API (eliminates browser CORS errors).
    if (url.pathname.startsWith('/api/athan/')) {
      if (request.method === 'OPTIONS') {
        return new Response(null, { status: 204 });
      }
      if (request.method !== 'GET') {
        return new Response('Method Not Allowed', { status: 405 });
      }
      const upstreamPath = url.pathname.slice('/api/athan'.length);
      if (!upstreamPath.startsWith('/v1/') && upstreamPath !== '/healthz') {
        return new Response('Not Found', { status: 404 });
      }
      const target = new URL(upstreamPath + url.search, ATHAN_ORIGIN);
      const upstream = await fetch(target.toString(), {
        method: 'GET',
        headers: { Accept: 'application/json' },
      });
      const headers = new Headers(upstream.headers);
      headers.set('Cache-Control', 'public, max-age=3600');
      console.log(JSON.stringify({ event: 'athan_proxy', path: upstreamPath, status: upstream.status }));
      return new Response(upstream.body, {
        status: upstream.status,
        headers,
      });
    }

    return new Response('Not Found', { status: 404 });
  },
};
