// The browser half of attache-web: xterm.js is the terminal attache-tui
// runs in. Bytes from the WebSocket are written into it untouched, and what
// it turns keys, mouse and pastes into goes back as bytes. The only other
// messages are text: `auth <token>` once, and `resize <cols> <rows>`.
'use strict';

const TOKEN_KEY = 'attache-web-token';

// The token arrives in the address's fragment (#token=…), which the browser
// never sends anywhere, or as `?token=…`: a link opened from a file on a
// phone reached the page with its fragment gone (2026-12-01), and the query
// survives that. Either way it is kept for this origin, so a reload or a
// bookmark of the bare address works, and taken out of the address bar.
(function takeToken() {
  const query = new URLSearchParams(location.search);
  const m = location.hash.match(/token=([0-9a-f]+)/);
  const token = m ? m[1] : query.get('token');
  if (token && /^[0-9a-f]+$/.test(token)) {
    localStorage.setItem(TOKEN_KEY, token);
    query.delete('token');
    const rest = query.toString();
    history.replaceState(null, '', location.pathname + (rest ? '?' + rest : ''));
  }
})();

const term = new Terminal({
  allowProposedApi: true,
  fontFamily: '"SF Mono", Menlo, "JetBrains Mono", "DejaVu Sans Mono", monospace',
  fontSize: 14,
  scrollback: 0, // the TUI and tmux own the history; this is one screen
  cursorBlink: false,
  theme: { background: '#1d1f21', foreground: '#c5c8c6', cursor: '#c5c8c6' },
  // The TUI asks for the cell size (CSI 16 t) to fit pictures to cells.
  windowOptions: { getCellSizePixels: true, getWinSizePixels: true },
});

const fit = new FitAddon.FitAddon();
term.loadAddon(fit);
// Wide characters counted the way tmux and the TUI count them; xterm.js's
// default table is Unicode 6, where most emoji are one cell.
term.loadAddon(new Unicode11Addon.Unicode11Addon());
term.unicode.activeVersion = '11';
// Pictures in the chat page: the TUI sends iTerm2's OSC 1337 to a terminal
// named attache-web, and this addon draws it.
term.loadAddon(new ImageAddon.ImageAddon({ sixelSupport: true, iipSupport: true }));
// OSC 52 from the TUI's copy goes to the system clipboard. Writing only:
// nothing in a pane gets to read the clipboard back through this page.
term.loadAddon(new ClipboardAddon.ClipboardAddon(undefined, {
  readText: () => '',
  writeText: (_selection, text) => navigator.clipboard.writeText(text),
}));

term.open(document.getElementById('term'));
// xterm.js's DOM renderer by default. The WebGL one left whole rows
// undrawn in headless Chrome (software GL) while the buffer held them —
// measured 2026-12-01 by reading `term.buffer` beside a screenshot — and a
// GPU browser has not been tried yet, so it is opt-in: `?renderer=webgl`.
if (new URLSearchParams(location.search).get('renderer') === 'webgl') try {
  const gl = new WebglAddon.WebglAddon();
  gl.onContextLoss(() => gl.dispose()); // falls back to the DOM renderer
  term.loadAddon(gl);
} catch (_) {
  // No WebGL: the DOM renderer is slower and draws the same thing.
}
fit.fit();
term.focus();
term.onTitleChange((t) => { document.title = t || 'Attaché'; });

const encoder = new TextEncoder();
let ws = null;

function send(data) {
  if (ws && ws.readyState === WebSocket.OPEN) ws.send(data);
}

term.onData((s) => send(encoder.encode(s)));
// Legacy mouse reports are bytes above 0x7f that must not be UTF-8 encoded.
term.onBinary((s) => send(Uint8Array.from(s, (c) => c.charCodeAt(0))));
term.onResize(({ cols, rows }) => send(`resize ${cols} ${rows}`));
new ResizeObserver(() => fit.fit()).observe(document.getElementById('term'));

const notice = document.getElementById('notice');
const noticeText = document.getElementById('notice-text');
const noticeButton = document.getElementById('notice-button');

function showNotice(text, button) {
  noticeText.textContent = text;
  noticeButton.style.display = button ? '' : 'none';
  notice.style.display = 'flex';
}

noticeButton.addEventListener('click', () => {
  notice.style.display = 'none';
  term.reset();
  connect();
  term.focus();
});

function connect() {
  const token = localStorage.getItem(TOKEN_KEY);
  if (!token) {
    showNotice('Open the address attache-web printed when it started, token included.', false);
    return;
  }
  const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
  ws = new WebSocket(`${scheme}://${location.host}/ws`);
  ws.binaryType = 'arraybuffer';
  ws.onopen = () => {
    ws.send(`auth ${token}`);
    ws.send(`resize ${term.cols} ${term.rows}`);
  };
  ws.onmessage = (e) => {
    if (e.data instanceof ArrayBuffer) term.write(new Uint8Array(e.data));
  };
  ws.onclose = (e) => {
    ws = null;
    if (e.code === 4000) {
      showNotice('attache-tui has quit. tmux and everything in it are still running.', true);
    } else if (e.code === 4001) {
      localStorage.removeItem(TOKEN_KEY);
      showNotice('The token was not accepted. Open the address attache-web printed, token included.', false);
    } else if (e.code === 4002) {
      showNotice(`attache-web could not start attache-tui (${e.reason}). Its own output says why.`, true);
    } else {
      showNotice('The connection to attache-web was lost.', true);
    }
  };
}

connect();
