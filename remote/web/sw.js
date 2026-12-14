// gridterm remote: notifications only. Nothing is cached, so the page is
// always the one the server sends.
self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (e) => e.waitUntil(self.clients.claim()));

self.addEventListener('push', (e) => {
  let d = {};
  try { d = e.data ? e.data.json() : {}; } catch (_) { d = {}; }
  const title = typeof d.title === 'string' ? d.title : 'gridterm';
  const body = typeof d.body === 'string' ? d.body : '';
  const session = typeof d.session === 'string' && /^gt-[0-9a-f]{10}$/.test(d.session) ? d.session : '';
  e.waitUntil(self.registration.showNotification(title, {
    body, tag: session || 'gridterm', renotify: true,
    icon: '/icon-192.png', badge: '/icon-192.png', data: { session },
  }));
});

self.addEventListener('notificationclick', (e) => {
  e.notification.close();
  const s = (e.notification.data && e.notification.data.session) || '';
  const url = s ? '/#s=' + s : '/';
  e.waitUntil((async () => {
    const all = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    for (const c of all) {
      if (new URL(c.url).origin === self.location.origin) {
        c.postMessage({ open: s });
        return c.focus();
      }
    }
    return self.clients.openWindow(url);
  })());
});
