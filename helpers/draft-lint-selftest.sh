#!/bin/sh
#
# helpers/draft-lint-selftest.sh: a draft's `lint` reports failure, never skipped, and a ready pull
# request's `lint` runs the real lint (the architect's ruling of 2026-11-11 (UTC) on question B of
# the proposal "lint fails in the queue after passing on the pull request"). Provisional name, minted
# by lane maintainer/queue-entry-lint-guards.
#
# GitHub Actions cannot run here, so this reads .github/workflows/ci.yml and takes the two halves
# separately. First it runs the draft gate's real `state` step under a stub `gh` that answers
# isDraft, and reads what it wrote to GITHUB_OUTPUT. Then it evaluates the `lint` job's own `if:`
# expressions against those outputs with a small evaluator for the operators this file uses, and
# runs the draft step's script. A step with no `if:` runs only while every earlier step succeeded,
# which is GitHub's rule, so after the draft step fails the real lint cannot start.
#
# It also holds the weekly run of ci.yml to what a merge group tests: the gate asks a schedule no
# prose question, the jobs that boot ext4 run with basalt's programs built from the tree, and the
# watchdog proof runs (milestone 1132 (RedoxFS leaves the tree)).
#
# ci.yml is parsed by `ruby -ryaml`, the tree's YAML parser (helpers/workflow_parses.py's header says
# why), and handed to Python as JSON: script/lint's Python uses the standard library alone
# (helpers/stdlib_imports.py), so it runs on any python3 a lane has.

here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
root="$(dirname "$here")"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/draft-lint-selftest.XXXXXX")" || exit 1
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"
printf '#!/bin/sh\necho "$STUB_DRAFT"\n' >"$tmp/bin/gh"
chmod +x "$tmp/bin/gh"

ruby -ryaml -rjson -e 'print JSON.generate(YAML.safe_load(File.read(ARGV[0]), aliases: true))' \
    "$root/.github/workflows/ci.yml" >"$tmp/ci.json" || {
    echo "draft-lint-selftest.sh: could not read ci.yml with \`ruby -ryaml\` (script/bootstrap installs ruby)" >&2
    exit 1
}

PATH="$tmp/bin:$PATH" TMP="$tmp" exec python3 - "$tmp/ci.json" <<'PY'
import json, os, re, subprocess, sys

me = "draft-lint-selftest.sh"
wf = json.load(open(sys.argv[1]))
gate, lint = wf["jobs"]["gate"], wf["jobs"]["lint"]
failed = []


def check(what, ok):
    if not ok:
        failed.append(what)


def gate_outputs(event, draft):
    """Run the gate's `state` step as GitHub would for this event; return its outputs."""
    step = next(s for s in gate["steps"] if s.get("id") == "state")
    script = step["run"].replace("${{ github.event_name }}", event).replace("${{ github.sha }}", "abc")
    out = os.path.join(os.environ["TMP"], "output")
    open(out, "w").close()
    env = dict(os.environ, GITHUB_OUTPUT=out, PR_NUMBER="42", GITHUB_REPOSITORY="o/r",
               STUB_DRAFT="true" if draft else "false")
    subprocess.run(["bash", "-e", "-c", script], env=env, capture_output=True, check=True)
    vals = dict(l.split("=", 1) for l in open(out).read().split() if "=" in l)
    # A job output maps a step output; an unset one reads as the empty string.
    return {k: vals.get(re.search(r"steps\.state\.outputs\.(\w+)", v).group(1), "") if "steps.state" in v else ""
            for k, v in gate["outputs"].items()}


def evaluate(expr, ctx, always_ok):
    """GitHub's expression subset this job uses: ==, !=, &&, ||, !, parentheses, string literals,
    startsWith() (always false here), needs.gate.outputs.*, github.event_name, steps.*.outputs.*
    (empty here), steps.*.outcome (always success: a bounded checkout's first attempt), and the
    status functions. `always_ok` is whether a status function would be true (always() is;
    success() is not after a failed step)."""
    if expr is None:
        return always_ok == "success"
    e = expr.strip()
    if e.startswith("${{"):
        e = e[3:-2].strip()
    e = re.sub(r"hashFiles\([^)]*\)", "''", e)
    # Only the prefix `swish-check-window-` is asked for, and the rows checked here do not carry it.
    e = re.sub(r"startsWith\([^)]*\)", "False", e)
    e = re.sub(r"!cancelled\(\)", "True", e)
    e = re.sub(r"always\(\)", "True", e)
    e = re.sub(r"success\(\)", "True" if always_ok == "success" else "False", e)
    e = re.sub(r"needs\.gate\.outputs\.(\w+)", lambda m: repr(ctx["gate"].get(m.group(1), "")), e)
    e = e.replace("github.event_name", repr(ctx["event"]))
    e = re.sub(r"steps\.[\w-]+\.outputs\.\w+", "''", e)
    # A bounded checkout's first attempt succeeds here, so its retry step (which tests that
    # outcome) is skipped.
    e = re.sub(r"steps\.[\w-]+\.outcome", "'success'", e)
    e = e.replace("&&", " and ").replace("||", " or ")
    e = re.sub(r"!(?!=)", " not ", e)
    if ("success()" not in expr and "always()" not in expr and "failure()" not in expr
            and "cancelled()" not in expr and always_ok != "success"):
        return False  # an `if:` without a status function implies success()
    return bool(eval(e, {"__builtins__": {}}, {"True": True, "False": False}))


def walk(ctx):
    """Which steps of `lint` run, in order, given the context. A failed step ends success()."""
    if not evaluate(lint["if"], ctx, "success"):
        return None, []
    status, ran = "success", []
    for s in lint["steps"]:
        name = s.get("name") or s.get("uses", "?")
        if evaluate(s.get("if"), ctx, status):
            ran.append(name)
            if name == "A draft runs no lint":
                r = subprocess.run(["sh", "-c", s["run"]], capture_output=True, text=True)
                check("the draft step says draft: lint not run", "draft: lint not run" in r.stdout)
                if r.returncode != 0:
                    status = "failure"
    return status, ran


real = "Install the pinned toolchain"
draft = {"event": "pull_request", "gate": gate_outputs("pull_request", True)}
check("the gate marks a draft draft=true", draft["gate"].get("draft") == "true")
status, ran = walk(draft)
check("a draft's lint job runs (not skipped)", status is not None)
check("a draft's lint job fails", status == "failure")
check("a draft's lint runs its draft step", "A draft runs no lint" in ran)
check("a draft runs no real lint step (ran: %s)" % ran, ran[:3] == ["Start the job wall-time clock", next(s.get("uses") for s in lint["steps"] if "checkout" in s.get("uses", "")), "A draft runs no lint"]
      and real not in ran and len(ran) == 4 and ran[-1] == "Check the job's wall time against its budget")

ready = {"event": "pull_request", "gate": gate_outputs("pull_request", False)}
check("the gate does not mark a ready pull request a draft", ready["gate"].get("draft", "") == "")
status, ran = walk(ready)
check("a ready pull request's lint skips the draft step", "A draft runs no lint" not in ran)
check("a ready pull request's lint runs the real lint", real in ran and status == "success")

group = {"event": "merge_group", "gate": {}}
status, ran = walk(group)
check("a merge group's lint runs the real lint", real in ran and "A draft runs no lint" not in ran)

tested = {"event": "push", "gate": {"run": "false", "draft": ""}}
check("a push to main a merge group tested still skips lint", walk(tested)[0] is None)

# The weekly run on `main` tests what a merge group tests, whatever `main`'s newest commit holds.
prose = next(s for s in gate["steps"] if s.get("id") == "prose")
weekly = {"event": "schedule", "gate": dict(gate_outputs("schedule", False), heavy="true")}
check("the gate runs everything on a schedule", weekly["gate"].get("run") == "true")
check("the gate asks a schedule no prose question", not evaluate(prose["if"], weekly, "success"))
check("the gate asks a push the prose question", evaluate(prose["if"], {"event": "push", "gate": {}}, "success"))
for job in ("test-shard", "swish-check-shard", "swish-check-x86_64", "ext4-server-qemu"):
    check("a schedule runs %s" % job, evaluate(wf["jobs"][job]["if"], weekly, "success"))
basalt = [(job, s) for job, body in wf["jobs"].items() for s in body["steps"]
          if s.get("name") == "Build basalt's delivered programs from this tree"]
check("five jobs build basalt's programs (found %d)" % len(basalt), len(basalt) == 5)
for job, step in basalt:
    for event, builds in (("merge_group", True), ("push", True), ("schedule", True), ("pull_request", False)):
        check("%s: a %s run %s basalt's programs from the tree" % (job, event, "builds" if builds else "does not build"),
              evaluate(step["if"], {"event": event, "gate": {}}, "success") == builds)
# The watchdog job's own scope step, run where there is no repository to diff: only an answer given
# for the event itself says "needed".
scope = next(s for s in wf["jobs"]["watchdog"]["steps"] if s.get("id") == "scope")
out = os.path.join(os.environ["TMP"], "scope")
open(out, "w").close()
subprocess.run(["bash", "-e", "-c", scope["run"].replace("${{ github.event_name }}", "schedule")],
               cwd=os.environ["TMP"], env=dict(os.environ, GITHUB_OUTPUT=out, BASE_REF="", BASE_SHA=""),
               capture_output=True)
check("a schedule runs the watchdog proof", "needed=true" in open(out).read())

for f in failed:
    print("%s: %s" % (me, f), file=sys.stderr)
if not failed:
    print("%s: ok" % me)
sys.exit(1 if failed else 0)
PY
