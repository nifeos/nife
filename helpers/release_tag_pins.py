#!/usr/bin/env python3
"""Check that a release-tag pin locks the commit its tag names.

    python3 helpers/release_tag_pins.py check [--base REV]
    python3 helpers/release_tag_pins.py --selftest

Name: provisional, minted 2026-12-26 (UTC) by lane/5343-producer-release-moves-pin. A python helper
under `helpers/`, outside `script/names`' scope, so this paragraph is its provenance.

# WHY

§305 (git dependencies on `nifeos/*` and `partsfoundry/*` only) pins a crate of ours by its release
tag, and Dependabot moves the pin when the producer tags a release. Cargo builds the commit that
Cargo.lock records without asking whether the tag still names it, so a moved or rewritten tag would
build code the pin does not name. This asks, for each pin the branch moves, whether the tag still
names the locked commit.

# THE RULE

A pin is a `[[package]]` in a tracked `Cargo.lock` outside `vendor/` whose `source` is
`git+https://github.com/<nifeos or partsfoundry>/<repository>?tag=<tag>#<40 hex digits>`, where a
`.git` after the repository is allowed and percent escapes in the tag are decoded. Every other
source is skipped: `deny.toml` holds the organizations, and a `rev` pin rests on review (§305).

For every pin: the tag is `v<version>` or `<package>-v<version>`, where `<version>` is the package's
`version` in the lockfile.

A pin has moved when no lockfile at the base holds the same package, version and source. The base
is `--base`, or `git merge-base HEAD origin/main`. With neither, the check reads no tag from any
producer and prints that it could not compare.

For each moved pin, once per repository and tag, `git ls-remote <url> refs/tags/<tag>
refs/tags/<tag>^{}` is asked; the peeled `^{}` commit counts when there is one, as for an annotated
tag, and must equal the locked commit. A failed read or a missing tag refuses the pin.

# BUGS

- It does not read the consumer's stated `version` in `Cargo.toml`, which Dependabot leaves as it was
  and Cargo only requires to admit the tag's version, so a stale stated version passes.
- A crate that stays on `rev` after its first release is not reported.
"""
import io
import os
import re
import subprocess
import sys
import tempfile
import tomllib
import urllib.parse
from contextlib import redirect_stderr, redirect_stdout

# git+https://github.com/<org>/<repo>[.git]?tag=<tag>#<40 hex>
PIN = re.compile(
    r"^git\+https://github\.com/(nifeos|partsfoundry)/([A-Za-z0-9._-]+?)(?:\.git)?\?tag=([^#]+)#([0-9a-f]{40})$"
)
TIMEOUT = 60


def parse_lock(text, lockfile):
    """Every release-tag pin in one lockfile's text, as dicts."""
    pins = []
    for package in tomllib.loads(text).get("package", []):
        source = package.get("source", "")
        match = PIN.match(source)
        if not match:
            continue
        org, repo, raw_tag, commit = match.groups()
        pins.append({
            "lockfile": lockfile,
            "name": package["name"],
            "version": package.get("version", ""),
            "source": source,
            "org": org,
            "repo": repo,
            "tag": urllib.parse.unquote(raw_tag),
            "commit": commit,
        })
    return pins


def tracked_lockfiles(root="."):
    """Tracked Cargo.lock paths outside vendor/, as git ls-files gives them."""
    out = subprocess.run(
        ["git", "ls-files", "-z"], cwd=root, capture_output=True, check=True
    ).stdout.decode()
    paths = [p for p in out.split("\0") if p]
    return [p for p in paths if os.path.basename(p) == "Cargo.lock" and not p.startswith("vendor/")]


def working_pins(root="."):
    pins = []
    for path in tracked_lockfiles(root):
        with open(os.path.join(root, path), encoding="utf-8") as f:
            pins += parse_lock(f.read(), path)
    return pins


def base_packages(root, base):
    """(name, version, source) for every package in every base lockfile outside vendor/."""
    out = subprocess.run(
        ["git", "ls-tree", "-r", "--name-only", "-z", base],
        cwd=root, capture_output=True, check=True,
    ).stdout.decode()
    paths = [p for p in out.split("\0") if p and os.path.basename(p) == "Cargo.lock"
             and not p.startswith("vendor/")]
    triples = set()
    for path in paths:
        text = subprocess.run(
            ["git", "show", f"{base}:{path}"], cwd=root, capture_output=True, check=True
        ).stdout.decode()
        for package in tomllib.loads(text).get("package", []):
            if "version" in package and "source" in package:
                triples.add((package["name"], package["version"], package["source"]))
    return triples


def resolve_base(given, root="."):
    if given:
        return given
    result = subprocess.run(
        ["git", "merge-base", "HEAD", "origin/main"],
        cwd=root, capture_output=True, text=True,
    )
    if result.returncode == 0 and result.stdout.strip():
        return result.stdout.strip()
    return None


def url_of(pin):
    root = os.environ.get("RELEASE_TAG_PINS_ROOT", "https://github.com")
    return f"{root}/{pin['org']}/{pin['repo']}"


def read_tag(url, tag):
    """(commit, None) for the tag's target commit, or (None, reason) when it cannot be read."""
    env = dict(os.environ, GIT_TERMINAL_PROMPT="0")
    try:
        result = subprocess.run(
            ["git", "ls-remote", url, f"refs/tags/{tag}", f"refs/tags/{tag}^{{}}"],
            capture_output=True, text=True, env=env, timeout=TIMEOUT,
        )
    except subprocess.TimeoutExpired:
        return None, f"timed out reading {url} for tag {tag}"
    if result.returncode != 0:
        return None, f"cannot read {url} for tag {tag}"
    peeled = direct = None
    for line in result.stdout.splitlines():
        sha, _, ref = line.partition("\t")
        if ref == f"refs/tags/{tag}^{{}}":
            peeled = sha
        elif ref == f"refs/tags/{tag}":
            direct = sha
    commit = peeled or direct
    if not commit:
        return None, f"{url} has no tag {tag}"
    return commit, None


def check(root=".", base=None):
    """Run the check over the tree at `root`; returns the exit code."""
    pins = working_pins(root)
    resolved = resolve_base(base, root)
    if resolved is None:
        print("release_tag_pins: no origin/main to compare with; no tag was read from its repository")
        base_set = None
    else:
        base_set = base_packages(root, resolved)

    refusals = []
    held = []
    for pin in pins:
        wanted = (f"v{pin['version']}", f"{pin['name']}-v{pin['version']}")
        if pin["tag"] in wanted:
            held.append(pin)
        else:
            refusals.append((pin, f"the tag does not name version {pin['version']}"))

    moved = 0
    if base_set is not None:
        cache = {}
        for pin in pins:
            if (pin["name"], pin["version"], pin["source"]) in base_set:
                continue
            moved += 1
            if pin not in held:
                continue
            url = url_of(pin)
            key = (url, pin["tag"])
            if key not in cache:
                cache[key] = read_tag(url, pin["tag"])
            commit, reason = cache[key]
            if commit is None:
                refusals.append((pin, reason))
            elif commit != pin["commit"]:
                refusals.append((pin, f"locked commit {pin['commit']} is not tag {pin['tag']}'s commit {commit}"))

    for pin, reason in refusals:
        print(f"release_tag_pins: {pin['lockfile']}: {pin['name']} at {pin['tag']}: {reason}", file=sys.stderr)
    if refusals:
        return 1
    print(f"release_tag_pins: {len(pins)} pins hold their tag's version; {moved} moved, each at its tag's commit")
    return 0


def git(cwd, *args):
    subprocess.run(["git", *args], cwd=cwd, capture_output=True, check=True)


def lockfile(packages):
    lines = ["version = 4", ""]
    for name, version, source in packages:
        lines += [
            "[[package]]",
            f'name = "{name}"',
            f'version = "{version}"',
            f'source = "{source}"',
            "",
        ]
    return "\n".join(lines)


def tag_source(repo, tag, commit, org="partsfoundry"):
    return f"git+https://github.com/{org}/{repo}?tag={tag}#{commit}"


def rev_source(repo, commit, org="partsfoundry"):
    return f"git+https://github.com/{org}/{repo}?rev={commit}#{commit}"


def selftest():
    for name in [n for n in os.environ if n.startswith("GIT_")]:
        del os.environ[name]
    os.environ["GIT_CONFIG_GLOBAL"] = os.devnull
    os.environ["GIT_CONFIG_NOSYSTEM"] = "1"
    with tempfile.TemporaryDirectory(prefix="release_tag_pins.") as tmp:
        remotes = os.path.join(tmp, "remotes")
        os.makedirs(remotes)
        old_root = os.environ.get("RELEASE_TAG_PINS_ROOT")
        os.environ["RELEASE_TAG_PINS_ROOT"] = remotes

        def producer(name, org="partsfoundry"):
            path = os.path.join(remotes, org, name)
            os.makedirs(path)
            git(path, "init", "-q")
            git(path, "config", "user.email", "selftest@example.org")
            git(path, "config", "user.name", "selftest")
            with open(os.path.join(path, "src.txt"), "w") as f:
                f.write("one\n")
            git(path, "add", "src.txt")
            git(path, "commit", "-q", "-m", "one")
            return path, subprocess.run(
                ["git", "rev-parse", "HEAD"], cwd=path, capture_output=True, text=True, check=True
            ).stdout.strip()

        def consumer(name, lock_with_base, lock_new=None):
            path = os.path.join(tmp, name)
            os.makedirs(path)
            git(path, "init", "-q")
            git(path, "config", "user.email", "selftest@example.org")
            git(path, "config", "user.name", "selftest")
            with open(os.path.join(path, "Cargo.lock"), "w") as f:
                f.write(lock_with_base)
            git(path, "add", "Cargo.lock")
            git(path, "commit", "-q", "-m", "base")
            base = subprocess.run(
                ["git", "rev-parse", "HEAD"], cwd=path, capture_output=True, text=True, check=True
            ).stdout.strip()
            if lock_new is not None:
                with open(os.path.join(path, "Cargo.lock"), "w") as f:
                    f.write(lock_new)
                git(path, "add", "Cargo.lock")
                git(path, "commit", "-q", "-m", "new")
            return path, base

        def run(root, base):
            out, err = io.StringIO(), io.StringIO()
            with redirect_stdout(out), redirect_stderr(err):
                code = check(root=root, base=base)
            return code, out.getvalue(), err.getvalue()

        passed = 0

        # 1. A moved pin at its tag's commit passes.
        repo, sha = producer("widget")
        git(repo, "tag", "v1.0.0")
        root, base = consumer(
            "moved",
            lockfile([("other", "0.1.0", rev_source("other", "0" * 40))]),
            lockfile([("widget", "1.0.0", tag_source("widget", "v1.0.0", sha))]),
        )
        code, out, err = run(root, base)
        assert code == 0, (code, out, err)
        assert "1 pins hold their tag's version; 1 moved" in out, out
        passed += 1

        # 2. The same with an annotated tag passes.
        repo, sha = producer("annotated")
        git(repo, "tag", "-a", "v2.0.0", "-m", "release")
        root, base = consumer(
            "annotated",
            lockfile([("other", "0.1.0", rev_source("other", "0" * 40))]),
            lockfile([("annotated", "2.0.0", tag_source("annotated", "v2.0.0", sha))]),
        )
        code, out, err = run(root, base)
        assert code == 0, (code, out, err)
        passed += 1

        # 3. A locked commit that is not the tag's fails.
        repo, sha = producer("wrongcommit")
        git(repo, "tag", "v3.0.0")
        wrong = ("0" if sha[0] != "0" else "1") + sha[1:]
        root, base = consumer(
            "wrongcommit",
            lockfile([]),
            lockfile([("wrongcommit", "3.0.0", tag_source("wrongcommit", "v3.0.0", wrong))]),
        )
        code, out, err = run(root, base)
        assert code == 1, (code, out, err)
        assert "wrongcommit" in err and "v3.0.0" in err, err
        passed += 1

        # 4. A tag the producer does not have fails.
        repo, sha = producer("notag")
        root, base = consumer(
            "notag",
            lockfile([]),
            lockfile([("notag", "4.0.0", tag_source("notag", "v4.0.0", sha))]),
        )
        code, out, err = run(root, base)
        assert code == 1, (code, out, err)
        assert "notag" in err and "v4.0.0" in err, err
        passed += 1

        # 5. A producer that cannot be read fails.
        sha = "a" * 40
        os.environ["RELEASE_TAG_PINS_ROOT"] = os.path.join(tmp, "missing")
        root, base = consumer(
            "unreadable",
            lockfile([]),
            lockfile([("absent", "5.0.0", tag_source("absent", "v5.0.0", sha))]),
        )
        code, out, err = run(root, base)
        assert code == 1, (code, out, err)
        assert "v5.0.0" in err and "missing" in err, err
        os.environ["RELEASE_TAG_PINS_ROOT"] = remotes
        passed += 1

        # 6. A locked version other than the tag's fails, moved or not.
        repo, sha = producer("versioned")
        git(repo, "tag", "v6.0.0")
        lock = lockfile([("versioned", "6.1.0", tag_source("versioned", "v6.0.0", sha))])
        moved_root, moved_base = consumer(
            "versioned-moved",
            lockfile([]),
            lock,
        )
        code, out, err = run(moved_root, moved_base)
        assert code == 1, (code, out, err)
        assert "6.1.0" in err, err
        still_root, still_base = consumer("versioned-still", lock)
        code, out, err = run(still_root, still_base)
        assert code == 1, (code, out, err)
        assert "6.1.0" in err, err
        passed += 1

        # 7. An unmoved pin whose producer cannot be read passes.
        repo, sha = producer("unmoved")
        git(repo, "tag", "v7.0.0")
        lock = lockfile([("unmoved", "7.0.0", tag_source("unmoved", "v7.0.0", sha))])
        root, base = consumer("unmoved", lock)
        os.environ["RELEASE_TAG_PINS_ROOT"] = os.path.join(tmp, "missing")
        code, out, err = run(root, base)
        assert code == 0, (code, out, err)
        assert "0 moved" in out, out
        os.environ["RELEASE_TAG_PINS_ROOT"] = remotes
        passed += 1

        # 8. A rev source and a lockfile under vendor/ are skipped.
        root, base = consumer(
            "skipped",
            lockfile([]),
            lockfile([("widget", "1.0.0", rev_source("widget", sha))]),
        )
        os.makedirs(os.path.join(root, "vendor", "other"))
        with open(os.path.join(root, "vendor", "other", "Cargo.lock"), "w") as f:
            f.write(lockfile([("vendorcrate", "9.9.9", tag_source("vendorcrate", "v1.0.0", "b" * 40))]))
        git(root, "add", "vendor/other/Cargo.lock")
        git(root, "commit", "-q", "-m", "vendored")
        code, out, err = run(root, base)
        assert code == 0, (code, out, err)
        assert "0 pins" in out, out
        passed += 1

        # 9. With no base, the message prints and the producer is not read.
        repo, sha = producer("nobase")
        git(repo, "tag", "v8.0.0")
        lock = lockfile([("nobase", "8.0.0", tag_source("nobase", "v8.0.0", sha))])
        root, _base = consumer("nobase", lock)
        os.environ["RELEASE_TAG_PINS_ROOT"] = os.path.join(tmp, "missing")
        code, out, err = run(root, None)
        assert code == 0, (code, out, err)
        assert "no origin/main to compare with; no tag was read from its repository" in out, out
        os.environ["RELEASE_TAG_PINS_ROOT"] = remotes
        passed += 1

        # 10. A .git suffix is parsed, not skipped: a wrong commit still fails.
        repo, sha = producer("dotgit")
        git(repo, "tag", "v9.0.0")
        wrong = ("0" if sha[0] != "0" else "1") + sha[1:]
        root, base = consumer(
            "dotgit",
            lockfile([]),
            lockfile([("dotgit", "9.0.0", tag_source("dotgit.git", "v9.0.0", wrong))]),
        )
        code, out, err = run(root, base)
        assert code == 1, (code, out, err)
        assert "dotgit" in err and "is not tag" in err, err
        passed += 1

        # 11. A percent-encoded tag decodes and passes at the producer's tag.
        repo, sha = producer("percent")
        git(repo, "tag", "v3.1.0+build")
        root, base = consumer(
            "percent",
            lockfile([]),
            lockfile([("percent", "3.1.0+build", tag_source("percent", "v3.1.0%2Bbuild", sha))]),
        )
        code, out, err = run(root, base)
        assert code == 0, (code, out, err)
        assert "1 moved" in out, out
        passed += 1

        # 12. A <package>-v<version> tag is accepted.
        repo, sha = producer("prefixed")
        git(repo, "tag", "prefixed-v2.0.0")
        root, base = consumer(
            "prefixed",
            lockfile([]),
            lockfile([("prefixed", "2.0.0", tag_source("prefixed", "prefixed-v2.0.0", sha))]),
        )
        code, out, err = run(root, base)
        assert code == 0, (code, out, err)
        assert "1 moved" in out, out
        passed += 1

        if old_root is None:
            os.environ.pop("RELEASE_TAG_PINS_ROOT", None)
        else:
            os.environ["RELEASE_TAG_PINS_ROOT"] = old_root
        print(f"release_tag_pins selftest: {passed} cases pass")
        return 0


def main(argv):
    if argv == ["--selftest"]:
        return selftest()
    if argv and argv[0] == "check":
        base = None
        rest = argv[1:]
        while rest:
            flag = rest.pop(0)
            if flag == "--base" and rest:
                base = rest.pop(0)
            else:
                break
        else:
            return check(".", base)
    print(__doc__.split("# WHY")[0], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
