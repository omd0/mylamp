const prefix = `mylamp-setup:${self.registration.scope}:`;
const version = `${prefix}15`;
const files = ['./', './index.html', './manifest.webmanifest', './lamp-192.png', './lamp-512.png'];

self.addEventListener('install', event => {
  self.skipWaiting();
  event.waitUntil(caches.open(version).then(cache => cache.addAll(files)));
});

self.addEventListener('activate', event => {
  event.waitUntil(
    caches.keys()
      .then(keys => Promise.all(keys
        .filter(key => key.startsWith(prefix) && key !== version)
        .map(key => caches.delete(key))))
      .then(() => self.clients.claim())
  );
});

self.addEventListener('fetch', event => {
  const request = event.request;
  const apiBase = new URL('api/', self.registration.scope).href;
  if (request.method !== 'GET' || !request.url.startsWith(self.registration.scope) || request.url.startsWith(apiBase)) return;
  event.respondWith(
    fetch(request, { cache: 'no-cache' })
      .then(response => {
        if (response.ok) {
          const copy = response.clone();
          caches.open(version).then(cache => cache.put(request, copy));
        }
        return response;
      })
      .catch(() => caches.match(request, { cacheName: version }))
  );
});
