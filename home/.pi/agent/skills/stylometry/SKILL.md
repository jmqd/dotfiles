---
name: stylometry
description: Measure writing style and report it on one page, with figures, examples and a tested error rate. Use when asked for a stylometric or style analysis, to profile how someone writes, to compare the style of two texts or sets of texts, to check who likely wrote a text or whether one person wrote both, or whether a text matches someone's usual voice. Not for editing or proofreading.
---

# Stylometry

Measure first, then say only what the measurements support. The result is a
one-page report that a reader can check: figures, a quoted example for each,
and how often the method fails on texts whose author is known.

`rules.md`, beside this file, holds the principles with their sources. Read it
before the first analysis in a session, and cite its rule IDs in the report.
`scripts/stylo.py` does the counting. Never estimate a count or a rate by eye.

## 1. Frame the question

Pick the command that fits (`ASK-1`):

| The user asks | Command | Needs |
|---|---|---|
| How does this person write? | `profile` | 100 words at the least; several texts are better |
| How do A and B differ? Has the style changed? | `compare` | ideally 5 or more documents a side |
| Who wrote this? Did X write this? | `attribute` | 3 or more authors, several documents each |

- "Did X write this?" needs other plausible writers in the same genre as
  impostors (`TEST-4`). Ask for them, or say the question cannot be answered.
- Treat the list of authors as open. Pass `--closed` only if the user can say
  why nobody else could have written the text (`ASK-3`).
- "Did a machine write this?" has no command. Offer to `compare` the text with
  the person's own earlier writing, and follow `RISK-3`.
- If the aim is to expose an anonymous private person, ask what the result is
  for before you start. A wrong name can hurt someone.

## 2. Prepare the texts

The script reads UTF-8 `.txt` and `.md`. Convert other formats first. It drops
block quotes, code and links itself. Remove by hand what it cannot see:
signatures, headers, templates, inline quotations (`TEXT-3`).

Put copies in a scratch directory; never edit the originals. For `attribute`,
use one folder per author:

```text
known/ann/report-1.txt
known/ann/report-2.txt
known/bob/memo-1.txt
```

Before you measure, note the genre, topic, date and possible editors of each
set (`TEXT-1`, `TEXT-4`). A mismatch goes in the report even if the figures
look good.

## 3. Measure

`SKILL` is the directory of this file.

```sh
python3 SKILL/scripts/stylo.py profile TEXT...
python3 SKILL/scripts/stylo.py compare --a TEXT... --b TEXT...
python3 SKILL/scripts/stylo.py attribute --questioned FILE --known DIR
```

`TEXT` is a file or a directory. `-h` lists the options. Keep the default
settings; if you change one, say so and why (`ASK-5`).

- **`compare`** tests the 50 most frequent words plus punctuation, sentence and
  vocabulary markers, and adjusts for testing them all at once.
- **`attribute`** names an author only if two marker families agree. It then
  judges every known document the same way, once with its true author among the
  candidates and once without, to count how often it is wrong.

Then check the result:

1. Find each marker you plan to report in the texts, and read it in context.
   Drop a marker that is a topic word or an artifact (`CLAIM-5`).
2. For `attribute`, run it again without the known document that looks least
   typical. If the name changes, the finding is indeterminate (`TEST-8`).

## 4. Report

One page: at most 350 words outside the tables, and at most 6 evidence rows.
Cut rows before you cut the error check or the rival explanations. Use this
layout:

```markdown
# Stylometry: <the question, in one line>

**Finding:** <one sentence: the answer, its strength, and compared with whom>

**Texts:** <words and documents per side; genre, topic and date; any mismatch>

## Evidence

| Marker | <A> | <B> | Strength | Example |
|---|---|---|---|---|
| "upon", per 1,000 words | 3.3 | 0.2 | p < 0.001 | "depends upon the" (A, no. 12) |

<One or two sentences on what the rows have in common, in plain words.>

## Error check

<How the method did on texts with a known author, as counts.>

## Other explanations

- <Two or three, most plausible first: topic, genre, date, editing, disguise.>

**Next:** <the one text or fact that would do most to settle it>

**Rules:** <IDs that shaped the finding>. **Run:** `<exact command>`
```

What each task puts in the table and the error check:

| Task | Strength column | Error check |
|---|---|---|
| `profile` | range across blocks | "None: a profile makes no claim about authorship." |
| `compare` | adjusted p | markers that differ, out of how many tested; the kind and number of units |
| `attribute` | toward or against | own texts named; others' texts wrongly named, both with their true author among the candidates and with that author removed; texts too short to use |

For `profile`, replace the columns A and B with one column, the mean.

A `--closed` run answers a narrower question, so the report must show it
(`ASK-3`, `TEST-9`):

- Open the finding with the assumption: "Assuming Ann, Bob or Cat wrote it, …".
- Under **Texts**, give the user's reason why nobody else could have.
- In the error check, state the count with the true author removed, and what it
  means: "With the true author removed, 49 of 54 texts were still named Ann, so
  this result cannot rule out an outsider."

### Wording

Take the strength from the script. Do not raise it (`CLAIM-3`).

| Script says | Write |
|---|---|
| supported | "The evidence supports Ann over the other candidates tested." |
| weakly supported | "The evidence weakly supports Ann over the other candidates tested." |
| indeterminate | "The evidence does not settle who wrote this." Mention a leaning only as a lead. |
| too few units to test | "The texts are too short to test. In these samples, …" |

These words are this skill's own scale. The script takes the worse of two
rates, wrongly naming that author and wrongly naming anyone. It gives
"supported" when that rate is at most 5%, and "weakly supported" when it is at
most 20%, both at 95% confidence. The trials know only the authors you
supplied, so an outsider who writes unlike all of them can still be misnamed
more often than the figure says.

- Never write "proves", "matches" or "fingerprint", or give a probability that
  someone is the author (`CLAIM-1`, `CLAIM-2`).
- Call a rate high or low only against a named reference (`ASK-6`).
- Give counts, "1 of 56", rather than bare percentages.
- An indeterminate finding still gets the full page (`CLAIM-7`).
