"""Tests for accuracy/accuracy.py: the parsing that decides what counts as a hit, and that the check can fail."""

import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).parent / "accuracy"))

import accuracy  # noqa: E402


class Markers(unittest.TestCase):
    def test_strips_markers_and_keeps_line_numbers(self):
        source, labels = accuracy.parse_markers("int a, b; //@ field a, field b\n// plain\nRun(); //! call Run\n")
        self.assertEqual(source, "int a, b;\n// plain\nRun();\n")
        self.assertEqual([(x["line"], x["kind"], x["name"], x["defines"]) for x in labels],
                         [(1, "field", "a", True), (1, "field", "b", True), (3, "call", "Run", False)])

    def test_rejects_a_marker_that_would_label_nothing(self):
        for line in ("int a; //@ field b", "int a; //@ field", "int a; //@field a"):
            with self.subTest(line), self.assertRaises(accuracy.Fatal):
                accuracy.parse_markers(line)

    def test_fixture_has_no_markers_left(self):
        for name, (source, labels) in accuracy.load_fixture().items():
            self.assertTrue(labels, name)
            self.assertNotRegex(source, r"(//|#)\s*[@!]")


class Output(unittest.TestCase):
    def test_search(self):
        text = ('# Search: "Foo" in /a/b.h \u2014 6 matches (3 definitions, 3 usages)\n\n## Definitions (2)\n\n'
                "### b.h:3-10 [definition in ns]\n-> [3]   class Foo\n\n### b.h:12 [definition]\n\n"
                "### b.h:20-22 [impl]\n\n### b.h:5,7-8 [3 usages in class Foo]\n")
        self.assertEqual(accuracy.parse_search(text), ([(3, 10), (12, 12)], 2))
        self.assertEqual(accuracy.parse_search('# Search: "Foo" in /a/b.h \u2014 0 matches\n'), ([], 0))

    def test_output_that_is_not_understood_is_a_failure(self):
        for text in ("", "Foo is defined in b.h", "# Search: x \u2014 2 matches\n\nb.h, line 3",
                     "# Search: x \u2014 2 matches (1 definitions, 1 usages)\n\n### b.h:5 [usage]\n"):
            with self.subTest(text), self.assertRaises(accuracy.ToolFailure):
                accuracy.parse_search(text)
        with self.assertRaises(accuracy.ToolFailure):
            accuracy.parse_grok("missing required parameter: target", True)

    def test_grok(self):
        self.assertEqual(accuracy.parse_grok("# grok: geo.Shape [src/b.h:47]\n", False), ("b.h", 47))
        self.assertIsNone(accuracy.parse_grok("not found: Shape", True))

    def test_compact_test_list_counts_as_other_matches(self):
        text = '# Search: "Shape" in t.py \u2014 1 match\n\n## Tests (1)\n  test_a.py:171 \u2014 class Shape(Base):\n'
        self.assertEqual(accuracy.parse_search(text), ([], 1))

    def test_a_clipped_definition_list_is_an_error(self):
        entry = "### a.cs:{0} [definition]\n"
        text = '# Search: "Run" in a.cs \u2014 2 matches (2 definitions, 0 usages)\n\n'
        self.assertEqual(accuracy.parse_search(text + entry.format(3) + entry.format(9)), ([(3, 3), (9, 9)], 0))
        with self.assertRaises(accuracy.ToolFailure):
            accuracy.parse_search(text + entry.format(3))

    def test_an_empty_fixture_is_an_error(self):
        with tempfile.TemporaryDirectory() as empty, mock.patch.object(accuracy, "FIXTURE", Path(empty)):
            with self.assertRaises(accuracy.Fatal):
                accuracy.load_fixture()

    def test_a_definition_stands_for_the_first_line_that_names_it(self):
        lines = ["// Foo", "[A]", "[B]", "[C(\"Foo\")]", "@Foo.setter", "[E(nameof(Foo))]", "[F] class Foo", "{", "  Foo() {}", "}"]
        self.assertEqual(accuracy.named_line(lines, "Foo", 1, 10), 7)
        self.assertEqual(accuracy.named_line(lines, "Foo", 9, 9), 9)
        self.assertIsNone(accuracy.named_line(lines, "Foo", 2, 6))
        lines = ["[A(new[] { 1 },", "   nameof(Foo))]", r'[Tag("a \" ] Foo")]', "[[nodiscard]] int Foo();"]
        self.assertEqual(accuracy.named_line(lines, "Foo", 1, 4), 4)


class Sampling(unittest.TestCase):
    def name(self, ext, kind, source):
        return accuracy.declared_name(source.split("\n"), 0, ext, kind)

    def test_forward_declared_enum_is_not_a_declaration(self):
        self.assertIsNone(self.name(".h", "enum", "enum class Mode : uint8;"))
        self.assertEqual(self.name(".h", "enum", "enum class Mode : uint8"), "Mode")
        self.assertEqual(self.name(".h", "enum", "enum Mode { A, B };"), "Mode")

    def test_variable_initialised_with_parentheses_is_not_a_function(self):
        self.assertIsNone(self.name(".cpp", "function", 'static Setting Debug(\n    "debug", (1),\n    0);\nvoid F() {'))
        self.assertEqual(self.name(".cpp", "function", "static int Clamp(int a,\n    int b)\n{"), "Clamp")

    def test_code_is_told_from_prose_and_lines_from_carriage_returns(self):
        source = 'class Till:\n    """This\n    class opens it.\n    """\n    def shut(self): pass'
        code = accuracy.without_docs(source.split("\n"), ".py")
        names = [accuracy.declared_name(code, i, ".py", kind) for i in range(len(code)) for kind in ("type", "method")]
        self.assertEqual((len(code), [name for name in names if name]), (5, ["Till", "shut"]))
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "old.py"
            path.write_bytes(b"a = 1\rb = 2\r\nc = 3")
            self.assertEqual(accuracy.read_lines(path), ["a = 1\rb = 2", "c = 3"])


class Check(unittest.TestCase):
    def check(self, failures, known, errors=()):
        """Run `fixture --check` on given results. Return (exit code, what it printed)."""
        with tempfile.TemporaryDirectory() as directory:
            baseline = Path(directory) / "baseline.json"
            baseline.write_text(accuracy.json.dumps(known))
            out = io.TextIOWrapper(io.BytesIO(), encoding="utf-8")
            with mock.patch.object(accuracy, "BASELINE", baseline), \
                    mock.patch.object(accuracy, "measure_fixture", return_value=(set(failures), {}, list(errors))), \
                    mock.patch.object(sys, "argv", ["accuracy.py", "fixture", "--check"]), \
                    contextlib.redirect_stdout(out):
                code = accuracy.main()
            out.seek(0)
            return code, out.read()

    def test_any_difference_from_the_baseline_fails(self):
        self.assertEqual(self.check(["search a"], ["search a"])[0], 0)
        code, out = self.check(["search a", "search b"], ["search a"])
        self.assertEqual((code, "NEW FAILURE search b" in out), (1, True))
        code, out = self.check(["search a"], ["search a", "search b"])
        self.assertEqual((code, "NOW PASSES (or no longer in the fixture) search b" in out), (1, True))
        self.assertEqual(self.check(["search a"], ["search a"], ["search x: boom"])[0], 1)


if __name__ == "__main__":
    unittest.main()
