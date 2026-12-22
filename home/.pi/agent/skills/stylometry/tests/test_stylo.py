"""Behaviour of the stylometry tool, driven through its command line.

Writers are simulated: each draws words from the same vocabulary with its own
habits, so the true author of every text is known.

Run: python3 -m unittest discover -s <skill>/tests
"""

from __future__ import annotations

import contextlib
import io
import random
import re
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Dict, List, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "scripts"))

import stylo  # noqa: E402

VOCABULARY = (
    "the and of to in that it is was for on with as at by this had not but from or have an they which "
    "you were her all she there would their we him been has when who will more no if out so said what "
    "up its about into than them can only other new some could time these two may then do first any my "
    "now such like our over man me even most made after also did many before must through back years "
    "where much your way well down should because each just those people too little state good very make"
).split()


def habits(seed: int) -> List[float]:
    """One writer's word preferences around a shared, frequency-ranked norm."""
    rng = random.Random(seed)
    return [rng.lognormvariate(0, 0.5) / (rank + 5) for rank in range(len(VOCABULARY))]


def prose(writer: List[float], words: int, seed: int, comma: float = 0.05) -> str:
    rng = random.Random(seed)
    out, left = [], rng.randint(8, 25)
    for word in rng.choices(VOCABULARY, writer, k=words):
        left -= 1
        end = "." if left == 0 else "," if rng.random() < comma else ""
        out.append(word + end)
        left = left or rng.randint(8, 25)
    return " ".join(out) + "."


class StyloTest(unittest.TestCase):
    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)

    def write(self, name: str, text: str) -> Path:
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def run_tool(self, *argv: object) -> Tuple[int, str, str]:
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = stylo.main([str(a) for a in argv])
        return code, out.getvalue(), err.getvalue()

    def succeed(self, *argv: object) -> str:
        code, out, err = self.run_tool(*argv)
        self.assertEqual((code, err), (0, ""))
        return out

    def fail_with(self, message: str, *argv: object) -> None:
        code, out, err = self.run_tool(*argv)
        self.assertEqual((code, out), (1, ""))
        self.assertIn(message, err)

    def known(self, writers: Dict[str, List[float]], documents: int = 6, words: int = 1000) -> Path:
        for w, (name, writer) in enumerate(writers.items()):
            for d in range(documents):
                self.write(f"known/{name}/{d}.txt", prose(writer, words, 1000 * w + d))
        return self.root / "known"

    def fact(self, report: str, label: str) -> str:
        found = re.search(rf"^- {label}: (.*)$", report, re.M)
        assert found, f"no {label} line in the report"
        return found.group(1)

    # attribute

    def test_a_distinct_writer_among_many_candidates_is_named(self) -> None:
        writers = {f"w{i}": habits(i) for i in range(6)}
        question = self.write("q.txt", prose(writers["w3"], 1000, 99_999))
        report = self.succeed("attribute", "--questioned", question, "--known", self.known(writers))
        self.assertEqual(self.fact(report, "Named"), "w3")
        self.assertRegex(self.fact(report, "Strength"), "^(weakly )?supported;")

    def test_writers_with_the_same_habits_are_never_told_apart(self) -> None:
        same = habits(1)
        question = self.write("q.txt", prose(same, 1000, 99_999))
        known = self.known({f"w{i}": same for i in range(4)})
        for candidates in ([], ["--closed"]):
            report = self.succeed("attribute", "--questioned", question, "--known", known, *candidates)
            self.assertTrue(self.fact(report, "Strength").startswith("indeterminate"), report)

    def test_two_candidates_cannot_support_an_open_question(self) -> None:
        writers = {"ann": habits(1), "bob": habits(2)}
        question = self.write("q.txt", prose(writers["ann"], 1000, 99_999))
        known = self.known(writers, documents=16)
        opened = self.succeed("attribute", "--questioned", question, "--known", known)
        closed = self.succeed("attribute", "--questioned", question, "--known", known, "--closed")
        self.assertIn("needs at least three authors", self.fact(opened, "Strength"))
        self.assertEqual(self.fact(closed, "Named"), "ann")
        self.assertTrue(self.fact(closed, "Strength").startswith("weakly supported"), closed)

    def test_one_document_per_author_gives_no_strength(self) -> None:
        writers = {"ann": habits(1), "bob": habits(2)}
        question = self.write("q.txt", prose(writers["ann"], 1000, 99_999))
        known = self.known(writers, documents=1)
        report = self.succeed("attribute", "--questioned", question, "--known", known, "--closed")
        self.assertTrue(self.fact(report, "Strength").startswith("indeterminate"), report)

    def test_the_questioned_text_among_the_known_texts_is_refused(self) -> None:
        known = self.known({"ann": habits(1), "bob": habits(2)}, documents=2)
        copied = self.write("q.txt", (known / "ann" / "0.txt").read_text(encoding="utf-8"))
        self.fail_with("hold the same text", "attribute", "--questioned", copied, "--known", known)

    def test_a_candidate_without_long_enough_texts_is_refused(self) -> None:
        known = self.known({"ann": habits(1), "bob": habits(2)}, documents=2)
        self.write("known/cat/0.txt", prose(habits(3), 200, 5))
        question = self.write("q.txt", prose(habits(1), 1000, 99_999))
        self.fail_with("no text by cat", "attribute", "--questioned", question, "--known", known)

    # compare

    def sides(self, a: List[float], b: List[float], comma_b: float = 0.05) -> List[object]:
        first = [self.write(f"a{i}.txt", prose(a, 600, i)) for i in range(10)]
        second = [self.write(f"b{i}.txt", prose(b, 600, 100 + i, comma_b)) for i in range(10)]
        return ["compare", "--a", *first, "--b", *second]

    def test_a_planted_habit_is_the_difference_reported(self) -> None:
        same = habits(1)
        report = self.succeed(*self.sides(same, same, comma_b=0.15))
        self.assertRegex(report, r"- 1 of \d+ markers differ")
        self.assertRegex(report, r"\| commas \| [\d.]+ \| [\d.]+ \| 0% of pairs \| <0.001 \|")

    def test_texts_by_one_writer_show_no_difference(self) -> None:
        same = habits(1)
        self.assertRegex(self.succeed(*self.sides(same, same)), r"- 0 of \d+ markers differ")

    def test_a_pair_of_short_texts_is_described_but_not_tested(self) -> None:
        a = self.write("a.txt", prose(habits(1), 600, 1))
        b = self.write("b.txt", prose(habits(2), 600, 2))
        report = self.succeed("compare", "--a", a, "--b", b)
        self.assertIn("Too few units to test", report)
        self.assertNotIn("markers differ", report)

    # reading text

    def test_words_the_author_did_not_write_are_left_out(self) -> None:
        own = prose(habits(1), 600, 1)
        plain = self.write("plain.md", own)
        marked = self.write("marked.md", f"> quoted words here\n\n{own}\n\n```\nlet code = 1;\n```\n")
        figures = [self.succeed("profile", p).split("| Marker", 1)[1] for p in (plain, marked)]
        self.assertEqual(figures[0], figures[1])

    def test_quote_and_dash_characters_do_not_change_the_profile(self) -> None:
        own = "\"It's late,\" she said -- and left. " * 60
        curly = own.replace('"It', "“It").replace(',"', ",”").replace("'", "’").replace(" -- ", "—")
        straight_path, curly_path = self.write("s.txt", own), self.write("c.txt", curly)
        self.assertEqual(
            self.succeed("profile", straight_path).split("| Marker", 1)[1],
            self.succeed("profile", curly_path).split("| Marker", 1)[1],
        )

    def test_text_that_cannot_be_measured_is_refused(self) -> None:
        cases = {
            "script without spaces": "これは日本語の文章です。" * 50,
            "no words left": "> only a quotation\n",
            "words a profile needs": "Too short to say.",
        }
        for i, (message, text) in enumerate(cases.items()):
            with self.subTest(message):
                self.fail_with(message, "profile", self.write(f"{i}.txt", text))
        self.fail_with("no such file", "profile", self.root / "missing.txt")


if __name__ == "__main__":
    unittest.main()
