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
 * The blocks of a ready review as cards `{key, path, language, block, own}`,
 * in the order the daemon sends them, which is the order they are read in.
 *
 * Commits taken only because they were made since the session started may
 * hold another session's work. For those, `own` tells the files the
 * session's edit tools wrote, which the daemon sends first, from the rest.
 * For any other basis every block is the session's own.
 */
function reviewCards(review) {
  const shared = review.scope.basis === "sessionStart";
  return review.files.flatMap((file) =>
    file.blocks.map((block) => ({
      key: reviewKey(file.path, block),
      path: file.path,
      language: file.language,
      block,
      own: !shared || file.written,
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
 * What became of the note a verdict sent to the session `sessionId`, as
 * `{text, again}`; `again` says the note can be sent once more. Null when
 * the verdict sent nothing.
 */
function reviewOutcome(outcome, sessionId) {
  switch (outcome.state) {
    case "none":
      return null;
    case "delivered":
      return {
        text:
          outcome.sessionId === sessionId
            ? "Sent to the session."
            : "Sent to the session that continues this one.",
        again: false,
      };
    case "undelivered":
      return { text: `Recorded, but the session was not told: ${outcome.reason}`, again: true };
    case "unknown":
      return {
        text: "Recorded. The session took the note without answering and may not have it.",
        again: true,
      };
    default:
      throw new Error(`unknown feedback state ${outcome.state}`);
  }
}
