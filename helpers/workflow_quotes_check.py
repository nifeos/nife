#!/usr/bin/env python3
"""Refuse a workflow `run:` block in which a double-quoted shell string ends early.

    helpers/workflow_quotes_check.py              # script/lint: .github/workflows/*.yml and *.yaml
    helpers/workflow_quotes_check.py --selftest   # plant a bad and a good workflow in a temporary tree

A multi-line string that holds an unescaped inner quote ends there, and the shell runs the next
word as a command. It fails only when the job runs. ShellCheck names it SC1078.

Only SC1078 is asked for, with SC1072 and SC1073, which say a block could not be parsed and so was
not checked. The tree is free of all three; warnings of other kinds are not in scope here.
`${{ ... }}` becomes underscores of the same length before ShellCheck reads a block. Steps whose
`shell` is neither bash nor sh are skipped. YAML is read with `ruby -ryaml`, the tree's parser.

BUGS
    ShellCheck finds this only when the string has spanned a line before the inner quote. An inner
    quote on the string's first line is not seen, so neither is one in a string written on one line.
    `run:` in composite actions is not read.

Name: provisional (nifeos/nife#5304).
"""
import glob
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

PARSE = ("print JSON.generate(ARGV.map { |p| "
         "[p, YAML.safe_load(File.read(p), aliases: true)] })")


class Failure(Exception):
    """The check could not run, or had nothing to read."""


def run(command):
    if shutil.which(command[0]) is None:
        raise Failure(f"{command[0]} not found; run script/bootstrap (it installs it)")
    return subprocess.run(command, capture_output=True, text=True)


def documents(root):
    directory = os.path.join(glob.escape(root), ".github", "workflows")
    paths = sorted(glob.glob(os.path.join(directory, "*.yml"))
                   + glob.glob(os.path.join(directory, "*.yaml")))
    if not paths:
        return []
    parsed = run(["ruby", "-ryaml", "-rjson", "-e", PARSE, "--", *paths])
    if parsed.returncode != 0:
        raise Failure(f"ruby could not parse the workflows:\n{parsed.stderr}")
    return json.loads(parsed.stdout)


def check_tree(root):
    """Return (number of run blocks read, findings) for the workflows under `root`."""
    with tempfile.TemporaryDirectory() as scratch:
        blocks = {}
        for path, document in documents(root):
            for job_name, job in (document.get("jobs") or {}).items():
                for index, step in enumerate(job.get("steps") or []):
                    script = step.get("run")
                    if not isinstance(script, str) or step.get("shell", "bash") not in ("bash", "sh"):
                        continue
                    block = os.path.join(scratch, f"{len(blocks)}.sh")
                    with open(block, "w", encoding="utf-8") as out:
                        out.write(re.sub(r"\$\{\{.*?\}\}",
                                         lambda m: re.sub(r"[^\n]", "_", m[0]),
                                         script, flags=re.S))
                    blocks[block] = (os.path.relpath(path, root), job_name,
                                     step.get("name", index))
        if not blocks:
            raise Failure("no run block found under .github/workflows, so nothing was checked")
        checked = run(["shellcheck", "--shell=bash", "--include=SC1078,SC1072,SC1073",
                       "--format=json", *blocks])
        if checked.returncode not in (0, 1):
            raise Failure(f"shellcheck exited {checked.returncode}:\n{checked.stderr}")
        findings = []
        for found in json.loads(checked.stdout):
            path, job_name, step_name = blocks[found["file"]]
            if found["code"] in (1072, 1073):
                message = "ShellCheck could not parse this block, so its quotes were not checked"
            else:
                message = "a double-quoted string ends early; escape the inner quotes"
            findings.append(f"{path}: job {job_name}, step {step_name}, line {found['line']} of its "
                            f"run block: {message}")
        if checked.returncode == 1 and not findings:
            raise Failure(f"shellcheck exited 1 and reported nothing:\n{checked.stderr}")
        return len(blocks), findings


def selftest():
    workflow = """\
on: push
jobs:
  propose:
    runs-on: ubuntu-latest
    steps:
      - name: body
        run: |
          body="Post one comment in the fixed form
          (the writing skill, QUOTEAsking for a rulingQUOTE), then stop."
          gh pr create --body "$body"
"""
    failed = []
    with tempfile.TemporaryDirectory() as root:
        directory = os.path.join(root, ".github", "workflows")
        os.makedirs(directory)
        path = os.path.join(directory, "bump.yml")
        for quote, refused in (('"', True), ('\\"', False)):
            with open(path, "w", encoding="utf-8") as out:
                out.write(workflow.replace("QUOTE", quote))
            _, findings = check_tree(root)
            if refused and not any("job propose," in f for f in findings):
                failed.append(f"an unescaped inner quote was not refused naming its job: {findings}")
            if not refused and findings:
                failed.append(f"escaped inner quotes were refused: {findings}")
        with open(path, "w", encoding="utf-8") as out:
            out.write(workflow.replace("QUOTE", '"').replace(
                "run: |\n", "run: |\n          if [ 1 = 1 ; then echo; fi\n"))
        _, findings = check_tree(root)
        if not any("job propose," in f and "could not parse this block" in f for f in findings):
            failed.append(f"a block ShellCheck cannot parse was not refused as such: {findings}")
        os.remove(path)
        try:
            check_tree(root)
            failed.append("a tree with no workflows passed")
        except Failure:
            pass
    for message in failed:
        print(f"workflow_quotes_check selftest: {message}", file=sys.stderr)
    if failed:
        return 1
    print("workflow_quotes_check selftest: 4 cases pass")
    return 0


def main(arguments):
    try:
        if arguments == ["--selftest"]:
            return selftest()
        if arguments:
            print("usage: helpers/workflow_quotes_check.py [--selftest]", file=sys.stderr)
            return 2
        count, findings = check_tree(ROOT)
    except Failure as failure:
        print(f"workflow_quotes_check: {failure}", file=sys.stderr)
        return 1
    for finding in findings:
        print(finding, file=sys.stderr)
    if findings:
        return 1
    print(f"workflow_quotes_check: {count} run blocks, none ends a string early")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
