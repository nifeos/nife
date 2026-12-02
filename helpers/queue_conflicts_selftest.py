"""Selftest for helpers/queue_conflicts.py. No network: the origin is a local bare repository.

Run `python3 helpers/queue_conflicts.py --selftest`; script/lint-fleet runs it.

The fixture is a repository with `main` and several branches off its first commit. Queue entries
are given as the GraphQL response `mergeQueue.entries.nodes` would hold, in a JSON file.

**Falsification.** `test_falsified` replaces the module's `merge_tree` with a no-op that reports
no conflicts and requires the conflict case to FAIL under it. A selftest that still passes with
the merge removed checks nothing, which is the failure the first draft of this file would have
had if it only asserted exit codes of fixtures chosen not to conflict.
"""

import atexit
import contextlib
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile

ENV = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
ENV.update(GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1", GIT_AUTHOR_NAME="t",
           GIT_AUTHOR_EMAIL="t@example.invalid", GIT_COMMITTER_NAME="t",
           GIT_COMMITTER_EMAIL="t@example.invalid")


def sh(cwd, *args):
    return subprocess.run(args, cwd=cwd, env=ENV, check=True, capture_output=True,
                          text=True).stdout.strip()


class Fixture:
    def __init__(self):
        self.root = tempfile.mkdtemp(prefix="queue-conflicts-selftest.")
        self.origin = os.path.join(self.root, "origin.git")
        self.work = os.path.join(self.root, "work")
        sh(self.root, "git", "init", "-q", "--bare", "-b", "main", self.origin)
        sh(self.root, "git", "-C", self.origin, "config", "uploadpack.allowAnySHA1InWant", "true")
        sh(self.root, "git", "init", "-q", "-b", "main", self.work)
        for name in "abc":
            self.write(name, f"{name}1\n{name}2\n{name}3\n")
        self.commit("base")
        self.base = sh(self.work, "git", "rev-parse", "HEAD")
        sh(self.work, "git", "remote", "add", "origin", self.origin)
        sh(self.work, "git", "push", "-q", "origin", "main")

    def write(self, name, text):
        with open(os.path.join(self.work, name), "w") as fh:
            fh.write(text)

    def commit(self, msg):
        sh(self.work, "git", "add", "-A")
        sh(self.work, "git", "commit", "-q", "-m", msg)

    def branch(self, name, files):
        """A commit off the base that rewrites `files` ({name: text}); returns its sha."""
        sh(self.work, "git", "checkout", "-q", "-B", name, self.base)
        for fname, text in files.items():
            self.write(fname, text)
        self.commit(name)
        sha = sh(self.work, "git", "rev-parse", "HEAD")
        sh(self.work, "git", "push", "-q", "origin", f"{name}:refs/heads/{name}")
        return sha

    def advance_main(self, files):
        sh(self.work, "git", "checkout", "-q", "main")
        for fname, text in files.items():
            self.write(fname, text)
        self.commit("main moves")
        sh(self.work, "git", "push", "-q", "origin", "main")

    def entries(self, *numbered):
        """Write the queue response: `numbered` is (number, sha) in queue order."""
        nodes = [{"position": i + 1, "state": "QUEUED",
                  "pullRequest": {"number": n, "headRefOid": sha}}
                 for i, (n, sha) in enumerate(numbered)]
        path = os.path.join(self.root, "queue.json")
        with open(path, "w") as fh:
            json.dump({"data": {"repository": {"mergeQueue": {"entries": {"nodes": nodes}}}}}, fh)
        return path

    def run(self, mod, pr, head, queue, *extra):
        out, err = io.StringIO(), io.StringIO()
        argv = ["check", "--pr", str(pr), "--head", head, "--entries-json", queue,
                "--remote", self.origin, "--repo-dir", os.path.join(self.work, ".git"), *extra]
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = mod.main(argv)
        return code, out.getvalue() + err.getvalue()

    def close(self):
        shutil.rmtree(self.root, ignore_errors=True)


LINES = "{n}1\nCHANGED {x}\n{n}3\n"


def edit(name, tag):
    return LINES.format(n=name, x=tag)


def test_conflict_with_entry_ahead(mod):
    fx = Fixture()
    try:
        ahead = fx.branch("ahead", {"a": edit("a", "ahead")})
        mine = fx.branch("mine", {"a": edit("a", "mine")})
        code, text = fx.run(mod, 2, mine, fx.entries((1, ahead)))
        assert code == 1, (code, text)
        assert "a" in text and "#1" in text, text
    finally:
        fx.close()


def test_clean_and_ordering(mod):
    fx = Fixture()
    try:
        ahead = fx.branch("ahead", {"a": edit("a", "ahead")})
        behind = fx.branch("behind", {"a": edit("a", "behind")})
        mine = fx.branch("mine", {"c": edit("c", "mine")})
        queue = fx.entries((1, ahead), (2, mine), (3, behind))
        code, text = fx.run(mod, 2, mine, queue)
        assert code == 0, (code, text)
        # An entry behind ours in the queue is not ahead of it: this one touches `a` as `ahead` does.
        mine_a = fx.branch("mine_a", {"a": edit("a", "mine")})
        queue = fx.entries((1, ahead), (2, mine_a), (3, behind))
        code, text = fx.run(mod, 2, mine_a, queue)
        assert code == 1 and "#1" in text and "#3" not in text, (code, text)
        # Not queued at all: everything in the queue is ahead.
        code, text = fx.run(mod, 9, mine_a, fx.entries((1, ahead)))
        assert code == 1, (code, text)
    finally:
        fx.close()


def test_conflict_with_main_alone(mod):
    fx = Fixture()
    try:
        mine = fx.branch("mine", {"b": edit("b", "mine")})
        fx.advance_main({"b": edit("b", "main")})
        code, text = fx.run(mod, 5, mine, fx.entries())
        assert code == 1 and "main" in text, (code, text)
    finally:
        fx.close()


def test_entry_that_conflicts_is_left_out(mod):
    fx = Fixture()
    try:
        first = fx.branch("first", {"a": edit("a", "first")})
        second = fx.branch("second", {"a": edit("a", "second"), "b": edit("b", "second")})
        mine = fx.branch("mine", {"b": edit("b", "mine")})
        code, text = fx.run(mod, 3, mine, fx.entries((1, first), (2, second)))
        # `second` conflicts with `first`, so the queue would drop it and `mine` would merge.
        assert code == 0 and "#2" in text and "already conflicts" in text, (code, text)
    finally:
        fx.close()


def test_advisory(mod):
    fx = Fixture()
    try:
        ahead = fx.branch("ahead", {"a": edit("a", "ahead")})
        mine = fx.branch("mine", {"a": edit("a", "mine")})
        code, text = fx.run(mod, 2, mine, fx.entries((1, ahead)), "--advisory")
        assert code == 0 and "CONFLICTS" in text, (code, text)
        clean = fx.branch("clean", {"c": edit("c", "clean")})
        code, text = fx.run(mod, 3, clean, fx.entries((1, ahead)), "--advisory")
        assert code == 0 and text == "", (code, text)
        code, text = fx.run(mod, 3, clean, os.path.join(fx.root, "missing.json"), "--advisory")
        assert code == 0 and text == "", (code, text)
        code, text = fx.run(mod, 3, clean, os.path.join(fx.root, "missing.json"))
        assert code == 2, (code, text)
    finally:
        fx.close()


def test_shared(mod):
    scopes = {"one": ["a.rs", "notes/names.md", "dir/"], "two": ["b.rs", "notes/names.md"],
              "three": ["dir/x.rs", "c.rs"]}
    found = mod.shared_paths(scopes)
    assert found == {"notes/names.md": ["one", "two"], "dir/x.rs": ["one", "three"]}, found
    assert mod.shared_paths({"one": ["a"], "two": ["b"]}) == {}
    work = tempfile.mkdtemp(prefix="queue-conflicts-scopes.")
    try:
        paths = []
        for lane, files in {"x": ["f", "g"], "y": ["g"]}.items():
            paths.append(os.path.join(work, lane))
            with open(paths[-1], "w") as fh:
                fh.write("# scope\n" + "\n".join(files) + "\n")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            assert mod.main(["shared", *paths]) == 1
        assert "g  (x, y)" in out.getvalue(), out.getvalue()
        with contextlib.redirect_stdout(io.StringIO()):
            assert mod.main(["shared", paths[0]]) == 0
    finally:
        shutil.rmtree(work, ignore_errors=True)


def test_falsified(mod):
    """With merge_tree replaced by a no-op that finds no conflict, the conflict test must fail."""
    real = mod.merge_tree
    mod.merge_tree = lambda gitdir, left, right: ("0" * 40, [])
    try:
        try:
            test_conflict_with_entry_ahead(mod)
        except AssertionError:
            return
        raise SystemExit("queue_conflicts selftest: passes with merge-tree replaced by a no-op")
    finally:
        mod.merge_tree = real


def test_repository_follows_the_checkout(mod):
    """No --repo: GH_REPO, else origin, names the repository; a fixed default read another repository's
    pull request of the same number (nifeos/record#297 as nife's merged #297) and the check stood down."""
    saved = os.environ.get("GH_REPO")
    real_run, real_gh = mod.subprocess.run, mod.gh_json

    def fake_run(origin):
        def run(cmd, **kw):
            if cmd[:3] == ["git", "remote", "get-url"]:
                return subprocess.CompletedProcess(cmd, 0 if origin else 2, (origin or "") + "\n", "")
            return real_run(cmd, **kw)
        return run
    try:
        os.environ["GH_REPO"] = "nifeos/record"
        assert mod.default_repo() == "nifeos/record"
        del os.environ["GH_REPO"]
        for url, want in [("git@github.com:nifeos/record.git", "nifeos/record"),
                          ("ssh://git@github.com/nifeos/record", "nifeos/record"),
                          ("https://github.com/nifeos/record.git", "nifeos/record"),
                          ("https://x@github.com/a/b/", "a/b"), ("/srv/git/x.git", None), (None, None)]:
            mod.subprocess.run = fake_run(url)
            assert mod.default_repo() == want, (url, mod.default_repo())
        # main() hands gh the repository it found, and refuses when it finds none.
        seen = []
        mod.gh_json = lambda a: (seen.append(a), {"number": 297, "headRefOid": "x", "state": "MERGED",
                                                   "isDraft": False})[1]
        mod.subprocess.run = fake_run("git@github.com:nifeos/record.git")
        with contextlib.redirect_stderr(io.StringIO()):
            assert mod.main(["check", "--pr", "297"]) == 2
        assert seen and seen[0][:4] == ["pr", "view", "-R", "nifeos/record"], seen
        seen.clear()
        with contextlib.redirect_stderr(io.StringIO()):
            mod.main(["check"])
        assert seen and seen[0][:3] == ["pr", "view", "--json"], seen  # no number: no -R
        os.environ["GH_REPO"] = "github.com/nifeos/nife"  # host-qualified: ignored, origin used
        assert mod.default_repo() == "nifeos/record"
        del os.environ["GH_REPO"]
        mod.subprocess.run = fake_run(None)
        with contextlib.redirect_stderr(io.StringIO()):
            assert mod.main(["check", "--advisory"]) == 0
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            assert mod.main(["check", "--pr", "297"]) == 2
        assert "could not tell which GitHub repository" in err.getvalue()
    finally:
        mod.subprocess.run, mod.gh_json = real_run, real_gh
        if saved is None:
            os.environ.pop("GH_REPO", None)
        else:
            os.environ["GH_REPO"] = saved


def test_repository_follows_remote_and_repo_dir(mod):
    """--remote and --repo-dir pick the URL default_repo reads, as cmd_check does for the objects (it reads the URL the same way);
    a remote that is itself a URL is parsed, and `repository` prints the answer helpers/arm.sh uses."""
    saved = os.environ.pop("GH_REPO", None)
    real_run = mod.subprocess.run
    urls = {("origin", None): "git@github.com:nifeos/nife.git",
            ("upstream", None): "https://github.com/partsfoundry/rsext4",
            ("origin", "/elsewhere/.git"): "ssh://git@github.com/nifeos/record.git"}
    calls = []

    def run(cmd, **kw):
        if cmd[0] == "git" and cmd[-3:-1] == ["remote", "get-url"]:
            calls.append(cmd)
            where = cmd[2] if cmd[1] == "-C" else None
            url = urls.get((cmd[-1], where))
            return subprocess.CompletedProcess(cmd, 0 if url else 2, (url or "") + "\n", "")
        return real_run(cmd, **kw)
    mod.subprocess.run = run
    try:
        assert mod.default_repo() == "nifeos/nife"
        assert mod.default_repo("upstream") == "partsfoundry/rsext4"
        assert mod.default_repo("origin", "/elsewhere/.git") == "nifeos/record"
        assert mod.default_repo("nowhere") is None
        d = os.path.dirname(os.path.abspath(__file__))
        assert mod.default_repo(d) == "nifeos/nife"  # a path that exists names heads, not the repository
        assert mod.default_repo("https://gitlab.com/a/b") is None and mod.default_repo("origin/main") is None
        urls[("mirror", None)] = d  # a named remote whose URL is a local path
        assert mod.default_repo("mirror") == "nifeos/nife"
        os.environ["GH_REPO"] = "x/y"
        assert mod.default_repo("https://github.com/a/b") == "a/b"  # an explicit URL beats the environment
        assert mod.default_repo() == "x/y"
        del os.environ["GH_REPO"]
        calls.clear()
        assert mod.default_repo("https://github.com/a/b.git") == "a/b" and not calls  # a URL needs no git
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            assert mod.main(["repository", "--remote", "upstream"]) == 0
        assert out.getvalue() == "partsfoundry/rsext4\n", out.getvalue()
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            assert mod.main(["repository", "--repo-dir", "/elsewhere/.git"]) == 0
        assert out.getvalue() == "nifeos/record\n"
        assert mod.main(["repository", "--remote", "nowhere"]) == 2
    finally:
        mod.subprocess.run = real_run
        if saved is not None:
            os.environ["GH_REPO"] = saved


def test_remote_url_forms(mod):
    for url, want in [("git@github.com:a/b.git", "a/b"), ("git@github.com:a/b", "a/b"),
                      ("ssh://git@github.com/a/b.git", "a/b"), ("https://github.com/a/b", "a/b"),
                      ("https://github.com/a/b.git/", "a/b"), ("https://tok@github.com/a/b.git", "a/b"),
                      ("http://github.com/a/b", "a/b"), ("git@github.com:a/b c", None), ("https://github.com/a/b?x", None), ("git@gitlab.com:a/b.git", None),
                      ("https://github.com/a", None), ("/srv/git/a.git", None), ("", None), (None, None)]:
        assert mod.parse_remote_url(url) == want, (url, mod.parse_remote_url(url))


def test_target_url_follows_the_named_repository(mod):
    """`--repo` naming another repository than the checkout's fetches from that repository's URL."""
    cases = (("git@github.com:nifeos/nife.git", "nifeos/basalt", "git@github.com:nifeos/basalt.git"),
             ("https://github.com/nifeos/nife.git", "partsfoundry/rsext4", "https://github.com/partsfoundry/rsext4.git"),
             ("https://tok@github.com/nifeos/nife/", "nifeos/basalt", "https://tok@github.com/nifeos/basalt/"),
             ("ssh://git@github.com/nifeos/nife", "nifeos/basalt", "ssh://git@github.com/nifeos/basalt"),
             ("git@github.com:nifeos/nife.git", "NifeOS/Nife", "git@github.com:nifeos/nife.git"),
             ("/srv/git/x.git", "nifeos/basalt", "/srv/git/x.git"))
    for url, repo, want in cases:
        assert mod.target_url(url, repo) == want, (url, repo, mod.target_url(url, repo))


def test_check_fetches_from_the_named_repository(mod):
    """cmd_check fetches the heads of `--repo` from that repository's URL, not the checkout's origin."""
    seen = []
    real_scratch, real_url = mod.scratch_repo, mod.remote_url
    mod.remote_url = lambda remote, repo_dir=None: "git@github.com:nifeos/nife.git"
    def fake_scratch(source, remote, main_ref, shas):
        seen.append(remote)
        raise RuntimeError("stop here")
    mod.scratch_repo = fake_scratch
    try:
        err = io.StringIO()
        with contextlib.redirect_stderr(err), contextlib.redirect_stdout(io.StringIO()):
            mod.main(["check", "--pr", "7", "--head", "a" * 40, "--repo", "nifeos/basalt",
                      "--entries-json", _empty_entries()])
    finally:
        mod.scratch_repo, mod.remote_url = real_scratch, real_url
    assert seen == ["git@github.com:nifeos/basalt.git"], seen


def _empty_entries():
    fh = tempfile.NamedTemporaryFile("w", suffix=".json", delete=False)
    fh.write('{"data": {"repository": {"mergeQueue": null}}}')
    fh.close()
    atexit.register(os.unlink, fh.name)
    return fh.name


def test_repo_dir_without_pr_refuses(mod):
    """--repo-dir with no --pr would pair that checkout's objects with the current branch's pull request."""
    for extra, want in ((["--advisory"], 0), ([], 2)):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = mod.main(["check", "--repo-dir", "/elsewhere/.git", "--repo", "a/b",
                             "--entries-json", "/nonexistent", *extra])
        assert code == want, (extra, code)
        assert "--repo-dir needs --pr" in err.getvalue(), err.getvalue()


def run(mod):
    tests = [v for k, v in sorted(globals().items()) if k.startswith("test_")]
    for fn in tests:
        fn(mod)
    print(f"queue_conflicts selftest: {len(tests)} tests passed")
    return 0
