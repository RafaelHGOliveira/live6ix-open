// A host page card that folds from a button in its heading (the Chat card's pattern, live-chat spec 6;
// issue #87): the button's aria-expanded, the body's `hidden`, one localStorage key per card. `status`
// writes a short text after the title (`.fold-status`), so a folded card still says where it stands.

/**
 * @param {HTMLButtonElement} button the heading's button
 * @param {HTMLElement} body what folds
 * @param {string} key localStorage key; it holds 'open' or 'closed'
 * @param {{ open?: boolean, onChange?: (open: boolean) => void }} [options] `open`: before any choice was remembered
 */
export function foldCard(button, body, key, { open: initial = true, onChange } = {}) {
  let open = initial;
  let chosen = false; // the host clicked it, now or in an earlier visit
  try {
    const saved = localStorage.getItem(key);
    if (saved != null) [open, chosen] = [saved !== 'closed', true];
  } catch {}
  let statusEl = null;
  function draw() {
    body.hidden = !open;
    button.setAttribute('aria-expanded', String(open));
    onChange?.(open);
  }
  // `remember`: false for a fold an event did (a party request, a failed announce), not the host.
  function set(next, remember = true) {
    open = next;
    if (remember) {
      chosen = true;
      try { localStorage.setItem(key, open ? 'open' : 'closed'); } catch {}
    }
    draw();
  }
  button.setAttribute('aria-controls', body.id);
  button.addEventListener('click', () => set(!open));
  draw();
  return {
    get open() { return open; },
    get chosen() { return chosen; },
    set,
    // A text, or a list of texts and nodes (Discord's channel and server in their own look).
    status(content) {
      if (!statusEl) {
        statusEl = Object.assign(document.createElement('span'), { className: 'fold-status' });
        button.append(statusEl);
      }
      statusEl.replaceChildren(...[content].flat());
      statusEl.title = statusEl.textContent; // it may be cut with an ellipsis
    },
  };
}

// A <details> that remembers the host's choice under `key` (Advanced encoder settings): a click on its
// summary (or Enter/Space, which click it) is the host's choice; `suggest` opens or folds it only until
// the host chose, so a redraw never undoes a choice.
/**
 * @param {HTMLDetailsElement} details
 * @param {string} key localStorage key; it holds 'open' or 'closed'
 */
export function foldDetails(details, key) {
  let chosen = false;
  try {
    const saved = localStorage.getItem(key);
    if (saved != null) [details.open, chosen] = [saved !== 'closed', true];
  } catch {}
  // The click runs before the summary's own toggle: the next state is the opposite of the current one.
  details.querySelector('summary').addEventListener('click', () => {
    chosen = true;
    try { localStorage.setItem(key, details.open ? 'closed' : 'open'); } catch {}
  });
  return {
    get chosen() { return chosen; },
    suggest(open) { if (!chosen && details.open !== open) details.open = open; },
  };
}
