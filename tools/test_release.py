"""What release.py decides without the network: `py -3 -m unittest discover -s tools -p "test_*.py"`."""

import unittest

import release


class Versions(unittest.TestCase):
    def test_a_later_version_orders_after(self):
        self.assertLess(release.numbers("0.18.0-lack.2"), release.numbers("0.18.0-lack.10"))
        self.assertLess(release.numbers("0.18.0-lack.10"), release.numbers("0.19.0-lack.1"))

    def test_only_the_forks_versions_are_taken(self):
        for version in ("0.18.0", "v0.18.0-lack.3", "0.18.0-lack", "0.18.0-lack.3 "):
            with self.assertRaises(release.Refused):
                release.numbers(version)

    def test_every_file_of_the_tree_says_the_version_as_often_as_expected(self):
        old = release.version_in((release.ROOT / "Cargo.toml").read_text("utf-8"))
        for name in release.SAID_IN:
            text = (release.ROOT / name).read_text("utf-8")
            new = release.raised(name, text, old, "9.9.9-lack.9")
            self.assertNotIn(f'"{old}"', new, name)
            self.assertNotIn(f'"={old}"', new, name)
            self.assertEqual(new.replace("9.9.9-lack.9", old), text, name)

    def test_a_file_that_says_it_less_often_is_refused(self):
        with self.assertRaises(release.Refused):
            release.raised("Cargo.toml", 'version = "0.1.0-lack.1"\n', "0.1.0-lack.1", "0.1.0-lack.2")

    def test_a_dependency_of_the_same_version_is_left_alone(self):
        mine = 'name = "tilth"\nversion = "1.0.0-lack.1"\n\nname = "tilth-core"\nversion = "1.0.0-lack.1"\n'
        other = 'name = "other"\nversion = "1.0.0-lack.1"\n'
        new = release.raised("Cargo.lock", mine + other, "1.0.0-lack.1", "1.0.0-lack.2")
        self.assertTrue(new.endswith(other))


class Green(unittest.TestCase):
    def test_what_failed_runs_or_never_ran_is_named(self):
        def ran(name, conclusion, status="completed"):
            return {"name": name, "status": status, "conclusion": conclusion}

        passed = [ran("CI", "success"), ran("Test", "success"), ran("scorecard", "skipped")]
        self.assertEqual(release.not_green(passed), [])
        self.assertEqual(release.not_green(passed[:1]), ["Test: did not run"])
        running = [ran("CI", "failure"), ran("Test", "", "in_progress")]
        self.assertEqual(release.not_green(running), ["CI: failure", "Test: in_progress"])


if __name__ == "__main__":
    unittest.main()
