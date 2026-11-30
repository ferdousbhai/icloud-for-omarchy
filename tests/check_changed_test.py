#!/usr/bin/env python3
"""Holds bin/check-changed.rules to what Cargo knows: `bin/check --changed` must run, for a changed crate, that
crate's checks and those of every crate that depends on it, and for a file a crate compiles in from outside its
folder, that crate's. bin/check runs this every time; bin/test-check-changed tests the rest of the table."""
import json
import os
import re
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CHECK = (ROOT / "bin/check").read_text()
# A crate's group, as bin/check asks for it: `if selected photos; then pkgs+=(-p icloud-photos)`.
GROUPS = {crate: group for group, crate in re.findall(r"selected ([a-z-]+); then pkgs\+=\(-p ([a-z-]+)\)", CHECK)}
# An app's QA, as bin/check builds it: `selected qa-photos; then ... features+=(icloud-photos/qa)`.
QA = {crate: group for group, crate in re.findall(r"selected (qa-[a-z]+); then\s+apps\+=.*features\+=\(([a-z-]+)/qa\)", CHECK)}


def decided(*paths):
    """What the table runs for these changed paths: None for everything, else the groups."""
    out = subprocess.check_output(
        ["bash", "-c", "source bin/check-changed && changed_rules bin/check-changed.rules && changed_decide"],
        cwd=ROOT, text=True, input="\n".join(paths) + "\n")
    if re.search(r"^everything: ", out, re.M):
        return None
    return set(re.findall(r"^run ([^:]+): ", out, re.M))


class Crates(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        meta = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"], cwd=ROOT))
        cls.packages = {p["name"]: p for p in meta["packages"]}
        cls.dirs = {name: os.path.relpath(os.path.dirname(p["manifest_path"]), meta["workspace_root"])
                    for name, p in cls.packages.items()}
        # Every kind of dependency counts: a crate's tests are built with its dev-dependencies.
        links = {name: {d["name"] for d in p["dependencies"] if d.get("path")} for name, p in cls.packages.items()}
        cls.reached = {}
        for name in links:
            hit = {name}
            while True:
                more = {n for n, deps in links.items() if deps & hit} - hit
                if not more:
                    break
                hit |= more
            cls.reached[name] = hit

    def needed(self, crates):
        """The groups a change to these crates must run, or None where one of them has no group of its own."""
        if not crates <= set(GROUPS):
            return None
        return {GROUPS[c] for c in crates} | {QA[c] for c in crates if c in QA}

    def assertRuns(self, path, crates):
        got, needed = decided(path), self.needed(crates)
        if got is None:
            return
        self.assertIsNotNone(needed, f"{path} must run everything: it reaches {sorted(crates - set(GROUPS))}, "
                             "which have no group in bin/check")
        self.assertEqual(needed - got, set(), f"{path} reaches {sorted(crates)}: bin/check-changed.rules must "
                         f"run {sorted(needed - got)} for it too")

    def test_bin_check_names_the_workspace_s_crates(self):
        self.assertTrue(GROUPS and QA, "bin/check's crate and QA lines were not found")
        self.assertEqual(set(GROUPS) - set(self.packages), set())
        self.assertEqual(set(QA) - set(self.packages), set())
        # A crate with a window (its -app binary) and feature `qa` has scripts bin/qa drives.
        windows = {name for name, p in self.packages.items()
                   if "qa" in p["features"] and any(t["name"] == f"{name}-app" for t in p["targets"])}
        self.assertEqual(windows, set(QA))

    def test_a_changed_crate_runs_every_crate_that_depends_on_it(self):
        for name, folder in self.dirs.items():
            for file in ("Cargo.toml", "src/lib.rs", "src/new.rs", "tests/new.rs"):
                with self.subTest(crate=name, file=file):
                    self.assertRuns(f"{folder}/{file}", self.reached[name])

    def test_a_file_compiled_in_from_outside_a_crate_s_folder_runs_that_crate(self):
        # include_str!, include_bytes! and #[path], which are read beside the source file that names them.
        named = re.compile(r'(?:include_(?:str|bytes)!\(\s*|#\[path\s*=\s*)"([^"]+)"')
        owner = lambda path: max((n for n, d in self.dirs.items() if path.startswith(d + "/")),
                                 key=lambda n: len(self.dirs[n]), default=None)
        found = 0
        for source in subprocess.check_output(["git", "ls-files", "-co", "--exclude-standard", "*.rs"],
                                              cwd=ROOT, text=True).splitlines():
            crate = owner(source)
            if crate is None or not (ROOT / source).is_file():
                continue
            for relative in named.findall((ROOT / source).read_text(errors="replace")):
                target = os.path.normpath(os.path.join(os.path.dirname(source), relative))
                if owner(target) == crate:
                    continue
                found += 1
                with self.subTest(source=source, file=target):
                    self.assertRuns(target, self.reached[crate])
        # sessiond/src/cli.rs compiles docs/skills/icloud/SKILL.md in: if this finds none, it has stopped looking.
        self.assertGreater(found, 0)


if __name__ == "__main__":
    unittest.main()
