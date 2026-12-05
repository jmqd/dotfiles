// Works out what the Review tab shows from the review the daemon sends for
// a session: the order blocks are read in, where to read on after a
// verdict, and how a verdict changes the queue before trueflow is asked
// again. Nothing here touches the page, so tests/review.test.ts runs this
// file under Node as the browser loads it, as a classic script whose
// functions become globals.
//
// A ready review is `{scope, plan, asked, mixed, focus, pending, omitted,
// files}`. `plan` is what the review was narrowed to and `asked` what
// trueflow was told for it; `focus` is null, or what a focused pass comes
// to. Each file is `{path, language, owner, blocks}` and each block `{hash,
// kind, startLine, endLine, change, text, cut, said, reading}`, where
// `change` is `"content"` or `"deleted"`, `said` is null or the last
// rejection or comment as `{verdict, note, at}`, and `reading` is null or,
// in a focused pass, why the block was picked as `{seconds, why}`.

/** Names one block of a review. The same text can stand twice in a file. */
function reviewKey(path, block) {
  return `${block.change}:${block.startLine}:${block.hash}:${path}`;
}

/**
 * The blocks of a ready review of the session `sessionId` as cards `{key,
 * path, language, owner, block, own}`, in the order the daemon sends them,
 * which is the order they are read in.
 *
 * `owner` is who the daemon takes to have written the file. A review that
 * is `mixed` may hold other sessions' work: there `own` tells the files
 * that are this session's, which the daemon sends first, from the rest.
 * In any other review every card is the session's own.
 */
function reviewCards(review, sessionId) {
  const shared = review.mixed;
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

/** Whether `plan` leaves a review as it is: all of the session's commits. */
function reviewPlain(plan) {
  const narrowed = [plan.files, plan.dirs, plan.only, plan.exclude].some((names) => names.length > 0);
  return plan.range.kind === "session" && plan.pass.kind === "full" && !narrowed;
}

/** What a review reads, in one phrase: the session's commits, or what its plan names in their place. */
function reviewRangeText(scope, plan) {
  switch (plan.range.kind) {
    case "session":
      return reviewScopeText(scope);
    case "since":
      return `Commits${scope.branch ? ` on ${scope.branch}` : ""} since ${plan.range.commit.slice(0, 7)}`;
    case "uncommitted":
      return "Files with changes not yet committed";
    case "everything":
      return "Everything in the working tree, changed or not";
    default:
      throw new Error(`unknown review range ${plan.range.kind}`);
  }
}

/** What trueflow was told for a review, as one line, with commit ids cut short. */
function reviewCommand(asked) {
  const words = asked.map((word) => (/\s/.test(word) ? JSON.stringify(word) : word));
  return ["trueflow", "review", ...words]
    .join(" ")
    .replace(/\b[0-9a-f]{40}(?:[0-9a-f]{24})?\b/g, (commit) => commit.slice(0, 7));
}

/** A reading time as a reader says it. */
function reviewDuration(seconds) {
  return seconds < 90 ? `${seconds} s` : `${Math.round(seconds / 60)} min`;
}

/**
 * A ready review in one line: what is left to read and how long it takes,
 * what waits on a change, and what is listed nowhere.
 */
function reviewSummaryText(review, cards) {
  const { open, answered } = reviewCounts(cards);
  const seconds = cards.reduce((sum, card) => sum + (card.block.said ? 0 : (card.block.reading?.seconds ?? 0)), 0);
  return [
    `${open} to review`,
    review.focus && seconds > 0 && `about ${reviewDuration(seconds)} of reading`,
    answered > 0 && `${answered} waiting on a change`,
    review.focus?.leftOut > 0 && `${review.focus.leftOut} more outside this pass`,
    review.omitted > 0 && `${review.omitted} more after these`,
  ]
    .filter(Boolean)
    .join(" · ");
}

/** What a review that lists nothing says. */
function reviewNothingText(review) {
  if (review.focus?.leftOut > 0) {
    return `This pass picked nothing. ${review.focus.leftOut} blocks outside it are not approved.`;
  }
  return reviewPlain(review.plan)
    ? "Every block in these commits is approved."
    : "Nothing this asks for is waiting on a review.";
}

/**
 * What decides when a review is asked for again: a commit moves the head,
 * and a review of what is not committed changes with every edit.
 */
function reviewStamp(session, plan) {
  const edits = plan?.range.kind === "uncommitted" ? session.worktree?.dirtyCount : "";
  return `${session.worktree?.headOid ?? ""} ${session.branch ?? ""} ${edits ?? ""}`;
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
    case "plan":
      return `That cannot be reviewed here: ${review.detail}.`;
    default:
      throw new Error(`unknown review reason ${review.reason}`);
  }
}

/** Why a reviewer's words did not become a plan, or null when they did. */
function reviewPlanningText(answer) {
  switch (answer.state) {
    case "planned":
      return null;
    case "unclear":
      return answer.why;
    case "off":
      return "This daemon runs without a model, so it cannot read words. Enter with nothing typed reviews all of the session's commits.";
    case "failed":
      return `No plan came of that: ${answer.why}.`;
    case "unavailable":
      return reviewUnavailableText(answer);
    default:
      throw new Error(`unknown planning state ${answer.state}`);
  }
}

/**
 * What the model suggests a reviewer might say, as `{suggestions, note}`:
 * each suggestion `{words, plan}`, and `note` why there are none when that
 * is worth saying.
 */
function reviewSuggested(answer) {
  switch (answer.state) {
    case "ready":
      return { suggestions: answer.suggestions, note: null };
    case "off":
      return { suggestions: [], note: "Suggestions are off: this daemon runs without a model." };
    case "failed":
      return { suggestions: [], note: `No suggestions: ${answer.why}.` };
    // The review itself says why it cannot be shown.
    case "unavailable":
      return { suggestions: [], note: null };
    default:
      throw new Error(`unknown suggestions state ${answer.state}`);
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
