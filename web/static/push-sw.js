// Blazer's service worker: the half of the browser notices that works with the
// tab closed. The server (crates/blazer-server/src/push.rs) sends a small JSON
// payload; this file turns it into a notification and opens the session the
// person taps.
//
// It deliberately does no caching: the app is a SvelteKit SPA whose own code
// handles being stale (src/lib/staleClient.ts), and a second cache here would
// only serve old builds.

self.addEventListener('install', () => {
  self.skipWaiting();
});

self.addEventListener('activate', (event) => {
  event.waitUntil(self.clients.claim());
});

function payloadOf(event) {
  if (!event.data) return { title: 'Blazer', body: '' };
  try {
    return event.data.json();
  } catch {
    try {
      return { title: 'Blazer', body: event.data.text() };
    } catch {
      return { title: 'Blazer', body: '' };
    }
  }
}

self.addEventListener('push', (event) => {
  const payload = payloadOf(event);
  const sessionId = payload.session_id || '';
  event.waitUntil(
    self.registration.showNotification(payload.title || 'Blazer', {
      body: payload.body || '',
      icon: '/favicon.png',
      badge: '/favicon.png',
      tag: sessionId ? `blazer:${sessionId}` : 'blazer',
      renotify: false,
      data: {
        session_id: sessionId,
        origin: payload.origin || 'chat',
      },
    }),
  );
});

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  const data = event.notification.data || {};
  const query = data.session_id
    ? `?session=${encodeURIComponent(data.session_id)}&origin=${encodeURIComponent(data.origin || 'chat')}`
    : '';
  const target = new URL(`/${query}`, self.location.origin).href;

  event.waitUntil(
    (async () => {
      const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
      for (const client of windows) {
        if (!client.url.startsWith(self.location.origin)) continue;
        await client.focus();
        // Same tab, no reload: the page opens the session from the message.
        client.postMessage({ type: 'blazer:open-session', ...data });
        return;
      }
      await self.clients.openWindow(target);
    })(),
  );
});
