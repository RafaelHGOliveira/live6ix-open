// Pure logic for the host page's Party card (Party spec #12, 5): the words for a `party` message.

// The link field's limit, as live-control checks it (protocol.js MAX_LINK).
export const MAX_LINK = 512;

// One line per notice kind, in plain words.
const NOTICES = {
  accepted: 'Your party request was accepted.',
  declined: 'Your party request was declined. You can ask again in a minute.',
  left: 'That live ended before answering.',
  bad_link: 'That isn\'t a live link from this site. Paste the viewers\' link of the other live.',
  own_live: 'That\'s the link to your own live.',
  no_live: 'That live has ended or doesn\'t exist.',
  already_together: 'You\'re already together with that live.',
  pending: 'Cancel your request before asking another live.',
  wait: 'You asked that live less than a minute ago. Try again in a minute.',
  full: 'A party holds at most 8 lives.',
};

export const noticeLine = (notice) => (notice ? NOTICES[notice.kind] ?? null : null);

// What the card shows for a `party` message (null before the first one): the field only while no
// request is out, the help line only while there is nothing else to show.
export function partyView(m) {
  const members = m?.members ?? [];
  const sent = m?.sent ?? null;
  const received = m?.received ?? [];
  return {
    help: members.length === 0 && !sent && received.length === 0,
    form: !sent,
    notice: noticeLine(m?.notice),
    sent: sent && { ...sent, text: `Waiting for ${sent.name}…` },
    received: received.map((r) => ({ ...r, text: `${r.name} wants to party` })),
    members,
  };
}

// The received requests in `next` that `before` didn't have: each one rings the Chime once.
export function newRequests(before, next) {
  const known = new Set((before?.received ?? []).map((r) => r.id));
  return (next?.received ?? []).filter((r) => !known.has(r.id));
}

// The folded card's heading (issue #88), from partyView: a request to answer first, then one out,
// then who is in the party.
export function partyStatus(view) {
  const n = view?.received.length ?? 0;
  if (n) return n === 1 ? '1 request' : `${n} requests`;
  if (view?.sent) return view.sent.text;
  const members = view?.members ?? [];
  if (!members.length) return 'No party';
  return members.length === 1 ? `With ${members[0].name}` : `With ${members[0].name} and ${members.length - 1} more`;
}

// Whether `next` opens the folded card (issue #88): a request that wasn't there before, but not on the
// first `party` after a load (`before` null), so a reload leaves it as the host left it.
export const partyUnfolds = (before, next) => !!before && newRequests(before, next).length > 0;
