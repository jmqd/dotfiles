"""Measure writing style: profile texts, compare two sets, or test candidate authors.

Run: python3 <skill>/scripts/stylo.py {profile,compare,attribute} ...

Reads UTF-8 .txt and .md files and prints Markdown. Changes nothing, uses only
the standard library, and gives the same output for the same input and seed.
Rule IDs in the comments refer to ../rules.md.
"""

from __future__ import annotations

import argparse
import math
import random
import re
import sys
import unicodedata
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, NamedTuple, Optional, Sequence, Set, Tuple

SUFFIXES = {".txt", ".md"}
MATTR_WINDOW = 100
MIN_UNIT_WORDS = MATTR_WINDOW
FREQUENT_WORDS = 50
PERMUTATIONS = 2000
# With at least this many documents a side, documents are the units (SIZE-4).
MIN_DOCUMENTS = 5

ROUNDS = 100
FEATURE_GROUPS = 20
NAMING_SHARE = 0.80
MAX_TRIALS = 200
# Upper 95% bounds on the rate of wrongly naming the author (CLAIM-3).
SUPPORTED_BOUND = 0.05
WEAK_BOUND = 0.20

WORD = re.compile(r"[^\W\d_]+(?:'[^\W\d_]+)*")
SENTENCE_END = re.compile(r"(?<=[.!?…])[\"')\]]*\s+|\n\s*\n")
# Scripts written without spaces: Thai, Lao, Myanmar, Khmer, kana, Han.
UNSPACED = re.compile(r"[\u0e00-\u0eff\u1000-\u109f\u1780-\u17ff\u3040-\u30ff\u3400-\u9fff]")
# Which quote and dash characters appear is usually the software's choice.
TYPOGRAPHY = str.maketrans({"‘": "'", "’": "'", "“": '"', "”": '"', "–": "—", "\u00a0": " "})

MARKS = {
    "commas": re.compile(r","),
    "semicolons": re.compile(r";"),
    "colons": re.compile(r":"),
    "dashes": re.compile(r"—"),
    "parentheses": re.compile(r"\("),
    "question marks": re.compile(r"\?"),
    "exclamation marks": re.compile(r"!"),
    "double quotes": re.compile(r'"'),
}


class InputError(Exception):
    """The input cannot support the requested measurement."""


class Document(NamedTuple):
    name: str
    text: str
    words: List[str]
    dropped: int


def tokenize(text: str) -> List[str]:
    return WORD.findall(text.lower())


def clean(raw: str) -> str:
    """Drop what the author did not write as prose, and unify typography (TEXT-3)."""
    text = unicodedata.normalize("NFC", raw).translate(TYPOGRAPHY)
    text = re.sub(r"(?ms)^(```|~~~).*?^\1[^\n]*$", "", text)
    text = re.sub(r"(?m)^\s*>.*$", "", text)
    text = re.sub(r"`[^`\n]*`", " ", text)
    text = re.sub(r"\]\([^)\s]*\)", "]", text)
    text = re.sub(r"https?://\S+", " ", text)
    text = re.sub(r"[*_#|\[\]]+", "", text)
    return re.sub(r"\s*--+\s*", "—", text)


def read_document(path: Path) -> Document:
    try:
        raw = path.read_text(encoding="utf-8-sig")
    except UnicodeDecodeError as error:
        raise InputError(f"{path} is not UTF-8 text; convert it first") from error
    except OSError as error:
        raise InputError(f"cannot read {path}: {error.strerror}") from error
    text = clean(raw)
    letters = sum(map(str.isalpha, text))
    if letters and len(UNSPACED.findall(text)) > letters / 10:
        raise InputError(f"{path} uses a script without spaces between words, which this tool cannot split")
    words = tokenize(text)
    if not words:
        raise InputError(f"{path} has no words left after removing quotations, code and links")
    before = len(tokenize(raw.translate(TYPOGRAPHY)))
    return Document(path.name, text, words, max(0, before - len(words)))


def text_files(path: Path) -> List[Path]:
    if path.is_dir():
        found = sorted(p for p in path.rglob("*") if p.is_file() and p.suffix.lower() in SUFFIXES)
        if not found:
            raise InputError(f"no .txt or .md files under {path}")
        return found
    if not path.exists():
        raise InputError(f"no such file or directory: {path}")
    return [path]


def read_all(paths: Sequence[Path]) -> List[Document]:
    return [read_document(file) for path in paths for file in text_files(path)]


def reject_duplicates(documents: Sequence[Document]) -> None:
    seen: Dict[Tuple[str, ...], str] = {}
    for document in documents:
        key = tuple(document.words)
        if key in seen:
            raise InputError(f"{document.name} and {seen[key]} hold the same text; remove one")
        seen[key] = document.name


# --- profile and compare -------------------------------------------------


@dataclass
class Unit:
    """One stretch of text measured as a single observation."""

    text: str
    words: List[str]
    sentences: List[int]


def units_of(document: Document, block: Optional[int]) -> List[Unit]:
    """Split at sentence ends into blocks of about `block` words, or keep whole."""
    units: List[Unit] = []
    texts: List[str] = []
    words: List[str] = []
    lengths: List[int] = []

    def close() -> None:
        units.append(Unit(" ".join(texts), list(words), list(lengths)))
        texts.clear()
        words.clear()
        lengths.clear()

    for sentence in SENTENCE_END.split(document.text):
        found = tokenize(sentence)
        if not found:
            continue
        texts.append(sentence)
        words.extend(found)
        lengths.append(len(found))
        if block is not None and len(words) >= block:
            close()
    if words:
        if units and block is not None and len(words) < block / 2:
            last = units.pop()
            texts.insert(0, last.text)
            words[:0] = last.words
            lengths[:0] = last.sentences
        close()
    return [unit for unit in units if len(unit.words) >= MIN_UNIT_WORDS]


def mattr(words: Sequence[str]) -> float:
    """Mean share of distinct words over every window of MATTR_WINDOW words."""
    window = Counter(words[:MATTR_WINDOW])
    total = len(window)
    for leaving, entering in zip(words, words[MATTR_WINDOW:]):
        window[leaving] -= 1
        if not window[leaving]:
            del window[leaving]
        window[entering] += 1
        total += len(window)
    return total / (len(words) - MATTR_WINDOW + 1) / MATTR_WINDOW


def markers(unit: Unit, vocabulary: Sequence[str]) -> Dict[str, float]:
    count = len(unit.words)
    per_thousand = 1000 / count
    mean = count / len(unit.sentences)
    spread = math.sqrt(sum((n - mean) ** 2 for n in unit.sentences) / len(unit.sentences))
    row = {
        "sentence length (words)": mean,
        "sentence length spread (SD)": spread,
        "word length (letters)": sum(map(len, unit.words)) / count,
        f"distinct words per {MATTR_WINDOW}": mattr(unit.words) * MATTR_WINDOW,
        "words with an apostrophe": sum("'" in w for w in unit.words) * per_thousand,
    }
    for name, pattern in MARKS.items():
        row[name] = len(pattern.findall(unit.text)) * per_thousand
    counts = Counter(unit.words)
    for word in vocabulary:
        row[f'"{word}"'] = counts[word] * per_thousand
    return row


def frequent_words(units: Sequence[Unit]) -> List[str]:
    """The most frequent words found in at least half the units, chosen blind to sides."""
    totals: Counter = Counter()
    spread: Counter = Counter()
    for unit in units:
        counts = Counter(unit.words)
        totals.update(counts)
        spread.update(counts.keys())
    common = [w for w in totals if spread[w] * 2 >= len(units)]
    return sorted(common, key=lambda w: (-totals[w], w))[:FREQUENT_WORDS]


def describe(label: str, documents: Sequence[Document]) -> str:
    words = sum(len(d.words) for d in documents)
    dropped = sum(d.dropped for d in documents)
    noun = "document" if len(documents) == 1 else "documents"
    return (
        f"- {label}: {words:,} words in {len(documents)} {noun}; "
        f"{dropped:,} words of quotation, code or links left out"
    )


def table(header: Sequence[str], rows: Sequence[Sequence[str]]) -> List[str]:
    lines = ["| " + " | ".join(header) + " |", "|---" * len(header) + "|"]
    return lines + ["| " + " | ".join(row) + " |" for row in rows]


def profile(args: argparse.Namespace) -> List[str]:
    documents = read_all(args.texts)
    reject_duplicates(documents)
    units = [u for d in documents for u in units_of(d, args.block)]
    if not units:
        raise InputError(f"no text has the {MIN_UNIT_WORDS} words a profile needs")
    rows = [markers(u, frequent_words(units)[: args.words]) for u in units]
    out = ["# Profile", "", describe("Texts", documents)]
    out += [f"- {len(units)} blocks of about {args.block} words; the range shows how far the writer drifts", ""]
    body = []
    for name in rows[0]:
        values = [row[name] for row in rows]
        body.append([name, f"{sum(values) / len(values):.1f}", f"{min(values):.1f} to {max(values):.1f}"])
    out += table(["Marker (per 1,000 words unless stated)", "Mean", "Range"], body)
    return out + ["", "These figures have no reference. Use `compare` before calling any of them high or low (ASK-6)."]


def max_statistic_p(a: List[List[float]], b: List[List[float]], rng: random.Random) -> List[float]:
    """Permutation p-values adjusted for testing every marker at once (TEST-10).

    Columns are standardized over both sides, so with fixed group sizes the gap
    between group means ranks relabelings exactly as a pooled t statistic would.
    """
    rows = a + b
    columns = []
    for column in zip(*rows):
        mean = sum(column) / len(column)
        spread = math.sqrt(sum((x - mean) ** 2 for x in column) / len(column))
        columns.append([(x - mean) / spread if spread > 1e-12 else 0.0 for x in column])
    standardized = list(zip(*columns))
    # Columns sum to zero, so the size of side A's sum fixes the gap.
    observed = [abs(sum(column[: len(a)])) for column in columns]
    exceed = [0] * len(columns)
    for _ in range(PERMUTATIONS):
        chosen = rng.sample(standardized, len(a))
        largest = max(abs(sum(column)) for column in zip(*chosen)) + 1e-9
        for i, value in enumerate(observed):
            exceed[i] += largest >= value
    return [(n + 1) / (PERMUTATIONS + 1) for n in exceed]


def format_p(p: float) -> str:
    return "<0.001" if p < 0.001 else f"{p:.3f}"


def share_higher(a: Sequence[float], b: Sequence[float]) -> float:
    return sum((x > y) + (x == y) / 2 for x in a for y in b) / (len(a) * len(b))


def compare(args: argparse.Namespace) -> List[str]:
    side_a, side_b = read_all(args.a), read_all(args.b)
    reject_duplicates(side_a + side_b)
    whole = min(len(side_a), len(side_b)) >= MIN_DOCUMENTS
    block = None if whole else args.block
    units_a = [u for d in side_a for u in units_of(d, block)]
    units_b = [u for d in side_b for u in units_of(d, block)]
    if not units_a or not units_b:
        raise InputError(f"each side needs a text of at least {MIN_UNIT_WORDS} words")
    vocabulary = frequent_words(units_a + units_b)
    rows_a = [markers(u, vocabulary) for u in units_a]
    rows_b = [markers(u, vocabulary) for u in units_b]
    names = list(rows_a[0])
    values_a = [[row[n] for n in names] for row in rows_a]
    values_b = [[row[n] for n in names] for row in rows_b]
    testable = math.comb(len(units_a) + len(units_b), len(units_a)) >= 40
    p_values = max_statistic_p(values_a, values_b, random.Random(args.seed))

    kind = "documents" if whole else f"blocks of about {args.block} words"
    out = ["# Comparison", "", describe("A", side_a), describe("B", side_b)]
    out.append(f"- Units: {len(units_a)} against {len(units_b)} {kind}")
    if not whole:
        out.append(
            f"- Fewer than {MIN_DOCUMENTS} documents on a side: a difference may belong to these documents "
            "(topic, genre, date), not to the writers (SIZE-4)"
        )
    if testable:
        found = sum(p < 0.05 for p in p_values)
        out.append(f"- {found} of {len(names)} markers differ (p < 0.05, adjusted for testing all {len(names)})")
    else:
        out.append("- Too few units to test: treat every row as a description, not a finding")
    body = []
    for i, name in enumerate(names):
        a, b = [row[i] for row in values_a], [row[i] for row in values_b]
        body.append((p_values[i], share_higher(a, b), name, sum(a) / len(a), sum(b) / len(b)))
    body.sort(key=lambda r: (r[0], -abs(r[1] - 0.5), r[2]))
    out.append("")
    out += table(
        ["Marker (per 1,000 words unless stated)", "A", "B", "A higher in", "Adjusted p"],
        [
            [name, f"{a:.1f}", f"{b:.1f}", f"{share:.0%} of pairs", format_p(p) if testable else "not tested"]
            for p, share, name, a, b in body[: args.rows]
        ],
    )
    return out + ["", '"A higher in" is the share of A-B unit pairs where A has more; 50% means no difference.']


# --- attribute -----------------------------------------------------------


class Passage(NamedTuple):
    author: str
    document: int
    counts: Tuple[Counter, ...]
    sizes: Tuple[int, ...]


class Family(NamedTuple):
    name: str
    size: int


# Two families that fail in different ways; both must agree to name an author (TEST-8).
FAMILIES = (Family("frequent words", 300), Family("character trigrams", 1500))


def trigrams(words: Sequence[str]) -> Counter:
    text = " " + " ".join(words) + " "
    return Counter(map("".join, zip(text, text[1:], text[2:])))


def pieces(text: str) -> List[str]:
    """Words with the punctuation and digits stuck to them."""
    return re.sub(r"\d", "0", text.lower()).split()


def passage(author: str, document: int, tokens: Sequence[str]) -> Passage:
    counts = (Counter(tokenize(" ".join(tokens))), trigrams(tokens))
    return Passage(author, document, counts, tuple(sum(c.values()) for c in counts))


def cut(author: str, index: int, document: Document, length: int) -> List[Passage]:
    """Equal passages of about `length` tokens; a rest of half that or more is kept (SIZE-3)."""
    tokens = pieces(document.text)
    parts = [tokens[i : i + length] for i in range(0, len(tokens), length)]
    return [passage(author, index, part) for part in parts if len(part) * 2 >= length]


class Corpus:
    """Known passages, with running totals so that leaving some out is cheap."""

    def __init__(self, passages: Sequence[Passage]) -> None:
        self.passages = passages
        self.totals: List[Counter] = [Counter() for _ in FAMILIES]
        self.spread: List[Counter] = [Counter() for _ in FAMILIES]
        for p in passages:
            for f, counts in enumerate(p.counts):
                self.totals[f].update(counts)
                self.spread[f].update(counts.keys())

    def features(self, family: int, left_out: Sequence[Passage], kept: int) -> List[str]:
        """Most frequent features present in at least half the kept passages (MARK-4)."""
        totals, spread = self.totals[family], self.spread[family]
        lost: Counter = Counter()
        lost_spread: Counter = Counter()
        for p in left_out:
            lost.update(p.counts[family])
            lost_spread.update(p.counts[family].keys())
        common = [(lost[k] - totals[k], k) for k in totals if (spread[k] - lost_spread[k]) * 2 >= kept]
        return [k for _, k in sorted(common)[: FAMILIES[family].size]]


def column_means(rows: Sequence[Sequence[float]]) -> List[float]:
    return [sum(column) / len(rows) for column in zip(*rows)]


class Scaled(NamedTuple):
    features: List[str]
    question: List[float]
    profiles: Dict[str, List[float]]


def scale(
    corpus: Corpus, family: int, question: Passage, kept: Sequence[Passage], left_out: Sequence[Passage]
) -> Scaled:
    """Rates as z-scores, with each author's passages averaged into one profile.

    The center is the mean of the author means, so an author with many texts does
    not become the norm the others are measured from (SIZE-6). The questioned
    passage plays no part in choosing or scaling features (TEST-3).
    """
    features = corpus.features(family, left_out, len(kept))

    def rates(p: Passage) -> List[float]:
        counts, size = p.counts[family], p.sizes[family]
        return [counts[k] / size for k in features]

    by_author: Dict[str, List[List[float]]] = {}
    for p in kept:
        by_author.setdefault(p.author, []).append(rates(p))
    rows = [row for own in by_author.values() for row in own]
    spreads = [
        math.sqrt(sum((x - mean) ** 2 for x in column) / len(rows))
        for column, mean in zip(zip(*rows), column_means(rows))
    ]
    averages = {author: column_means(own) for author, own in by_author.items()}
    center = column_means(list(averages.values()))
    usable = [i for i, s in enumerate(spreads) if s > 1e-12]

    def z(row: Sequence[float]) -> List[float]:
        return [(row[i] - center[i]) / spreads[i] for i in usable]

    return Scaled(
        [features[i] for i in usable], z(rates(question)), {author: z(row) for author, row in averages.items()}
    )


def win_shares(scaled: Scaled, rng: random.Random) -> Dict[str, float]:
    """How often each author's profile is nearest, over random halves of the features (TEST-5).

    Features are dealt into random groups and each round uses half the groups, so
    products are summed once per group instead of once per round.
    """
    order = list(range(len(scaled.features)))
    rng.shuffle(order)
    groups = [g for g in (order[i::FEATURE_GROUPS] for i in range(FEATURE_GROUPS)) if g]

    def grouped(x: Sequence[float], y: Sequence[float]) -> List[float]:
        return [sum(x[i] * y[i] for i in g) for g in groups]

    dots = {author: grouped(scaled.question, row) for author, row in scaled.profiles.items()}
    norms = {author: grouped(row, row) for author, row in scaled.profiles.items()}
    wins = Counter({author: 0 for author in scaled.profiles})
    for _ in range(ROUNDS):
        half = rng.sample(range(len(groups)), len(groups) // 2)

        # Cosine nearness; the questioned text's own length is the same for every author.
        def nearness(author: str) -> float:
            length = math.sqrt(sum(norms[author][g] for g in half))
            return sum(dots[author][g] for g in half) / length if length else 0.0

        wins[max(scaled.profiles, key=nearness)] += 1
    return {author: n / ROUNDS for author, n in wins.items()}


def judge(
    corpus: Corpus, question: Passage, left_out_ids: Set[int], rng: random.Random
) -> Tuple[Optional[str], List[Dict[str, float]]]:
    """Name an author only if every family gives that author the naming share (TEST-6)."""
    kept = [p for p in corpus.passages if p.document not in left_out_ids]
    left_out = [p for p in corpus.passages if p.document in left_out_ids]
    shares = [win_shares(scale(corpus, f, question, kept, left_out), rng) for f in range(len(FAMILIES))]
    named = {max(sorted(s), key=s.__getitem__) for s in shares if max(s.values()) >= NAMING_SHARE}
    agreed = len(named) == 1 and all(s[next(iter(named))] >= NAMING_SHARE for s in shares)
    return (next(iter(named)) if agreed else None), shares


def upper_bound(errors: int, trials: int) -> float:
    """Exact one-sided 95% upper bound on an error rate (Clopper-Pearson)."""
    if errors >= trials:
        return 1.0
    low, high = errors / trials, 1.0
    for _ in range(50):
        rate = (low + high) / 2
        tail = sum(math.comb(trials, k) * rate**k * (1 - rate) ** (trials - k) for k in range(errors + 1))
        low, high = (rate, high) if tail > 0.05 else (low, rate)
    return high


class Trial(NamedTuple):
    truth: str
    named: Optional[str]


def calibrate(corpus: Corpus, seed: int) -> Tuple[List[Trial], List[Trial]]:
    """Judge known documents as if questioned: author present, then author removed (TEST-1, TEST-9)."""
    owner = {p.document: p.author for p in corpus.passages}
    documents: Dict[str, Set[int]] = {}
    for document, author in owner.items():
        documents.setdefault(author, set()).add(document)
    tested = sorted(owner)
    if len(tested) > MAX_TRIALS:
        tested = sorted(random.Random(seed).sample(tested, MAX_TRIALS))
    present, absent = [], []
    for document in tested:
        author = owner[document]
        rng = random.Random(f"{seed}:{document}")
        question = rng.choice([p for p in corpus.passages if p.document == document])
        if len(documents[author]) > 1:
            present.append(Trial(author, judge(corpus, question, {document}, rng)[0]))
        if len(documents) > 2:
            absent.append(Trial(author, judge(corpus, question, documents[author], rng)[0]))
    return present, absent


def strength_of(named: Optional[str], trials: Sequence[Trial], closed: bool) -> Tuple[str, str]:
    """Strength follows from the worse of two wrong-naming rates (CLAIM-3).

    The rate for the named author alone looks too good, because the author is
    picked after the fact: any of the candidates could have been the wrong name.
    """
    if named is None:
        return "indeterminate", "no author reached the naming share in both marker families"
    others = [t for t in trials if t.truth != named]
    if not others:
        needed = "a second document by some other candidate" if closed else "at least three authors"
        return "indeterminate", f"the error rate cannot be measured; that needs {needed}"
    wrong = sum(t.named == named for t in others)
    wrong_any = sum(t.named not in (None, t.truth) for t in trials)
    bound = max(upper_bound(wrong, len(others)), upper_bound(wrong_any, len(trials)))
    word = "supported" if bound <= SUPPORTED_BOUND else "weakly supported" if bound <= WEAK_BOUND else "indeterminate"
    setting = "with their true author among the candidates" if closed else "with their true author removed"
    return word, (
        f"{setting}, {wrong} of {len(others)} known documents by others were wrongly named {named}, and "
        f"{wrong_any} of all {len(trials)} were given some wrong name "
        f"(the worse true rate is up to {bound:.1%} at 95% confidence)"
    )


def telling_words(corpus: Corpus, question: Passage, author: str, rows: int) -> List[List[str]]:
    """Words that pull the questioned text toward `author` and away from the rest (CLAIM-5)."""
    scaled = scale(corpus, 0, question, corpus.passages, [])
    others = [name for name in scaled.profiles if name != author]
    rest = column_means([scaled.profiles[name] for name in others])
    pull = [z * (own - other) for z, own, other in zip(scaled.question, scaled.profiles[author], rest)]

    def rate(name: str, word: str) -> float:
        own = [p.counts[0][word] / p.sizes[0] for p in corpus.passages if p.author == name]
        return 1000 * sum(own) / len(own)

    ranked = sorted(range(len(pull)), key=lambda i: (-pull[i], scaled.features[i]))
    toward = [(i, "toward") for i in ranked[:rows] if pull[i] > 0]
    against = [(i, "against") for i in reversed(ranked[-(rows // 2) :]) if rows > 1 and pull[i] < 0]
    body = []
    for i, side in toward + against:
        word = scaled.features[i]
        figures = [
            1000 * question.counts[0][word] / question.sizes[0],
            rate(author, word),
            sum(rate(name, word) for name in others) / len(others),
        ]
        body.append([f'"{word}"', *(f"{x:.1f}" for x in figures), side])
    return body


def attribute(args: argparse.Namespace) -> List[str]:
    questioned = read_document(args.questioned)
    if not args.known.is_dir():
        raise InputError(f"no such directory: {args.known}")
    folders = sorted(p for p in args.known.iterdir() if p.is_dir() and not p.name.startswith("."))
    if len(folders) < 2:
        raise InputError(f"{args.known} needs one folder of texts for each of at least two authors")
    if len(questioned.words) < MIN_UNIT_WORDS:
        raise InputError(f"{questioned.name} has {len(questioned.words)} words; at least {MIN_UNIT_WORDS} are needed")
    known = [(folder.name, document) for folder in folders for document in read_all([folder])]
    reject_duplicates([questioned] + [document for _, document in known])

    tokens = pieces(questioned.text)
    cuts = [cut(author, i, document, len(tokens)) for i, (author, document) in enumerate(known)]
    corpus = Corpus([p for parts in cuts for p in parts])
    lacking = {folder.name for folder in folders} - {p.author for p in corpus.passages}
    if lacking:
        raise InputError(
            f"no text by {', '.join(sorted(lacking))} is at least half as long as {questioned.name}; "
            "add longer texts or remove the author"
        )
    question = passage("", -1, tokens)
    named, shares = judge(corpus, question, set(), random.Random(args.seed))
    present, absent = calibrate(corpus, args.seed)
    strength, reason = strength_of(named, present if args.closed else absent, args.closed)

    out = ["# Attribution", "", f"- Named: {named or 'nobody'}", f"- Strength: {strength}; {reason}"]
    out.append(describe("Questioned", [questioned]))
    out.append(
        f"- Known texts cut to passages of about {len(tokens):,} words; "
        f"{sum(not parts for parts in cuts)} documents too short to use"
    )
    scope = "closed: the author is assumed to be one of these" if args.closed else "open: the author may be none of these"
    out += [f"- Candidate set {scope}", "", "## Scores and trials", ""]
    body = []
    for author in shares[0]:
        own = [t for t in present if t.truth == author]
        others = [t for t in absent if t.truth != author]
        body.append(
            [
                author,
                str(len({p.document for p in corpus.passages if p.author == author})),
                *(f"{s[author]:.0%}" for s in shares),
                f"{sum(t.named == author for t in own)} of {len(own)}" if own else "not testable",
                f"{sum(t.named == author for t in present if t.truth != author)} "
                f"of {sum(t.truth != author for t in present)}",
                f"{sum(t.named == author for t in others)} of {len(others)}" if others else "not testable",
            ]
        )
    header = ["Author", "Documents", *(f"Score, {f.name}" for f in FAMILIES)]
    header += ["Own texts named", "Others' texts wrongly named", "Others' texts wrongly named, true author removed"]
    out += table(header, body)
    out += [
        "",
        f"A score is the share of {ROUNDS} rounds, each on a random half of the markers, in which the author's "
        f"average profile is nearest. Naming needs {NAMING_SHARE:.0%} in both columns.",
    ]
    top = named or max(sorted(shares[0]), key=lambda a: sum(s[a] for s in shares))
    out += ["", f"## Words that separate {top} from the rest", ""]
    out += table(
        ["Word (per 1,000)", "Questioned", top, "Others", "Pull"], telling_words(corpus, question, top, args.rows)
    )
    return out


def positive(value: str) -> int:
    number = int(value)
    if number < 1:
        raise argparse.ArgumentTypeError("must be at least 1")
    return number


def block_size(value: str) -> int:
    number = int(value)
    if number < MIN_UNIT_WORDS:
        raise argparse.ArgumentTypeError(f"must be at least {MIN_UNIT_WORDS}")
    return number


def parser() -> argparse.ArgumentParser:
    top = argparse.ArgumentParser(prog="stylo.py", description=(__doc__ or "").split("\n", 1)[0])
    commands = top.add_subparsers(dest="command", required=True)

    p = commands.add_parser("profile", help="measure one writer or text")
    p.add_argument("texts", nargs="+", type=Path, metavar="TEXT", help="files, or directories of .txt and .md")
    p.add_argument("--block", type=block_size, default=500, help="words per block (default: %(default)s)")
    p.add_argument("--words", type=positive, default=12, help="frequent words to list (default: %(default)s)")
    p.set_defaults(run=profile)

    p = commands.add_parser("compare", help="test which markers differ between two sets of texts")
    p.add_argument("--a", nargs="+", type=Path, required=True, metavar="TEXT")
    p.add_argument("--b", nargs="+", type=Path, required=True, metavar="TEXT")
    p.add_argument("--block", type=block_size, default=500, help="words per block (default: %(default)s)")
    p.add_argument("--rows", type=positive, default=12, help="markers to list (default: %(default)s)")
    p.add_argument("--seed", type=int, default=1)
    p.set_defaults(run=compare)

    p = commands.add_parser("attribute", help="test which known author, if any, a text points to")
    p.add_argument("--questioned", type=Path, required=True, metavar="FILE")
    p.add_argument("--known", type=Path, required=True, metavar="DIR", help="one folder per author")
    p.add_argument("--closed", action="store_true", help="the author is certainly one of the known authors")
    p.add_argument("--rows", type=positive, default=6, help="separating words to list (default: %(default)s)")
    p.add_argument("--seed", type=int, default=1)
    p.set_defaults(run=attribute)
    return top


def main(argv: Sequence[str]) -> int:
    args = parser().parse_args(argv)
    try:
        lines = args.run(args)
    except InputError as error:
        print(f"stylo.py: error: {error}", file=sys.stderr)
        return 1
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
