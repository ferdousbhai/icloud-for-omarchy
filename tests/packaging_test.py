#!/usr/bin/env python3
"""Package provenance, ARM migration and exact-release checks without root."""
import io
import os
import pwd
import re
import shutil
import tomllib
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
COMMIT = "a" * 40
# Root in a user namespace that has subordinate uids to switch to.
NAMESPACE = ["unshare", "--user", "--map-auto", "--map-root-user", "--mount", "--fork"]
# The recipe's pkgname is the one list of packages.
PACKAGES = tuple(subprocess.check_output(
    ["bash", "-c", 'source packaging/PKGBUILD; printf "%s\\n" "${pkgname[@]}"'], cwd=ROOT, text=True,
).split())


class Packaging(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.work = Path(self.tmp.name).resolve()
        self.bin = self.work / "bin"
        self.bin.mkdir()
        self.env = dict(os.environ, PATH=f"{self.bin}:{os.environ['PATH']}")
        self.stub("bsdtar", 'exec tar "$@"')

    def stub(self, name, script):
        path = self.bin / name
        path.write_text("#!/bin/bash\n" + script + "\n")
        path.chmod(0o755)

    def package(self, arch, pkg, version="1.2.3-1", metadata_arch=None):
        folder = self.work / f"icloud-{arch}"
        folder.mkdir(exist_ok=True)
        (folder / "source-commit.txt").write_text(COMMIT + "\n")
        path = folder / f"{pkg}-{version}-{arch}.pkg.tar.zst"
        data = f"pkgname = {pkg}\npkgver = {version}\narch = {metadata_arch or arch}\n".encode()
        with tarfile.open(path, "w") as archive:
            info = tarfile.TarInfo(".PKGINFO")
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))

    def collect(self, *more):
        return subprocess.run([str(ROOT / "bin/collect-packages"), str(self.work), COMMIT, str(self.work / "out"), *more], env=self.env, capture_output=True)

    def copy_scripts(self, root, *names):
        (root / "bin").mkdir(parents=True)
        for name in names:
            shutil.copy2(ROOT / "bin" / name, root / "bin" / name)

    def need_namespace(self):
        # Where user namespaces are refused (a container), `unshare --map-auto` fails but leaves its uid-map helper
        # behind, holding whatever output it was given: so a plain namespace is asked for first, which has no
        # helper, and the probe's output goes nowhere a wait could hang on.
        for probe in (["unshare", "--user", "true"], [*NAMESPACE, "true"]):
            try:
                if subprocess.run(probe, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL, timeout=30).returncode:
                    self.skipTest("subordinate UID namespaces unavailable")
            except subprocess.TimeoutExpired:
                self.skipTest("subordinate UID namespaces unavailable (the probe hung)")

    def populate(self):
        for arch in ("x86_64", "aarch64"):
            for pkg in PACKAGES:
                self.package(arch, pkg)

    def suite_checkout(self):
        root = self.work / "suite"
        (root / "packaging").mkdir(parents=True)
        (root / "Cargo.toml").write_text('[workspace.package]\nversion = "0.8.0"\n')
        for recipe in ("PKGBUILD", "icloud-drive.install"):
            shutil.copy2(ROOT / "packaging" / recipe, root / "packaging" / recipe)
        subprocess.run(["git", "init", "-q", "-b", "main", str(root)], check=True)
        for key, value in (("user.name", "Suite test"), ("user.email", "test@localhost"), ("commit.gpgsign", "false"), ("core.hooksPath", "/dev/null")):
            subprocess.run(["git", "config", key, value], cwd=root, check=True)
        subprocess.run(["git", "add", "."], cwd=root, check=True)
        subprocess.run(["git", "commit", "-qm", "Initial suite"], cwd=root, check=True)
        return root

    def test_suite_versions_ignore_old_app_tags_and_follow_suite_tags(self):
        root = self.suite_checkout()
        subprocess.run(["git", "tag", "notes-v99.0.0"], cwd=root, check=True)
        def version():
            return subprocess.check_output(["bash", "-ec", 'source packaging/PKGBUILD; pkgver'], cwd=root, text=True).strip()
        self.assertRegex(version(), r"^0\.8\.0\.r1\.[0-9a-f]+$")
        subprocess.run(["git", "tag", "v0.8.0"], cwd=root, check=True)
        self.assertEqual(version(), "0.8.0")
        subprocess.run(["git", "commit", "--allow-empty", "-qm", "Development"], cwd=root, check=True)
        self.assertRegex(version(), r"^0\.8\.0\.r1\.[0-9a-f]+$")

    @unittest.skipUnless(shutil.which("makepkg"), "native Arch makepkg unavailable")
    def test_makepkg_can_rewrite_and_reload_suite_version(self):
        root = self.suite_checkout()
        self.stub("cargo", "exit 0")
        self.stub("rustc", "echo 'host: aarch64-unknown-linux-gnu'")
        versions = []
        for _ in range(2):
            result = subprocess.run(["makepkg", "--nobuild", "--nodeps"], cwd=root / "packaging", env=self.env, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            versions.append(subprocess.check_output(["bash", "-ec", 'source packaging/PKGBUILD; echo "$pkgver"'], cwd=root, text=True))
        self.assertEqual(versions[0], versions[1])

    def test_installer_offers_the_packages_the_recipe_builds(self):
        # install.sh runs standalone, so it carries its own list.
        listed = re.search(r"^PACKAGES=\((.*)\)$", (ROOT / "install.sh").read_text(), re.M).group(1).split()
        self.assertEqual(len(listed), len(set(listed)))
        self.assertEqual(set(listed), set(PACKAGES))

    def test_every_app_needs_the_command_line_and_sign_in_of_its_own_suite(self):
        # Installing or upgrading one app must bring icloud (its commands and the sign-in) up with
        # it: Omarchy's package command upgrades only what it is asked for.
        recipe = (ROOT / "packaging/PKGBUILD").read_text()
        self.assertEqual(PACKAGES[0], "icloud")
        for package in PACKAGES[1:]:
            body = recipe.split(f"package_{package}() {{", 1)[1].split("\n}", 1)[0]
            depends = next(line for line in body.splitlines() if line.strip().startswith("depends="))
            self.assertIn('"icloud>=$pkgver"', depends, package)
        # icloud takes icloud-session's place, under its name for what still names it, and no other package's.
        # icloud-contacts, which 0.17.0's icloud replaced, is the Contacts window's package again: nothing replaces
        # or conflicts with it, so the Contacts window of 0.11 to 0.12 upgrades to it.
        body = recipe.split("package_icloud() {", 1)[1].split("\n}", 1)[0]
        self.assertIn('provides=("icloud-session=$pkgver")', body)
        self.assertIn("replaces=('icloud-session')", body)
        self.assertIn("conflicts=('icloud-session')", body)
        self.assertIn("icloud-contacts", PACKAGES)
        code = "\n".join(line for line in recipe.splitlines() if not line.strip().startswith("#"))
        self.assertNotRegex(code, r"(replaces|conflicts|provides)=\([^)]*icloud-contacts")

    def check_links(self, pkgdir, *libraries, ceiling=None):
        script = 'source packaging/PKGBUILD; pkgname=icloud-test; _glibc_ceiling=${CEILING:-$_glibc_ceiling}; _check_links "$@"'
        return subprocess.run(["bash", "-c", script, "_", *libraries], cwd=ROOT, capture_output=True, text=True,
                              env=dict(os.environ, pkgdir=str(pkgdir), CEILING=ceiling or ""))

    def test_a_binary_that_would_not_load_on_an_older_ring_is_refused(self):
        # The packages are built once, against the newest libraries, and installed where they are older: a
        # binary may link only what its package names, and need no glibc above the ceiling.
        main = self.work / "main.c"
        main.write_text("int main(void) { return 0; }\n")
        empty = self.work / "empty.c"
        empty.write_text("")

        def package(name, *sonames):
            # A package holding a script and one binary linking libc and the libraries named.
            pkg = self.work / name
            (pkg / "usr/bin").mkdir(parents=True)
            (pkg / "usr/share").mkdir()
            (pkg / "usr/share/script").write_text("#!/bin/sh\n")
            for soname in sonames:
                subprocess.run(["cc", "-shared", "-o", self.work / soname, f"-Wl,-soname,{soname}", empty], check=True)
            subprocess.run(["cc", "-o", pkg / "usr/bin/tool", main, "-Wl,--no-as-needed", f"-L{self.work}",
                            *(f"-l:{soname}" for soname in sonames)], check=True)
            return pkg

        plain = package("plain")
        self.assertEqual(self.check_links(plain).returncode, 0)
        for soname in ["libssl.so.3", "libcrypto.so.3", "libQt6Core.so.6", "libadwaita-1.so.0"]:
            with self.subTest(soname=soname):
                pkg = package(soname.split(".")[0], soname)
                # No app's own list lets it through either.
                refused = self.check_links(pkg, "libsqlite3.so.0", "libgtk-4.so.1")
                self.assertEqual(refused.returncode, 1)
                self.assertIn(f"usr/bin/tool links {soname}, which icloud-test may not link", refused.stderr)
        # A library is allowed to the package that names it, and to no other.
        named = package("named", "libshumate-1.0.so.1")
        self.assertEqual(self.check_links(named, "libshumate-1.0.so.1").returncode, 0)
        self.assertEqual(self.check_links(named, "libshumate-1.0.so").returncode, 1)
        self.assertEqual(self.check_links(named).returncode, 1)
        # glibc: every binary needs some version of it, so a ceiling below that refuses it.
        above = self.check_links(plain, ceiling="2.1")
        self.assertEqual(above.returncode, 1)
        self.assertRegex(above.stderr, r"usr/bin/tool needs glibc [0-9.]+, above the 2\.1 a package may need")
        # A package with nothing to read has not been checked, unless it says it has no binary.
        (self.work / "empty").mkdir()
        for pkg in [self.work / "empty", self.work / "no-such-package"]:
            nothing = self.check_links(pkg)
            self.assertEqual(nothing.returncode, 1)
            self.assertIn("no binary", nothing.stderr)
        script = 'source packaging/PKGBUILD; pkgname=icloud-test; _no_binary=1 _check_links'
        said = subprocess.run(["bash", "-c", script], cwd=ROOT, capture_output=True, text=True,
                              env=dict(os.environ, pkgdir=str(self.work / "empty")))
        self.assertEqual(said.returncode, 0, said.stderr)

    def test_every_package_has_its_links_checked_against_what_it_depends_on(self):
        recipe = (ROOT / "packaging/PKGBUILD").read_text()
        ceiling = subprocess.check_output(
            ["bash", "-c", 'source packaging/PKGBUILD; echo "$_glibc_ceiling ${_gtk_links[*]}"'], cwd=ROOT, text=True,
        ).split()
        self.assertEqual(ceiling[0], "2.39")
        gtk = set(ceiling[1:])
        # The package that brings each library a binary may link; glibc and libgcc_s are every package's.
        owner = {
            "libsqlite3.so.0": "sqlite",
            "libcurl.so.4": "curl",
            "libshumate-1.0.so.1": "libshumate",
            "libwebkitgtk-6.0.so.4": "webkitgtk-6.0",
        }
        for package in PACKAGES:
            with self.subTest(package=package):
                body = recipe.split(f"package_{package}() {{", 1)[1].split("\n}", 1)[0]
                # The last thing a package does, so that it reads every file.
                last = body.rstrip().splitlines()[-1].split()
                if last[0] == "_no_binary=1":
                    # A package of a unit and its doc alone (icloud-drive) says so, and links nothing.
                    self.assertEqual(package, "icloud-drive")
                    last = last[1:]
                self.assertEqual(last[0], "_check_links", package)
                depends = re.search(r"^  depends=\((.*)\)$", body, re.M).group(1)
                for library in last[1:]:
                    if library == '"${_gtk_links[@]}"':
                        self.assertIn("'gtk4'", depends)
                    else:
                        self.assertIn(f"'{owner[library]}'", depends, library)
                        self.assertNotIn(library, gtk)
        for library in gtk | set(owner):
            self.assertNotRegex(library, r"ssl|crypto|Qt|adwaita")
        for app in ["photos", "findmy", "reminders", "notes", "mail", "contacts", "calendar"]:
            body = recipe.split(f"package_icloud-{app}() {{", 1)[1].split("\n}", 1)[0]
            # The one-name layout, and with it the old /usr/bin/icloud-<app>-app for existing key bindings.
            self.assertIn("_package_gtk_app", body)
            # The Lucide icons omui compiles into the window are ISC (NOTICE).
            self.assertIn("license=('MIT' 'ISC')", body)
        # The sign-in window is the owner's Chromium-family browser, with nothing of omui's in its command: the
        # package is MIT alone, links no web engine, and requires no one browser (that would install Chromium
        # again where the owner took Chrome): each the window can be is an optional dependency.
        session = recipe.split("package_icloud() {", 1)[1].split("\n}", 1)[0]
        self.assertNotIn("license=", session)
        depends = re.search(r"\bdepends=\(([^)]*)\)", session).group(1)
        self.assertNotRegex(depends, r"chrom|brave|edge")
        self.assertIn("'xdg-utils'", depends)
        optional = re.search(r"optdepends=\(([^)]*)\)", session).group(1)
        for browser in ["chromium", "google-chrome", "brave-bin", "brave-origin-bin", "microsoft-edge-stable-bin"]:
            self.assertIn(f"'{browser}: ", optional)
        self.assertNotRegex(session, r"webkit|gst-plugins|_gtk_links")

    def test_an_app_is_installed_under_its_one_name(self):
        # Omarchy's one name: the desktop entry and the icon are the package's name, the commands `icloud <app>`;
        # the window's binary is in /usr/lib/<name>/, with the old /usr/bin/<name>-app kept as a link to it.
        src = self.work / "src" / "icloud-for-omarchy"
        (src / "photos/data").mkdir(parents=True)
        for name in ["icloud-photos.desktop", "icloud-photos.svg"]:
            (src / "photos/data" / name).write_text(name)
        for name in ["photos/README.md", "LICENSE", "NOTICE"]:
            (src / name).write_text(name)
        release = self.work / "target/release"
        release.mkdir(parents=True)
        (release / "icloud-photos-app").write_text("icloud-photos-app")
        pkg = self.work / "pkg"
        subprocess.run(
            ["bash", "-ec", 'source packaging/PKGBUILD; pkgname=icloud-photos; _package_gtk_app'], cwd=ROOT, check=True,
            env=dict(os.environ, srcdir=str(self.work / "src"), pkgdir=str(pkg),
                     CARGO_TARGET_DIR=str(self.work / "target")),
        )
        self.assertFalse((pkg / "usr/bin/icloud-photos").exists(), "the command line is icloud's")
        self.assertEqual((pkg / "usr/lib/icloud-photos/icloud-photos-app").read_text(), "icloud-photos-app")
        self.assertEqual(os.readlink(pkg / "usr/bin/icloud-photos-app"), "../lib/icloud-photos/icloud-photos-app")
        self.assertEqual((pkg / "usr/bin/icloud-photos-app").read_text(), "icloud-photos-app")
        self.assertTrue((pkg / "usr/share/applications/icloud-photos.desktop").is_file())
        self.assertTrue((pkg / "usr/share/icons/hicolor/scalable/apps/icloud-photos.svg").is_file())
        # Every app's entry is named by the app and opens the window through `icloud <app> open`.
        for app in ["photos", "findmy", "reminders", "notes", "mail", "contacts", "calendar"]:
            name = f"icloud-{app}"
            entry = (ROOT / app / "data" / f"{name}.desktop").read_text().splitlines()
            for line in [f"Exec=icloud {app} open", f"Icon={name}", f"StartupWMClass={name}"]:
                self.assertIn(line, entry, name)
            self.assertTrue((ROOT / app / "data" / f"{name}.svg").is_file(), name)
        session = (ROOT / "sessiond/data/icloud-session.desktop").read_text().splitlines()
        self.assertIn("StartupWMClass=icloud-session", session)

    def test_every_push_runs_the_check_in_arch_with_what_the_recipe_builds_with(self):
        workflow = (ROOT / ".github/workflows/check.yml").read_text()
        triggers = workflow.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
        # No filter on the push: a tag's push starts the full run bin/release waits for.
        self.assertIn("  push:\n  pull_request:", triggers)
        # And main is checked in full every night, or when asked.
        self.assertIn("  schedule:", triggers)
        self.assertIn("  workflow_dispatch:", triggers)
        self.assertRegex(workflow, r"container:(?:\s+archlinux:|\n\s+image:\s+archlinux:)")
        # CI named to the tests, so Notes' black-box suite cannot be skipped, and as a regular user.
        self.assertIn('as_builder=(runuser -u builder -- env CI=true ', workflow)
        self.assertIn('"${as_builder[@]}" bin/check ${{ steps.scope.outputs.arguments }}', workflow)
        # Everything, unless the push is to the default branch: nothing else may be given --changed.
        scope = workflow.split("- name: What to check", 1)[1].split("- name:", 1)[0]
        self.assertEqual(re.findall(r'arguments=("[^"]*")', scope), ['"--all"', '"--changed $BEFORE"'])
        narrowed = scope.split('arguments="--changed $BEFORE"', 1)[0]
        self.assertIn('if [[ $GITHUB_EVENT_NAME == push && $GITHUB_REF == "refs/heads/${{ github.event.repository.default_branch }}" ]]; then', narrowed)
        self.assertIn("status=success", narrowed)
        self.assertEqual(workflow.count("--changed $BEFORE"), 1)
        # A run that skipped crates saves no cache, nor does a tag's.
        self.assertIn("if: steps.cache.outputs.cache-hit != 'true' && steps.said.outputs.everything == 'true' && github.ref_type != 'tag'", workflow)
        install = re.search(r"pacman -Syu --noconfirm --needed ([^\n\\]*(?:\\\n[^\n\\]*)*)", workflow).group(1)
        installed = set(install.replace("\\", " ").split())
        makedepends = subprocess.check_output(
            ["bash", "-c", 'source packaging/PKGBUILD; printf "%s\\n" "${makedepends[@]}"'], cwd=ROOT, text=True,
        ).split()
        # Arch's rust package brings cargo, clippy and rustfmt.
        self.assertEqual(set(makedepends) - {"cargo"} - installed, set())
        # The windows' QA scripts run on gtk4's broadway display, and the installers on the runner itself.
        self.assertIn("gtk4", installed)
        self.assertIn("tests/install_test.sh", workflow)

    def test_all_rust_crates_inherit_one_locked_suite_version(self):
        workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]
        expected = workspace["package"]["version"]
        versions = {p["name"]: p["version"] for p in tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]}
        for member in workspace["members"]:
            package = tomllib.loads((ROOT / member / "Cargo.toml").read_text())["package"]
            self.assertEqual(package["version"], {"workspace": True})
            self.assertEqual(versions[package["name"]], expected)

    def release_fixture(self, pages_install_from="1.2.3", everything_from=None):
        root = self.suite_checkout()
        # The pages' install commands name the release whose install.sh, or install-everything.sh, they check.
        download = '  curl -fsSLo "$f" https://github.com/ferdousbhai/icloud-for-omarchy/releases/download'
        (root / "README.md").write_text(
            f"{download}/v{pages_install_from}/install.sh &&\n"
            f"{download}/v{everything_from or pages_install_from}/install-everything.sh &&\n"
        )
        self.copy_scripts(root, "release", "collect-packages", "make-installers")
        (root / "bin/check").write_text('#!/bin/bash\necho "bin/check $*" >>"$LOG"\n')
        (root / "bin/check").chmod(0o755)
        (root / "install.sh").write_text("#!/bin/bash\nSIGNING_KEY_FINGERPRINT=test-key\nDEFAULT_PACKAGES=(icloud-notes)\n")
        (root / "install-everything.sh").write_text("#!/bin/bash\n# every app\n")
        subprocess.run(["git", "add", "."], cwd=root, check=True)
        subprocess.run(["git", "commit", "-qm", "Release scripts"], cwd=root, check=True)
        self.stub("git", 'if [[ $1 == push ]]; then echo "git $*" >>"$LOG"; else exec /usr/bin/git "$@"; fi')
        self.stub("cargo", 'echo "cargo $*" >>"$LOG"')
        self.stub("vercmp", "echo 1")
        self.stub("gpg", r'''
            echo "gpg $*" >>"$LOG"
            while (($#)); do
                if [[ $1 == --output ]]; then touch "$2"; fi
                shift
            done
        ''')
        self.stub("repo-add", r'''
            for name in "${3%.db.tar.gz}".{db,files}.tar.gz; do touch "$name" "$name.sig"; done
        ''')
        self.stub("gh", r'''
            echo "gh $*" >>"$LOG"
            case "$1 $2" in
                "run list") if [[ " $* " == *" --workflow check.yml "* ]]; then echo 41; else echo 42; fi ;;
                "run watch")
                    [[ -z ${WATCH_EXIT:-} ]] || exit "$WATCH_EXIT"
                    if [[ $3 == 41 ]]; then exit "${CHECK_EXIT:-0}"; else exit "${CI_EXIT:-0}"; fi
                    ;;
                "run view")
                    if [[ " $* " != *" status,conclusion "* ]]; then echo true; exit; fi
                    # How a run ended: unanswered SILENT times first, as under GitHub's request limit.
                    asked=$(cat "$LOG.asked" 2>/dev/null || echo 0)
                    echo $((asked + 1)) >"$LOG.asked"
                    ((asked >= ${SILENT:-0})) || { echo "HTTP 403: API rate limit exceeded" >&2; exit 1; }
                    failed=${CI_EXIT:-0}
                    [[ $3 != 41 ]] || failed=${CHECK_EXIT:-0}
                    if ((failed)); then echo "completed failure"; else echo "completed success"; fi
                    ;;
                "release upload")
                    tried=$(cat "$LOG.tried" 2>/dev/null || echo 0)
                    echo $((tried + 1)) >"$LOG.tried"
                    ((tried >= ${DROPPED:-0})) || { echo "HTTP 408: Upload body timed out" >&2; exit 1; }
                    ;;
                "run download")
                    while [[ $1 != --dir ]]; do shift; done
                    python3 "$FIXTURES" "$2"
                    ;;
            esac
        ''')
        fixture = self.work / "artifacts.py"
        fixture.write_text('''import io, os, pathlib, subprocess, sys, tarfile
root = pathlib.Path(sys.argv[1])
commit = subprocess.check_output(["/usr/bin/git", "rev-parse", "HEAD"], text=True)
for arch in ("x86_64", "aarch64"):
    folder = root / f"icloud-{arch}"
    folder.mkdir(parents=True)
    (folder / "source-commit.txt").write_text(commit)
    for pkg in ''' + repr(PACKAGES) + ''':
        version = os.environ.get("ARTIFACT_VERSION", "1.2.3-1")
        data = f"pkgname = {pkg}\\npkgver = {version}\\narch = {arch}\\n".encode()
        with tarfile.open(folder / f"{pkg}-{version}-{arch}.pkg.tar.zst", "w") as archive:
            info = tarfile.TarInfo(".PKGINFO")
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
''')
        self.env.update(LOG=str(self.work / "release.log"), FIXTURES=str(fixture), ICLOUD_RELEASE_RETRY_SECONDS="0")
        cache = root / "dist/cargo-aarch64/keep"
        cache.parent.mkdir(parents=True)
        cache.touch()
        # The real repository also ignores build output.
        (root / ".gitignore").write_text("/dist\n")
        subprocess.run(["/usr/bin/git", "add", ".gitignore"], cwd=root, check=True)
        subprocess.run(["/usr/bin/git", "commit", "-qm", "Ignore output"], cwd=root, check=True)
        return root

    def test_release_publishes_one_tag_and_complete_suite_without_local_install(self):
        root = self.release_fixture()
        result = subprocess.run([str(root / "bin/release"), "1.2.3"], env=self.env, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        log = Path(self.env["LOG"]).read_text()
        self.assertIn("git push -q origin v1.2.3", log)
        self.assertIn("gh workflow run packages.yml", log)
        # Before the version changes, what is not on main yet; before signing, the tag's own full run of Check.
        self.assertLess(log.index("bin/check --changed\n"), log.index("cargo update"))
        commit = subprocess.check_output(["/usr/bin/git", "rev-parse", "v1.2.3^{commit}"], cwd=root, text=True).strip()
        self.assertIn(f"gh run list --repo ferdousbhai/icloud-for-omarchy --workflow check.yml --event push --branch v1.2.3 --commit {commit} ", log)
        self.assertLess(log.index("gh run watch 41 "), log.index("--detach-sign"))
        self.assertRegex(log, r'gh run view 41 .*\.headBranch == "v1\.2\.3" and \.event == "push" .*\.conclusion == "success" and \.workflowName == "Check"')
        self.assertEqual(log.count("--detach-sign"), 2 * len(PACKAGES))
        self.assertIn("gh release create v1.2.3", log)
        # Both installers the pages pin are release files, as this commit has them.
        for installer in ("install.sh", "install-everything.sh"):
            self.assertEqual((root / "dist/release" / installer).read_bytes(), (root / installer).read_bytes())
        self.assertNotIn("verify-release", log)
        self.assertNotIn("cargo publish", log)
        self.assertTrue((root / "dist/cargo-aarch64/keep").exists())
        self.assertEqual(tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"]["version"], "1.2.3")

    def test_release_refuses_pages_that_install_another_release_s_installer(self):
        # v1.2.2 published another install.sh than the one this release would carry.
        root = self.release_fixture(pages_install_from="1.2.2")
        subprocess.run(["/usr/bin/git", "tag", "v1.2.2", "HEAD~2"], cwd=root, check=True)
        before = subprocess.check_output(["/usr/bin/git", "rev-parse", "HEAD"], cwd=root, text=True)
        result = subprocess.run([str(root / "bin/release"), "1.2.3"], env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("The pages install from v1.2.2, whose install.sh is not this release's", result.stderr)
        self.assertEqual(subprocess.check_output(["/usr/bin/git", "rev-parse", "HEAD"], cwd=root, text=True), before)
        self.assertEqual(subprocess.run(["/usr/bin/git", "rev-parse", "-q", "--verify", "refs/tags/v1.2.3"], cwd=root, capture_output=True).returncode, 1)
        self.assertFalse(Path(self.env["LOG"]).exists())

    def test_release_accepts_pages_that_install_an_earlier_release_with_this_installer(self):
        root = self.release_fixture(pages_install_from="1.2.2")
        subprocess.run(["/usr/bin/git", "tag", "v1.2.2"], cwd=root, check=True)
        result = subprocess.run([str(root / "bin/release"), "1.2.3"], env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("gh release create v1.2.3", Path(self.env["LOG"]).read_text())

    def test_release_refuses_pages_that_take_install_everything_from_another_release(self):
        # The pages name this release for install.sh, and v1.2.2 for an install-everything.sh that has changed since.
        root = self.release_fixture(everything_from="1.2.2")
        subprocess.run(["/usr/bin/git", "tag", "v1.2.2"], cwd=root, check=True)
        (root / "install-everything.sh").write_text("#!/bin/bash\n# every app, re-pinned\n")
        subprocess.run(["/usr/bin/git", "commit", "-qam", "Re-pin"], cwd=root, check=True)
        result = subprocess.run([str(root / "bin/release"), "1.2.3"], env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("The pages install from v1.2.2, whose install-everything.sh is not this release's", result.stderr)
        self.assertFalse(Path(self.env["LOG"]).exists())

    def test_release_refuses_pages_with_no_checked_install_command(self):
        root = self.release_fixture()
        (root / "README.md").write_text("curl -fsSL https://example.invalid/install.sh | sudo bash\n")
        subprocess.run(["/usr/bin/git", "commit", "-qam", "Piped"], cwd=root, check=True)
        result = subprocess.run([str(root / "bin/release"), "1.2.3"], env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("The pages install from vnone", result.stderr)

    def test_release_refuses_wrong_version_before_signing_or_publishing(self):
        root = self.release_fixture()
        result = subprocess.run([str(root / "bin/release"), "1.2.3"], env=dict(self.env, ARTIFACT_VERSION="1.2.4-1"), capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        log = Path(self.env["LOG"]).read_text()
        self.assertNotIn("--detach-sign", log)
        self.assertNotIn("gh release create", log)

    def test_release_withdraws_its_tag_and_commit_when_native_ci_fails(self):
        root = self.release_fixture()
        before = subprocess.check_output(["/usr/bin/git", "rev-parse", "HEAD"], cwd=root, text=True)
        result = subprocess.run([str(root / "bin/release"), "1.2.3"], env=dict(self.env, CI_EXIT="1"), capture_output=True, text=True)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("Withdrawing v1.2.3", result.stderr)
        log = Path(self.env["LOG"]).read_text()
        self.assertIn("git push -q origin :refs/tags/v1.2.3", log)
        self.assertNotIn("--detach-sign", log)
        self.assertNotIn("gh release create", log)
        tags = subprocess.check_output(["/usr/bin/git", "tag", "-l", "v1.2.3"], cwd=root, text=True)
        self.assertEqual(tags, "")
        self.assertEqual(subprocess.check_output(["/usr/bin/git", "rev-parse", "HEAD"], cwd=root, text=True), before)
        self.assertEqual(subprocess.check_output(["/usr/bin/git", "status", "--porcelain"], cwd=root, text=True), "")

    def test_release_waits_when_github_does_not_answer_and_publishes_once_it_does(self):
        # GitHub's request limit, used up: watching fails and so do the first questions about the build. The build
        # itself passed, so nothing is withdrawn.
        root = self.release_fixture()
        result = subprocess.run([str(root / "bin/release"), "1.2.3"], env=dict(self.env, WATCH_EXIT="1", SILENT="3"),
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("GitHub did not say how run 42 stands", result.stderr)
        self.assertNotIn("Withdrawing", result.stderr)
        log = Path(self.env["LOG"]).read_text()
        self.assertNotIn(":refs/tags/v1.2.3", log)
        self.assertIn("gh release create v1.2.3", log)

    def test_release_uploads_again_after_a_dropped_connection(self):
        root = self.release_fixture()
        result = subprocess.run([str(root / "bin/release"), "1.2.3"], env=dict(self.env, DROPPED="2"), capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        log = Path(self.env["LOG"]).read_text()
        self.assertEqual(log.count("gh release upload v1.2.3"), len(list((root / "dist/release").iterdir())) + 2)
        self.assertLess(log.rindex("gh release upload"), log.index("gh release edit v1.2.3 --repo ferdousbhai/icloud-for-omarchy --draft=false"))
        self.assertNotIn(":refs/tags/v1.2.3", log)

    def test_release_takes_its_draft_back_when_the_upload_never_gets_through(self):
        root = self.release_fixture()
        result = subprocess.run([str(root / "bin/release"), "1.2.3"], env=dict(self.env, DROPPED="100"), capture_output=True, text=True)
        self.assertEqual(result.returncode, 1, result.stderr)
        log = Path(self.env["LOG"]).read_text()
        self.assertNotIn("gh release edit", log)
        self.assertIn("gh release delete v1.2.3", log)
        self.assertIn("git push -q origin :refs/tags/v1.2.3", log)

    def test_release_withdraws_a_tag_whose_build_github_never_answers_about(self):
        root = self.release_fixture()
        before = subprocess.check_output(["/usr/bin/git", "rev-parse", "HEAD"], cwd=root, text=True)
        result = subprocess.run([str(root / "bin/release"), "1.2.3"], env=dict(self.env, WATCH_EXIT="1", SILENT="100000"),
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("GitHub never said how run 42 ended", result.stderr)
        log = Path(self.env["LOG"]).read_text()
        self.assertIn("git push -q origin :refs/tags/v1.2.3", log)
        self.assertNotIn("--detach-sign", log)
        self.assertNotIn("gh release create", log)
        self.assertEqual(subprocess.check_output(["/usr/bin/git", "rev-parse", "HEAD"], cwd=root, text=True), before)

    def test_release_withdraws_its_tag_and_commit_when_the_tag_s_full_check_fails(self):
        root = self.release_fixture()
        before = subprocess.check_output(["/usr/bin/git", "rev-parse", "HEAD"], cwd=root, text=True)
        result = subprocess.run([str(root / "bin/release"), "1.2.3"], env=dict(self.env, CHECK_EXIT="1"), capture_output=True, text=True)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("The full check of v1.2.3 failed", result.stderr)
        self.assertIn("Withdrawing v1.2.3", result.stderr)
        log = Path(self.env["LOG"]).read_text()
        self.assertIn("git push -q origin :refs/tags/v1.2.3", log)
        self.assertNotIn("--detach-sign", log)
        self.assertNotIn("gh release create", log)
        self.assertEqual(subprocess.check_output(["/usr/bin/git", "tag", "-l", "v1.2.3"], cwd=root, text=True), "")
        self.assertEqual(subprocess.check_output(["/usr/bin/git", "rev-parse", "HEAD"], cwd=root, text=True), before)

    def test_native_build_shares_target_and_preserves_provenance(self):
        log = self.work / "build.log"
        self.stub("uname", "echo x86_64")
        self.stub("cargo", "exit 0")
        self.stub("rustc", "exit 0")
        self.stub("makepkg", 'printf "%s %s %s %s %s\\n" "$PWD" "$CARGO_TARGET_DIR" "$CARGO_BUILD_JOBS" "$CARGO_PROFILE_DEV_DEBUG" "$CARGO_INCREMENTAL" >>"$LOG"')
        output = self.work / "packages"
        cache = self.work / "compiler-cache"
        result = subprocess.run(
            [str(ROOT / "bin/build-packages"), "x86_64", str(output)],
            env=dict(self.env, LOG=str(log), CARGO_BUILD_JOBS="3", ICLOUD_CARGO_TARGET_DIR=str(cache)), capture_output=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = [line.split() for line in log.read_text().splitlines()]
        self.assertEqual(len(calls), 1)
        self.assertEqual(Path(calls[0][1]).resolve(), cache.resolve())
        self.assertTrue(cache.is_dir())
        self.assertEqual({call[2] for call in calls}, {"3"})
        self.assertEqual({tuple(call[3:]) for call in calls}, {("0", "0")})
        commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True)
        self.assertEqual((output / "source-commit.txt").read_text(), commit)

    def test_native_build_rejects_other_architecture(self):
        self.stub("uname", "echo x86_64")
        self.stub("makepkg", "exit 99")
        result = subprocess.run(
            [str(ROOT / "bin/build-packages"), "aarch64", str(self.work / "packages")],
            env=self.env, capture_output=True,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"requested architecture", result.stderr)
        self.assertFalse((self.work / "packages").exists())

    def test_native_build_can_clone_a_checkout_owned_by_another_uid(self):
        self.need_namespace()
        root = self.suite_checkout()
        self.copy_scripts(root, "build-packages")
        self.stub("uname", "echo x86_64")
        self.stub("cargo", "exit 0")
        self.stub("rustc", "exit 0")
        self.stub("makepkg", "exit 0")
        # A real chroot's builder reads the checkout as a different UID.
        # Restore ownership before leaving the namespace for normal cleanup.
        result = subprocess.run([
            *NAMESPACE, "bash", "-euc", r'''
                chmod 755 "$1"
                mkdir "$2" "$1/tmp"
                trap 'chown -R 0:0 "$2" "$1/tmp"' EXIT
                chown 1000:1000 "$2" "$1/tmp"
                TMPDIR="$1/tmp" setpriv --reuid 1000 --regid 1000 --clear-groups "$3" x86_64 "$2"
            ''', "ownership-test", str(self.work), str(self.work / "output"), str(root / "bin/build-packages"),
        ], env=self.env, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.work / "output/source-commit.txt").is_file())

    def test_arch_root_hides_host_runtime_and_preserves_dns(self):
        self.need_namespace()
        root = self.suite_checkout()
        self.copy_scripts(root, "arch-run")
        archive = self.work / "bootstrap.tar"
        with tarfile.open(archive, "w") as tar:
            for name in ("root.x86_64", "root.x86_64/etc", "root.x86_64/etc/pacman.d"):
                info = tarfile.TarInfo(name)
                info.type = tarfile.DIRTYPE
                info.mode = 0o755
                tar.addfile(info)
        resolver = self.work / "resolver"
        resolver.write_bytes(Path("/etc/resolv.conf").read_bytes())
        runtime = os.stat("/run")
        self.stub("uname", "echo x86_64")
        self.stub("curl", 'cp "$BOOTSTRAP" "${@: -1}"')
        self.stub("arch-chroot", r'''
            set -e
            [[ $1 != -* ]]
            [[ -z $(ls -A /run) ]]
            cmp "$1/etc/resolv.conf" "$RESOLVER"
            [[ ,$(findmnt -no OPTIONS "$1/source"), == *,ro,* ]]
            echo isolated >>"$LOG"
            shift
            if [[ $1 == unshare ]]; then
                # Model arch-chroot's PID namespace with its inherited /proc.
                # The command must give it a matching proc mount before use.
                [[ $2 == --mount && $3 == --mount-proc ]]
                namespace=("${@:1:3}")
                shift 3
                environment=()
                while [[ $1 != bash ]]; do environment+=("$1"); shift; done
                unshare --pid --fork "${namespace[@]}" "${environment[@]}" bash -euc '
                    [[ $$ == 1 ]]
                    [[ $(cat /proc/1/comm) == bash ]]
                    [[ -z ${SUDO_USER+x}${SUDO_UID+x}${SUDO_GID+x} ]]
                    [[ $USER == root && $HOME == /root ]]
                    echo proc-matches >>"$LOG"
                '
            fi
        ''')
        result = subprocess.run(
            [*NAMESPACE, str(root / "bin/arch-run"), "true"],
            env=dict(self.env, BOOTSTRAP=str(archive), RESOLVER=str(resolver), LOG=str(self.work / "chroot.log"),
                     SUDO_USER="ubuntu-runner", SUDO_UID="1001", SUDO_GID="1001"), capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.work / "chroot.log").read_text().splitlines(), ["isolated", "isolated", "proc-matches"])
        self.assertEqual((runtime.st_dev, runtime.st_ino), (os.stat("/run").st_dev, os.stat("/run").st_ino))

    def test_recipes_share_flags_and_package_selected_target(self):
        flags = set()
        for target in ("", str(self.work / "shared-target")):
            for pkg in PACKAGES:
                with self.subTest(target=target, package=pkg):
                    source = self.work / pkg
                    source.mkdir(exist_ok=True)
                    (source / "icloud-for-omarchy").symlink_to(ROOT, target_is_directory=True)
                    result = subprocess.run([
                        "bash", "-euc", r'''
                        source "$1"
                        pkgname="$5"
                        startdir="$2"
                        srcdir="$3"
                        pkgdir="$3/staging"
                        export CARGO_TARGET_DIR="$4"
                        _cargo_env
                        first=$RUSTFLAGS
                        _cargo_env
                        [[ $RUSTFLAGS == "$first" ]]
                        printf '%s\n' "$RUSTFLAGS"
                        install() {
                          if [[ $1 == -Dm755 ]]; then
                            [[ $2 == "$CARGO_TARGET_DIR"/release/* ]]
                            printf '%s\n' "$2"
                          fi
                        }
                        ln() { :; }
                        _check_links() { :; }
                        "package_$pkgname"
                        ''', "test", str(ROOT / "packaging/PKGBUILD"),
                        str(ROOT / "packaging"), str(source), target, pkg,
                    ], env=dict(self.env, RUSTFLAGS=""), capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    (source / "icloud-for-omarchy").unlink()
                    lines = result.stdout.splitlines()
                    flags.add(lines[0])
                    # Every package installs a release binary but icloud-drive, whose sync is `icloud drive run`.
                    self.assertEqual(len(lines) > 1, pkg != "icloud-drive", lines)
        self.assertEqual(len(flags), 1, flags)

    def test_collect_valid_native_artifacts(self):
        self.populate()
        result = self.collect()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(list((self.work / "out").glob("*"))), 2 * len(PACKAGES))

    def test_wrong_source_never_copies_packages(self):
        self.populate()
        (self.work / "icloud-aarch64/source-commit.txt").write_text("b" * 40)
        self.assertNotEqual(self.collect().returncode, 0)
        self.assertFalse((self.work / "out").exists())

    def test_wrong_architecture_rejected(self):
        self.populate()
        self.package("aarch64", "icloud-notes", metadata_arch="x86_64")
        self.assertNotEqual(self.collect().returncode, 0)
        self.assertFalse((self.work / "out").exists())

    def test_missing_package_rejected(self):
        self.populate()
        next((self.work / "icloud-aarch64").glob("icloud-notes-*.zst")).unlink()
        self.assertNotEqual(self.collect().returncode, 0)

    def test_mismatched_versions_rejected(self):
        self.populate()
        next((self.work / "icloud-aarch64").glob("icloud-notes-*.zst")).unlink()
        self.package("aarch64", "icloud-notes", version="1.2.4-1")
        self.assertNotEqual(self.collect().returncode, 0)

    def installer(self, arch):
        home = self.work / "home"
        hooks = home / ".config/omarchy/hooks/pre-refresh-pacman.d"
        hooks.mkdir(parents=True)
        etc = self.work / "etc"
        (etc / "pacman.d").mkdir(parents=True)
        (etc / "pacman.d/icloud-for-omarchy.conf").write_text("old repository")
        (hooks / "icloud-for-omarchy").touch()
        source = (ROOT / "install.sh").read_text().replace("/etc/pacman", str(etc / "pacman"))
        # The existing config refers to the transplanted scratch path, too.
        (etc / "pacman.conf").write_text(f"[options]\nInclude = {etc}/pacman.d/icloud-for-omarchy.conf\n")
        script = self.work / "install.sh"
        script.write_text(source)
        self.stub("uname", f"echo {arch}")
        user = pwd.getpwuid(os.getuid()).pw_name
        self.stub("getent", f"echo {user}:x:{os.getuid()}:{os.getgid()}:{user}:{home}:/bin/bash")
        self.stub("sudo", 'exec "$@"')
        self.stub("pacman", 'echo "$*" >>"$LOG"')
        self.stub("omarchy-pkg-add", 'echo "$*" >>"$LOG"')
        # Asked for its agent skill at the end; the machine's own is never run.
        self.stub("icloud", "exit 0")
        self.stub("pacman-key", "exit 0")
        self.stub("curl", 'while (($#)); do if [[ $1 == -o ]]; then touch "$2"; fi; shift; done')
        self.stub("gpg", "echo pub:u:255:22:A89CA1A6A1E74251:1:; echo fpr:::::::::52130299581DAD685226900CA89CA1A6A1E74251:")
        self.env.update(LOG=str(self.work / "calls"), SUDO_USER=user)
        result = subprocess.run(["bash", str(script), "icloud-photos"], env=self.env, capture_output=True)
        return result, etc, hooks

    def test_arm_installer_migrates_repository(self):
        result, etc, hooks = self.installer("aarch64")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse((etc / "pacman.d/icloud-for-omarchy.conf").exists())
        self.assertFalse((hooks / "icloud-for-omarchy").exists())
        self.assertTrue((hooks / "icloud-for-omarchy-aarch64").exists())
        self.assertIn("[icloud-for-omarchy-aarch64]", (etc / "pacman.d/icloud-for-omarchy-aarch64.conf").read_text())

    def test_x86_installer_retains_repository(self):
        result, etc, hooks = self.installer("x86_64")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((etc / "pacman.d/icloud-for-omarchy.conf").exists())
        self.assertEqual((etc / "pacman.conf").read_text().count("Include ="), 1)

    def test_unsupported_architecture_changes_nothing(self):
        result, etc, _ = self.installer("riscv64")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual((etc / "pacman.d/icloud-for-omarchy.conf").read_text(), "old repository")
        self.assertFalse((self.work / "calls").exists())

    def verification_fixture(self):
        root = self.work / "repo"
        self.copy_scripts(root, "verify-release", "make-installers")
        (root / "packaging").mkdir()
        (root / "packaging/PKGBUILD").write_text((ROOT / "packaging/PKGBUILD").read_text())
        (root / "Cargo.toml").write_text((ROOT / "Cargo.toml").read_text())
        (root / "install.sh").write_text('#!/bin/bash\nDEFAULT_PACKAGES=(icloud-notes)\necho "$ICLOUD_RELEASES" >>"$LOG"\necho "ran $0" >>"$LOG"\n')
        subprocess.run([str(root / "bin/make-installers"), str(root / "assets")], check=True, capture_output=True)
        self.stub("curl", 'echo "$*" >>"$LOG"; name=${2##*/}; cp "$FIXTURE/assets/$name" "$4"')
        (root / "assets/install.sh").write_text((root / "install.sh").read_text())
        # Published too, and compared, but never run: it would install the other projects' apps.
        (root / "install-everything.sh").write_text('#!/bin/bash\necho "ran install-everything.sh" >>"$LOG"\n')
        (root / "assets/install-everything.sh").write_text((root / "install-everything.sh").read_text())
        self.stub("pacman", 'echo "$2 1.2.3-1"')
        self.env.update(LOG=str(self.work / "verify.log"), ICLOUD_ARCH_ROOT="1", FIXTURE=str(root))
        return root

    def test_verification_checks_exact_installer_bytes_and_every_package(self):
        root = self.verification_fixture()
        result = subprocess.run([str(root / "bin/verify-release"), "v1.2.3"], env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        log = Path(self.env["LOG"]).read_text()
        # install.sh, install-everything.sh and one installer per app (every package but icloud).
        self.assertEqual(log.count("-fsSL"), len(PACKAGES) + 1)
        self.assertIn("/releases/download/v1.2.3/install-everything.sh", log)
        self.assertNotIn("ran install-everything.sh", log)
        self.assertIn("https://github.com/ferdousbhai/icloud-for-omarchy/releases/download/v1.2.3/install-notes.sh", log)
        self.assertNotIn("/latest/", log)
        # What is run is the checkout's install.sh, once; the downloads are only compared with it.
        self.assertEqual([line for line in log.splitlines() if line.startswith("ran ")], ["ran install.sh"])
        self.assertEqual(result.stdout.count("Verified:"), len(PACKAGES))
        for pkg in PACKAGES:
            self.assertIn(f"Verified: {pkg} 1.2.3", result.stdout)

    def test_changed_published_installer_prevents_installation(self):
        root = self.verification_fixture()
        (root / "assets/install-notes.sh").write_text("changed installer")
        result = subprocess.run([str(root / "bin/verify-release"), "v1.2.3"], env=self.env, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("Verified:", result.stdout.decode())
        self.assertNotIn("\nhttps://", Path(self.env["LOG"]).read_text())
        self.assertNotIn("ran ", Path(self.env["LOG"]).read_text())

    def test_changed_published_install_everything_prevents_installation(self):
        root = self.verification_fixture()
        (root / "assets/install-everything.sh").write_text("changed installer")
        result = subprocess.run([str(root / "bin/verify-release"), "v1.2.3"], env=self.env, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("Verified:", result.stdout.decode())

    def test_suite_mismatch_on_both_architectures_rejected(self):
        self.populate()
        for arch in ("x86_64", "aarch64"):
            next((self.work / f"icloud-{arch}").glob("icloud-notes-*.zst")).unlink()
            self.package(arch, "icloud-notes", version="1.2.4-1")
        self.assertNotEqual(self.collect().returncode, 0)
        self.assertFalse((self.work / "out").exists())

    def test_release_version_must_match_collected_suite(self):
        self.populate()
        self.assertNotEqual(self.collect("9.9.9-1").returncode, 0)
        self.assertFalse((self.work / "out").exists())

    def test_verification_enters_disposable_root_before_installing(self):
        log = self.work / "sudo.log"
        self.stub("sudo", 'printf "%s\\n" "$@" >"$LOG"')
        env = dict(self.env, LOG=str(log))
        env.pop("ICLOUD_ARCH_ROOT", None)
        result = subprocess.run([str(ROOT / "bin/verify-release"), "v1.2.3"], env=env, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(log.read_text().splitlines(), [str(ROOT / "bin/arch-run"), "bin/verify-release", "v1.2.3"])


if __name__ == "__main__":
    unittest.main()
