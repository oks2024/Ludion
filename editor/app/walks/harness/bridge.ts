// Runs in the page before the editor: the internals `@tauri-apps/api` calls, with every command
// sent to Node and events listened to here; and the watch for error banners.

export const INVOKE = '__walkInvoke';
export const PROBLEM = '__walkProblem';

/** What the editor shows when something went wrong. */
const ERRORS =
  '[role="alert"], .connect-error, .vx-error, .vx-clip-error, .code-banner.danger, .term-error, .sys-error, .project-switcher-error, .project-name-error';

/** Frames a second the walks ask for. Playwright carries every frame of a socket on to Node, and an
 *  uncapped stream backs that pipe up until a busy machine answers no click and takes no screenshot. */
const FPS = 10;

export const BRIDGE = `(() => {
  // For the same pipe: the viewer asks a local engine for uncompressed frames.
  try { localStorage.setItem('ludion.editor.frameFormat', 'QOI'); } catch {}
  const send = WebSocket.prototype.send;
  WebSocket.prototype.send = function (data) {
    if (typeof data === 'string' && data.includes('"stream.subscribe"')) {
      const request = JSON.parse(data);
      if (request.params.channel === 'frames') {
        request.params.mode = { mode: 'latest_wins', max_fps: ${FPS} };
        data = JSON.stringify(request);
      }
    }
    return send.call(this, data);
  };
  const callbacks = new Map();
  const listeners = new Map();
  let nextId = 1;
  const transformCallback = (callback, once) => {
    const id = nextId++;
    callbacks.set(id, (data) => {
      if (once) callbacks.delete(id);
      return callback && callback(data);
    });
    return id;
  };
  const invoke = async (command, args = {}) => {
    if (command === 'plugin:event|listen') {
      const id = nextId++;
      listeners.set(id, { event: args.event, handler: args.handler });
      return id;
    }
    if (command === 'plugin:event|unlisten') {
      listeners.delete(args.eventId);
      return null;
    }
    // What the editor asks of its window; anything else goes to the host, which fails the walk.
    if (command === 'plugin:window|is_maximized') return false;
    if (/^plugin:window\\|(minimize|toggle_maximize|close|destroy)$/.test(command)) return null;
    const reply = await window.${INVOKE}(command, JSON.parse(JSON.stringify(args)));
    if ('error' in reply) throw reply.error;
    return reply.ok;
  };
  window.__TAURI_INTERNALS__ = {
    invoke,
    transformCallback,
    unregisterCallback: (id) => callbacks.delete(id),
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main', windowLabel: 'main' } },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: (_event, id) => listeners.delete(id) };
  window.__walkEmit = (event, payload) => {
    for (const [id, listener] of listeners) {
      if (listener.event === event) callbacks.get(listener.handler)?.({ event, id, payload });
    }
  };
  const seen = new WeakMap();
  const look = () => {
    for (const el of document.querySelectorAll(${JSON.stringify(ERRORS)})) {
      const text = (el.textContent || el.getAttribute('title') || '').trim();
      if (text !== '' && seen.get(el) !== text) {
        seen.set(el, text);
        window.${PROBLEM}('error banner', text);
      }
    }
  };
  new MutationObserver(look).observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
})();`;
