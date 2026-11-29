// The chat's message list and field (live-chat spec 5.2), built inside `root`: the viewer's side
// panel and the host's card use the same one. The page owns the socket and says when the chat is
// seen (seen()); a message that arrives unseen counts on `badge` and, given `toasts`, shows there
// for TOAST_MS. Every name and text is viewer input: textContent only.
import { MAX_CHAT, CHAT_KEEP, CHAT_BURST, CHAT_PAGE_WINDOW_MS, TOAST_MS, TOASTS, cleanChat, rateLimiter, unreadLabel, nameColor } from './chat.js';

const SVG = 'http://www.w3.org/2000/svg';
const span = (className, textContent) => Object.assign(document.createElement('span'), { className, textContent, dir: 'auto' });
const time = (at) => new Date(at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });

// A Discord login's mark, as the room list draws it (page.js discordMark).
function discordMark() {
  const svg = document.createElementNS(SVG, 'svg');
  svg.setAttribute('class', 'icon discord-mark');
  svg.setAttribute('role', 'img');
  svg.setAttribute('aria-label', 'Discord');
  const use = document.createElementNS(SVG, 'use');
  use.setAttribute('href', '#i-discord');
  svg.append(use);
  return svg;
}

// One message: the marks, the name in its color, the text.
function line(m) {
  const li = document.createElement('li');
  li.append(span('chat-time', time(m.at)));
  if (m.host) li.append(span('chat-host', 'HOST'));
  if (m.discord) li.append(discordMark());
  const name = span('chat-name', m.name);
  name.dataset.color = String(nameColor(m.name));
  li.append(name, span('chat-text', m.text));
  return li;
}

// who: the name this page writes as, shown under the field (viewer page, spec 3.4); null shows none.
export function chatPanel(root, { send, badge, toasts = null, who = null, onUnread = () => {}, onArrive = () => {} }) {
  const list = Object.assign(document.createElement('ol'), { className: 'chat-list', tabIndex: 0 });
  list.setAttribute('role', 'log');
  list.setAttribute('aria-label', 'Chat messages');
  const more = Object.assign(document.createElement('button'), { type: 'button', className: 'chat-more', textContent: 'New messages ↓', hidden: true });
  const input = Object.assign(document.createElement('input'), {
    type: 'text', maxLength: MAX_CHAT, placeholder: 'Send a message', autocomplete: 'off', enterKeyHint: 'send', disabled: true,
  });
  input.setAttribute('aria-label', 'Chat message');
  const form = Object.assign(document.createElement('form'), { className: 'chat-form', noValidate: true });
  form.append(more, input); // the pill rides the form: 8px over the field whatever follows it
  const note = Object.assign(document.createElement('p'), { className: 'help chat-note' });
  note.setAttribute('role', 'status');
  root.append(list, form, note);
  if (who) root.append(Object.assign(document.createElement('p'), { className: 'help chat-who', textContent: `You chat as ${who}.` }));

  // The server's burst over a longer window: it counts arrival times, this page send times (spec 3.5).
  const limiter = rateLimiter(CHAT_BURST, CHAT_PAGE_WINDOW_MS);
  let online = false;
  let closed = false; // the page won't reconnect: the field stays off, the list readable
  let slowUntil = 0;
  let slowTimer = null;
  let seen = false;
  let unread = 0;
  // The reader is at the newest message. A hidden list (display: none) can't tell, so it keeps
  // the last answer, and the ResizeObserver scrolls down when the list shows again.
  let stuck = true;
  const atBottom = () => list.scrollHeight - list.scrollTop - list.clientHeight < 24;
  list.addEventListener('scroll', () => {
    if (list.clientHeight) stuck = atBottom();
    if (stuck) more.hidden = true;
  });
  new ResizeObserver(() => { if (stuck) list.scrollTop = list.scrollHeight; }).observe(list);
  more.addEventListener('click', () => { list.scrollTop = list.scrollHeight; });

  function append(entries) {
    list.append(...entries.map(line));
    while (list.children.length > CHAT_KEEP) list.firstElementChild.remove();
    if (stuck) list.scrollTop = list.scrollHeight;
    else more.hidden = false;
  }

  function drawNote() {
    input.disabled = closed || !online;
    note.textContent = closed ? 'Chat closed.' : !online ? 'Reconnecting…' : Date.now() < slowUntil ? 'Slow down a little.' : '';
  }
  // The page's own limit (CHAT_BURST in CHAT_PAGE_WINDOW_MS): the text stays in the field and the
  // note says why until a send fits again.
  function slow() {
    slowUntil = limiter.freeAt();
    clearTimeout(slowTimer);
    slowTimer = setTimeout(drawNote, slowUntil - Date.now() + 50);
    drawNote();
  }
  form.addEventListener('submit', (e) => {
    e.preventDefault();
    const text = cleanChat(input.value);
    if (closed || !online || !text) return;
    if (!limiter.allow(Date.now())) return slow();
    send({ type: 'chat_send', text });
    input.value = '';
  });

  function setUnread(n) {
    if (n === unread) return;
    const grew = n > unread;
    unread = n;
    badge.textContent = unreadLabel(n);
    badge.hidden = n === 0;
    if (grew) {
      badge.classList.remove('pulse');
      void badge.offsetWidth; // restarts the animation
      badge.classList.add('pulse');
    }
    onUnread(n);
  }
  function toast(m) {
    if (!toasts) return;
    const t = line(m);
    toasts.append(t);
    while (toasts.children.length > TOASTS) toasts.firstElementChild.remove();
    setTimeout(() => t.remove(), TOAST_MS);
  }

  return {
    // The room's last messages, on every (re)connection: they replace the list, and count as read.
    history(messages) {
      list.replaceChildren();
      more.hidden = true;
      stuck = true;
      append(messages);
    },
    add(m) {
      append([m]);
      onArrive(m, seen);
      if (seen) return;
      setUnread(unread + 1);
      toast(m);
    },
    // final: the socket closed and the page won't reconnect (ended, invalid link, room full,
    // removed): "Chat closed." for good; nothing turns it back on.
    online(on, final = false) {
      online = on;
      closed ||= final;
      drawNote();
    },
    // The page moved to another live: the field can turn on again (call-tabs spec 6.3).
    reopen() {
      closed = false;
      drawNote();
    },
    seen(on) {
      seen = on;
      if (on) setUnread(0);
    },
  };
}
