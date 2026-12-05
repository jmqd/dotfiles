// Works out what the Review tab shows from the review the daemon sends for
// a session: the order blocks are read in, where to read on after a
// verdict, and how a verdict changes the queue before trueflow is asked
// again. Nothing here touches the page, so tests/review.test.ts runs this
// file under Node as the browser loads it, as a classic script whose
// functions become globals.
//
// A ready review is `{scope, pending, omitted, files}`. Each file is
// `{path, language, written, blocks}` and each block `{hash, kind,
// startLine, endLine, change, text, cut, said}`, where `change` is
// `"content"` or `"deleted"` and `said` is null or the last rejection or
// comment as `{verdict, note, at}`.

/** Names one block of a review. The same text can stand twice in a file. */
function reviewKey(path, block) {
  return `${block.change}:${block.startLine}:${block.hash}:${path}`;
}

/**
 * The blocks of a ready review of the session `sessionId` as cards `{key,
 * path, language, owner, block, own}`, in the order the daemon sends them,
 * which is the order they are read in.
 *
 * `owner` is who the daemon takes to have written the file. Commits taken
 * only because they were made since the session started may hold another
 * session's work: for those, `own` tells the files that are this session's,
 * which the daemon sends first, from the rest. For any other basis the
 * commits are the session's own and so is every card.
 */
function reviewCards(review, sessionId) {
  const shared = review.scope.basis === "sessionStart";
  return review.files.flatMap((file) =>
    file.blocks.map((block) => ({
      key: reviewKey(file.path, block),
      path: file.path,
      language: file.language,
      owner: file.owner,
      block,
      own: !shared || (file.owner.kind === "session" && file.owner.session === sessionId),
    })),
  );
}

/** The card to start reading at: the first nothing was said of, else the first. */
function reviewStart(cards) {
  return (cards.find((card) => !card.block.said) ?? cards[0])?.key ?? null;
}

/** The card `step` places from `key`, stopping at the first and the last. */
function reviewStep(cards, key, step) {
  if (cards.length === 0) return null;
  const at = cards.findIndex((card) => card.key === key);
  if (at < 0) return cards[0].key;
  return cards[Math.min(cards.length - 1, Math.max(0, at + step))].key;
}

/**
 * Where to read on once a verdict is given on `key`: the next card nothing
 * was said of, looking on from the start after the last. When every other
 * card has been answered it is the card after `key`, and null when `key` is
 * the only card.
 */
function reviewAfter(cards, key) {
  const at = Math.max(0, cards.findIndex((card) => card.key === key));
  const others = [...cards.slice(at + 1), ...cards.slice(0, at)];
  return (others.find((card) => !card.block.said) ?? others[0])?.key ?? null;
}

/**
 * `review` once `verdict` is recorded on the block `key` at `at`, in
 * seconds: an approved block leaves the queue, and a rejection or a comment
 * becomes what was last said of it.
 */
function reviewApplied(review, key, verdict, note, at) {
  const approved = verdict === "approved";
  let left = 0;
  const files = review.files
    .map((file) => ({
      ...file,
      blocks: file.blocks.flatMap((block) => {
        if (reviewKey(file.path, block) !== key) return [block];
        if (!approved) return [{ ...block, said: { verdict, note, at } }];
        left += 1;
        return [];
      }),
    }))
    .filter((file) => file.blocks.length > 0);
  return { ...review, files, pending: review.pending - left };
}

/** How many cards nothing was said of, and how many wait on a change. */
function reviewCounts(cards) {
  const answered = cards.filter((card) => card.block.said).length;
  return { open: cards.length - answered, answered };
}

/**
 * The lines of a block as a reader counts them. trueflow counts from zero
 * and names the line after the last.
 */
function reviewLines(block) {
  const first = block.startLine + 1;
  const last = Math.max(first, block.endLine);
  return last === first ? `line ${first}` : `lines ${first}–${last}`;
}

/** Which commits a review covers, in one phrase. */
function reviewScopeText(scope) {
  switch (scope.basis) {
    case "branch":
      return `Commits on ${scope.branch} that ${scope.trunk} does not have`;
    case "sessionStart":
      return scope.branch
        ? `Commits on ${scope.branch} since this session started`
        : "Commits since this session started, with no branch checked out";
    case "newRepository":
      return "Everything in the working tree: no commit is older than this session";
    default:
      throw new Error(`unknown review basis ${scope.basis}`);
  }
}

/** Why a review cannot be shown. */
function reviewUnavailableText(review) {
  switch (review.reason) {
    case "noRepository":
      return "This session's folder is not in a git repository that has a commit.";
    case "noStart":
      return "When this session started is not recorded, so nothing says which commits here are its work.";
    case "failed":
      return `${review.program} could not answer: ${review.detail}`;
    default:
      throw new Error(`unknown review reason ${review.reason}`);
  }
}

/**
 * What became of the note a verdict on a block of `sessionId`'s review
 * sent, as `{text, again, among}`, or null when the verdict sent nothing.
 * `name` gives a session's name from its id, for a note that was for
 * another session than `sessionId`.
 *
 * `again` says the note did not surely arrive and can be sent to the same
 * session once more. `among` is set when the note was sent to no one
 * because no one session wrote the file: the sessions whose edit tools
 * wrote it, for the reviewer to pick from, or an empty list when none did
 * and any session may be picked.
 */
function reviewOutcome(outcome, sessionId, name) {
  const other = outcome.sessionId && outcome.sessionId !== sessionId;
  const who = other ? name(outcome.sessionId) : "the session";
  switch (outcome.state) {
    case "none":
      return null;
    case "delivered":
      return { text: `Sent to ${who}.`, again: false, among: null };
    case "undelivered":
      return { text: `Recorded, but ${who} was not told: ${outcome.reason}`, again: true, among: null };
    case "unknown":
      return {
        text: `Recorded, but ${who} took the note without answering and may not have it.`,
        again: true,
        among: null,
      };
    case "unsent":
      switch (outcome.owner.kind) {
        case "shared":
          return {
            text: "Recorded, and sent to no one: several sessions edited this file.",
            again: false,
            among: outcome.owner.sessions,
          };
        case "unknown":
          return {
            text: "Recorded, and sent to no one: no session's edit tools wrote this file.",
            again: false,
            among: [],
          };
        default:
          throw new Error(`a note to ${outcome.owner.kind} was not sent`);
      }
    default:
      throw new Error(`unknown feedback state ${outcome.state}`);
  }
}
