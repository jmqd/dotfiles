# Stylometry Rules

Rules for measuring writing style and for saying what the measurements support. Each rule cites its source. Accuracy figures are what the authors measured on their own corpora; they show direction and rough size, not the error rate of your case. `TEST-1` tells you how to get that one.

## How to use this file

- **Rule IDs are stable.** Cite a rule as `TEXT-1` or `CLAIM-2` in reports. When you add a rule, append it to its section with the next number. Never renumber existing rules. Family names differ from those in the rule files under `skills/` in the dotfiles repository, so an ID identifies its file.
- **Families:**
  - `ASK`: the question and its alternatives
  - `TEXT`: choosing and cleaning texts
  - `SIZE`: length, number and balance of texts
  - `MARK`: style markers
  - `TEST`: method, trials and error rates
  - `CLAIM`: what a result supports and how to say it
  - `RISK`: disguise, imitation and machine-written text
- **Order of work.** `ASK` and `TEXT` come first, because no method repairs a bad comparison. For a full run, follow the [checklist](#checklist-for-one-analysis).
- **Scope:** prose in languages that put spaces between words. Most evidence is from English and other European languages.

## Sources

### Primary (most rules come from these)

| Source | Author | Why it matters |
|---|---|---|
| "Computational Forensic Authorship Analysis: Promises and Pitfalls" (2018) [1] | Shlomo Argamon | A checklist of about thirty named pitfalls, from framing the question to reporting the result. |
| "A Survey of Modern Authorship Attribution Methods" (2009) [2] | Efstathios Stamatatos | The standard map of markers, methods and evaluation. |
| "Does Size Matter?" (2015) [3] and "Short Samples in Authorship Attribution" (2017) [4] | Maciej Eder | Controlled tests of how much text attribution needs. |
| "Determining if Two Documents Are Written by the Same Author" (2014) [5] | Koppel and Winter | The impostors method: random marker subsets, background authors, and "Don't Know" as an answer. |
| "Validation in Forensic Text Comparison" (2024) [6] and the ENFSI guideline for evaluative reporting (2015) [7] | Ishihara and others; European Network of Forensic Science Institutes | What counts as validation, and how to word the strength of evidence. |

### Additional (best hits only)

| Source | Author | Focus |
|---|---|---|
| "Delta vs. N-Gram Tracing" (2018) [8] | Proisl and others | Cosine Delta, text length, and sensitivity to the comparison corpus. |
| "On the Robustness of Authorship Attribution Based on Character N-gram Features" (2013) [9] | Efstathios Stamatatos | Markers when topic or genre changes. |
| "Not All Character N-grams Are Created Equal" (2015) [10] | Sapkota and others | Why character n-grams work. |
| "Function Words in Authorship Attribution" (2014) [11] | Mike Kestemont | The case for function words, and its limits. |
| "Assessing the Applicability of Authorship Verification Methods" (2019) [12] and the PAN 2020 overview [13] | Halvani and others; Kestemont and others | Twelve verification methods under hard conditions; a large shared task. |
| "Measuring Differentiability" (2007) [14] | Koppel, Schler and Bonchek-Dokow | Why one author's works still differ from each other. |
| "How Variable May a Constant Be?" (1998) [15], "The Moving-Average Type–Token Ratio" (2010) [16] | Tweedie and Baayen; Covington and McFall | Vocabulary richness and text length. |
| "Practical Attacks Against Authorship Recognition Techniques" (2009) [17] and its later replication (2022) [18] | Brennan and Greenstadt; Wang, Juola and Riddell | Disguise and imitation. |
| "Do LLMs Write Like Humans?" (2025) [19], "GPT Detectors Are Biased" (2023) [20], "Different Time, Different Language" (2026) [21] | Reinhart and others; Liang and others; Al Ali and others | Markers of machine-written text, and the harm of judging by them. |

---

## 0. The question

1. **ASK-1** **Name the task before you measure.** The tasks are to profile a style, compare two sets of texts, choose among candidates, or verify one candidate. Each makes different assumptions, so "make sure that your formulation of the problem matches the structure and evidential requirements of the case" [1 p. 4].
2. **ASK-2** **State at least two competing explanations.** "If no alternative can be formulated, the value of the findings cannot be assessed" [7 p. 10]. "Ann wrote it" needs a rival such as "someone else in her team wrote it".
3. **ASK-3** **Treat the candidate list as open unless you can show it is closed.** In practice "the true author is not necessarily included in the set of candidate authors" [2 p. 24].
4. **ASK-4** **Closest does not mean author.** Some candidate is always nearest. For a yes-or-no question about one person, "it is not enough to just show that Q is a more likely author than an arbitrary set of alternate possibilities" [1 p. 7].
5. **ASK-5** **Fix markers, passage length and thresholds before you look at the questioned text.** This avoids "choosing a threshold that fits the results rather than interpreting the results based on a threshold" [1 p. 10].
6. **ASK-6** **Call nothing high, low or distinctive without a named reference.** Evidence has two parts: "similarity (how similar the samples are) and typicality (how distinctive this similarity is)" [6 §1.2]. Two texts that share a common habit share very little.

## 1. Texts

1. **TEXT-1** **Match genre, register and topic across everything you compare.** If the questioned text is a contract, and one candidate is known from a contract and the other from an email, similarity to the contract "says nothing about its likely authorship, as the similarity is easily explained by register and genre" [1 p. 15].
2. **TEXT-2** **If you cannot match them, say so first and trust the result less.** In a test of twelve verification methods, "all examined approaches failed in the cross-topic experiment" [12 p. 9].
3. **TEXT-3** **Remove words the author did not write.** That covers quotations, headers, signatures, boilerplate and code. "It is surprisingly easy, when dealing with diverse input formats, for text preprocessing to let through tokens that are not part of the actual text" [1 pp. 24–25].
4. **TEXT-4** **Ask who else touched the text.** "Consider directly the possibility that Q or known documents have multiple authorship or strong editorial influence" [1 p. 18]. Editors, translators, co-authors, templates and grammar checkers all count.
5. **TEXT-5** **Check that each candidate's known texts agree with each other.** If heavy editing is possible, "test for stylistic consistency among documents of each candidate author, and remove those that do not fit in with the rest" [1 p. 19]. Decide this before you score the questioned text (`ASK-5`), and report what you removed.
6. **TEXT-6** **Do not pad the known texts with writing from elsewhere.** "External documents should not be mixed together with case documents to make a larger training set" [1 p. 14].

## 2. Size

1. **SIZE-1** **Below about 5,000 words, expect noise; at 1,000, expect errors.** On novels, samples "shorter than 5,000 words provide a poor 'guessing'", and 1,000-word samples gave "more than 60% of false attributions" [3 p. 5]. Latin prose needed about 2,500 words [3 p. 6].
2. **SIZE-2** **Accept a shorter text only if trials at that length succeed.** Some texts needed under 2,000 words, but "only for those texts that exhibit a clear authorial signal; otherwise the risk of severe misclassification appears" [4 p. 3]. You cannot tell in advance which kind you have.
3. **SIZE-3** **Compare passages of equal length.** Word rates themselves shift with length, so "comparison of texts should be of segments of approximately equal length" [1 p. 17].
4. **SIZE-4** **Count documents, not words.** Sections of one document share its topic, audience and date, so they are not independent evidence of a person's habits. When you test a method, "all sections from a given document must be in the same" fold [1 p. 14]. One long report per person compares two reports, not two people.
5. **SIZE-5** **Measure vocabulary richness only in a fixed window.** Of the measures claimed to be independent of length, "in practice all measures vary substantially and systematically with the text length" [15]. Averaging over a moving window of fixed size removes most of this [16]. Always state the window: about 80 distinct words per 100 and about 300 per 500 are both typical of English [16 p. 97].
6. **SIZE-6** **Do not let the author with the most text become the norm.** Published accuracy mostly comes from balanced sets, "so it is not possible to estimate their accuracy under class imbalance conditions" [2 p. 15].

## 3. Markers

1. **MARK-1** **Start with the most frequent words.** They are mostly function words: every writer needs them, they occur often enough to count, and their use "seems less under an author's conscious control" [11 p. 2].
2. **MARK-2** **Do not assume function words are free of topic or genre.** Pronouns especially "do correlate with genre, narrative perspective, an author's gender or even a text's topic" [11 p. 3]. When a pronoun leads the evidence, suspect the genre first.
3. **MARK-3** **Add character n-grams as a second, different view.** They were more robust than words "in both cross-topic and cross-genre conditions" [9 p. 17]. Those that capture "affixes and punctuation account for almost all of the power" [10 p. 1].
4. **MARK-4** **Drop rare markers when topics differ.** Low-frequency features, "usually associated with thematic information", should be avoided when the texts are on distant topics [9 p. 13].
5. **MARK-5** **Compare relative frequencies, standardized per marker.** Turn counts into rates, then z-scores, then an angular distance. Cosine Delta "is usually superior to other variants of Delta" and robust to the number of words used [8 p. 1].
6. **MARK-6** **Never rest a finding on readability, sentence length or vocabulary richness alone.** "Overall measures of textual or linguistic complexity are not generally reliable for authorship attribution" [1 p. 19]. They may describe a style; they do not identify a person.
7. **MARK-7** **Fit the markers to the language.** In heavily inflected languages, word lists "will likely miss many important features of the idiolect" [1 p. 20], so lean on character n-grams. Languages written without spaces need a word segmenter first.

## 4. Trials

1. **TEST-1** **Test the method on the known texts of this case before you use it.** "Do not assume that a particular classification algorithm will work well for a given case, just because it has been shown to work in published research" [1 p. 7].
2. **TEST-2** **Make the trials look like the case.** Validation must reflect "the conditions of the case under investigation" and use "relevant data" [6 §1.1]. Same length, same genre gap, same number of known texts. Changing only how far the topics differed moved one system's error cost from 0.53 to 0.78, where 1 means useless [6 §6.1].
3. **TEST-3** **Hold out whole documents, and keep them out of marker selection.** Otherwise "you will overestimate the accuracy of your method" [1 p. 14].
4. **TEST-4** **Compare against enough similar outsiders.** Choose "impostors that are as similar as possible to both Q and K in all ways other than authorship" [1 p. 9]. With too few or unconvincing ones "we will get many false positives" [5 p. 13].
5. **TEST-5** **Repeat on random halves of the markers.** A real match stays nearest across many subsets; a lucky one does not. One hundred rounds are enough [5 p. 11].
6. **TEST-6** **Let the method answer "don't know".** With 500 candidate bloggers, demanding an 80% share of rounds gave 90.2% precision at 22.2% recall: mostly silent, rarely wrong [5 p. 11]. Shared tasks reward "systems that leave difficult problems unanswered" [13 p. 4].
7. **TEST-7** **Count both kinds of error, for each author.** Under plain accuracy, "unreliable methods may appear reliable" when one author has most of the texts [1 p. 15]. Report how often an author's own texts are recognized and how often others' texts are given to that author.
8. **TEST-8** **Vary the setup and keep only what survives.** Attribution methods are "highly sensitive to the choice of authors and texts in the comparison corpus" [8 p. 1]. Try a second marker family, and drop one known text at a time.
9. **TEST-9** **Remove the true author and see whether the method still names someone.** This measures the error that matters for an open list, where "some unknown author outside that set is the actual author" [1 p. 3].
10. **TEST-10** **Adjust for the number of markers you test.** Test sixty markers at p < 0.05 and about three will differ by luck. Reinhart and others applied a "multiple comparison correction" across their markers [19 p. 2].

## 5. Claims

1. **CLAIM-1** **Never write that style proves authorship.** "Never claim that an analysis 'demonstrates' authorship. The best that can be said is where the strength of the evidence points, compared to particular alternatives" [1 p. 23].
2. **CLAIM-2** **State how well the evidence fits each explanation, not how likely the author is.** The second needs facts outside the text. Swapping the two is the fallacy of "transposing the conditional" [7 p. 10]. A 90% score is not a 90% chance that she wrote it.
3. **CLAIM-3** **Take the strength word from a measured error rate.** Similarity needs calibration "to show how similar is similar enough to determine likely authorship" [1 p. 23]. Forensic scales such as "moderate support" are defined on likelihood ratios [7 p. 17]; do not borrow them for a raw score.
4. **CLAIM-4** **Different style is weak evidence of different authors.** "The situation in which an author will use a small number of features in a consistently different way between works is typical" [14 p. 3]. Theme, genre, purpose and time all do this.
5. **CLAIM-5** **Show the markers behind the result, with an example of each.** "Do not treat an analysis method as a black box, but show what textual features it bases its result on" [1 p. 24]. This is also how you catch a stray page header or a topic word doing the work.
6. **CLAIM-6** **Name what else could explain the result.** "There are no stylometric features that uniquely indicate author identity, hence care must be taken to rule out alternative explanations" [1 p. 15].
7. **CLAIM-7** **Report an indeterminate result as a result.** The forensic scale has a place for it: "The forensic findings provide no assistance in addressing the issue" [7 p. 17].

## 6. Disguise, imitation and machines

1. **RISK-1** **Assume a motivated writer can hide.** Untrained people who tried to disguise their style cut attribution "to the level of random guessing" [17 p. 1]. A replication with a control group confirmed the effect but found the earlier size "may be overstated" [18 p. 1]. No match means little when the writer had a reason to hide.
2. **RISK-2** **Assume a motivated writer can frame someone.** Imitation of a known author succeeded "with 68-91% probability" [17 p. 1]. Where framing is plausible, a match alone means little.
3. **RISK-3** **Do not rule that a person used a machine from style alone.** In 2023, seven detectors wrongly flagged on average 61.22% of essays by non-native English writers [20 p. 2]. A 2026 study of Czech found "no systematic bias" in newer detectors [21 p. 1], so error rates depend on the detector, language and year. The cost of a false accusation does not.
4. **RISK-4** **Describe machine-like markers as rates against a reference.** In 2025, instruction-tuned models used present participial clauses "at 2 to 5 times the rate of human text" [19 p. 1] and nominalizations "at 1.5 to 2 times the rate of humans" [19 p. 2]. These are averages over thousands of texts from specific models; people write this way too. The fairest reference is the same person's earlier writing.

---

## Checklist for one analysis

1. Name the task and at least two explanations (`ASK-1`, `ASK-2`). Decide whether the candidate list is open (`ASK-3`).
2. Match genre, topic and period, or write down the mismatch (`TEXT-1`, `TEXT-2`). Strip quotations and boilerplate (`TEXT-3`). Ask who edited the texts (`TEXT-4`).
3. Check length, document count and balance (`SIZE-1`, `SIZE-4`, `SIZE-6`).
4. Fix markers and thresholds, then run trials on known texts under the same conditions (`ASK-5`, `TEST-1`, `TEST-2`).
5. Score the questioned text. Check that the result survives a second marker family and other known texts (`TEST-8`).
6. Read the leading markers in context. Discard topic words and artifacts (`CLAIM-5`, `MARK-2`).
7. Ask whether the writer had a reason to disguise or imitate (`RISK-1`, `RISK-2`).
8. Take the strength from the error rate, name the rival explanations, and stop there (`CLAIM-3`, `CLAIM-6`, `CLAIM-1`).

---

## References

Page numbers count the pages of the linked PDF, not the journal's page numbers.

**Method and evidence**

1. Shlomo Argamon, "Computational Forensic Authorship Analysis: Promises and Pitfalls", *Language and Law / Linguagem e Direito* 5(2) (2018): https://ojs.letras.up.pt/index.php/LLLD/article/download/6115/5757/0
2. Efstathios Stamatatos, "A Survey of Modern Authorship Attribution Methods", *JASIST* 60(3) (2009): https://icsdweb.aegean.gr/stamatatos/papers/survey.pdf
3. Maciej Eder, "Does Size Matter? Authorship Attribution, Small Samples, Big Problem", *Digital Scholarship in the Humanities* 30(2) (2015). Preprint: https://github.com/computationalstylistics/preprints/blob/master/Eder_Does_size_matter.pdf
4. Maciej Eder, "Short Samples in Authorship Attribution: A New Approach" (DH 2017): https://dh2017.adho.org/abstracts/341/341.pdf
5. Moshe Koppel and Yaron Winter, "Determining if Two Documents Are Written by the Same Author", *JASIST* 65(1) (2014). Preprint: https://u.cs.biu.ac.il/~koppel/papers/impostors-journal-revised2-140213.pdf
6. Shunichi Ishihara and others, "Validation in Forensic Text Comparison: Issues and Opportunities", *Languages* 9(2) (2024): https://www.mdpi.com/2226-471X/9/2/47. Cited by section.
7. ENFSI, *Guideline for Evaluative Reporting in Forensic Science* (2015): https://enfsi.eu/wp-content/uploads/2016/09/m1_guideline.pdf

**Markers and robustness**

8. Thomas Proisl and others, "Delta vs. N-Gram Tracing: Evaluating the Robustness of Authorship Attribution Methods" (LREC 2018): https://stephanie-evert.de/PUB/ProislEtc2018_LREC.pdf
9. Efstathios Stamatatos, "On the Robustness of Authorship Attribution Based on Character N-gram Features", *Journal of Law and Policy* 21(2) (2013): https://icsdweb.aegean.gr/stamatatos/papers/JLP2013.pdf
10. Upendra Sapkota and others, "Not All Character N-grams Are Created Equal: A Study in Authorship Attribution" (NAACL 2015): https://aclanthology.org/N15-1010.pdf
11. Mike Kestemont, "Function Words in Authorship Attribution: From Black Magic to Theory?" (CLfL 2014): https://aclanthology.org/W14-0908.pdf
12. Oren Halvani, Christian Winter and Lukas Graner, "Assessing the Applicability of Authorship Verification Methods" (ARES 2019): https://arxiv.org/pdf/1906.10551
13. Mike Kestemont and others, "Overview of the Cross-Domain Authorship Verification Task at PAN 2020": https://ceur-ws.org/Vol-2696/paper_264.pdf
14. Moshe Koppel, Jonathan Schler and Elisheva Bonchek-Dokow, "Measuring Differentiability: Unmasking Pseudonymous Authors", *JMLR* 8 (2007): https://jmlr.org/papers/volume8/koppel07a/koppel07a.pdf
15. Fiona Tweedie and Harald Baayen, "How Variable May a Constant Be? Measures of Lexical Richness in Perspective", *Computers and the Humanities* 32 (1998): https://doi.org/10.1023/A:1001749303137. Cited from the abstract.
16. Michael Covington and Joe McFall, "Cutting the Gordian Knot: The Moving-Average Type–Token Ratio (MATTR)", *Journal of Quantitative Linguistics* 17(2) (2010): https://doi.org/10.1080/09296171003643098. Cited by journal page.

**Disguise and machine-written text**

17. Michael Brennan and Rachel Greenstadt, "Practical Attacks Against Authorship Recognition Techniques" (IAAI 2009): https://cdn.aaai.org/ocs/i/iaai0020/257-3903-1-PB.pdf
18. Haining Wang, Patrick Juola and Allen Riddell, "Reproduction and Replication of an Adversarial Stylometry Experiment" (2022): https://arxiv.org/pdf/2208.07395
19. Alex Reinhart and others, "Do LLMs Write Like Humans? Variation in Grammatical and Rhetorical Styles" (2025): https://arxiv.org/pdf/2410.16107
20. Weixin Liang and others, "GPT Detectors Are Biased Against Non-Native English Writers", *Patterns* 4(7) (2023): https://arxiv.org/pdf/2304.02819
21. Adnan Al Ali, Jindřich Helcl and Jindřich Libovický, "Different Time, Different Language: Revisiting the Bias Against Non-Native Speakers in GPT Detectors" (EACL Student Research Workshop 2026): https://aclanthology.org/2026.eacl-srw.20.pdf
