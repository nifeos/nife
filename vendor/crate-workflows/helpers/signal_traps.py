#!/usr/bin/env python3
"""Every shell trap on HUP, INT or TERM exits, or says why it does not.

    helpers/signal_traps.py PATH...      # judge these files
    helpers/signal_traps.py --selftest   # fixtures, in memory

The caller chooses the files and this helper keeps the shell scripts among them: nife passes every tracked file outside `vendor/`.

A shell runs a trap's handler and then carries on from where it was. So `trap 'rm -rf "$tmp"' EXIT
TERM` does not end a script on TERM: it removes the directory and runs the rest without it.
nife's `script/toolchain-bump`, written that way, put the old pin back on TERM and then reported that every
gate passed on the new one.

The shape that passes:

    trap cleanup EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM

A handler exits when its text holds `exit` as a command, or when it calls a function of the same
file whose body does. `trap - TERM` (the default again) and `trap '' TERM` (ignored) are not
handlers. A handler that must not exit carries a comment on the trap's line or the line above:

    # signal-trap-continues: <reason>

BUGS

- It reads text, not control flow: an `exit` on one branch of a handler passes it, and an `exit` in
  a subshell does too.
- Signals held in a variable are not seen, nor a handler called through one.
- Shell inside a workflow file or a Rust string is not read.

Name: provisional, minted 2026-12-03 (UTC) by lane/signal-trap-audit; calef has not ruled on it.
"""
import re
import shlex
import sys

SIGNALS = {"HUP", "INT", "TERM", "1", "2", "15"}
TRAP = re.compile(r"(?:^|[;({&|]|\bthen\b|\bdo\b|\belse\b)\s*trap\s+(?=\S)")
EXIT = re.compile(r"(?:^|[;{}&|\n]|\bthen\b|\bdo\b|\belse\b)\s*exit\b")
MARKER = re.compile(r"#\s*signal-trap-continues:\s*\S")
COMMENT = re.compile(r"^\s*#")


def functions(text):
    """Map each function's name to its body: one line, or up to a line holding only its `}`."""
    found = {}
    for match in re.finditer(r"^([ \t]*)(\w+)\s*\(\)\s*\{(.*)$", text, re.M):
        indent, name, rest = match.groups()
        if rest.rstrip().endswith("}"):
            found[name] = rest
            continue
        end = re.search(rf"^{indent}\}}", text[match.end():], re.M)
        found[name] = text[match.end():match.end() + end.start()] if end else rest
    return found


def command_words(tail):
    """The words of the command that starts `tail`, up to its end; None when it does not parse."""
    lexer = shlex.shlex(tail, posix=True, punctuation_chars=";&|()")
    lexer.whitespace_split = True
    lexer.commenters = ""
    words = []
    try:
        for word in lexer:
            if word[:1] in tuple(";&|()") or word.startswith("#"):
                break
            words.append(word)
    except ValueError:
        return None
    return words


def problems(text):
    """Return (line number, what is wrong) for each trap in `text` that breaks the rule."""
    bodies = functions(text)
    lines = text.splitlines()
    out = []
    for number, line in enumerate(lines, 1):
        if COMMENT.match(line):
            continue
        for match in TRAP.finditer(line):
            tail = line[match.end():]
            # A quoted handler may span lines: take in lines until its quotes close.
            words, taken = command_words(tail), number
            while words is None and taken < len(lines):
                tail += "\n" + lines[taken]
                taken += 1
                words = command_words(tail)
            marked = MARKER.search(line) or (number > 1 and MARKER.search(lines[number - 2]))
            if marked:
                continue
            if words is None:
                out.append((number, "the handler's quotes never close, so it cannot be read"))
                continue
            if words and words[0] == "--":
                words = words[1:]
            if len(words) < 2:
                continue
            handler, names = words[0], {word.upper().removeprefix("SIG") for word in words[1:]}
            if not names & SIGNALS or handler in ("", "-"):
                continue
            called = [bodies[word] for word in re.findall(r"\w+", handler) if word in bodies]
            if not any(EXIT.search(part) for part in [handler, *called]):
                caught = " ".join(sorted(names & SIGNALS))
                out.append((number, f"the handler for {caught} does not exit: {handler}"))
    return out


def shell_files(paths):
    """Each of the paths that is a shell script: a `.sh` name, or a sh, bash, dash, ksh or zsh first line."""
    for path in paths:
        if not path:
            continue
        try:
            with open(path, "rb") as handle:
                first = handle.readline(200)
                if not path.endswith(".sh") and not re.match(rb"#!.*\b(?:ba|da|k|z)?sh\b", first):
                    continue
                yield path, (first + handle.read()).decode("utf-8", "replace")
        except (FileNotFoundError, IsADirectoryError):
            continue


BAD = """trap 'rm -rf "$tmp"' EXIT HUP INT TERM
trap cleanup INT
(trap 'stopped=1' TERM; work)
trap "kill $pid" SIGTERM
trap 'echo exiting' 15
trap 'kill -TERM "$child"
wait' TERM
cleanup() {
    rm -rf "$tmp"
}
"""
# A two-line handler is refused at its first line.
BAD_LINES = [1, 2, 3, 4, 5, 6]
GOOD = """trap cleanup EXIT
trap 'exit 143' TERM
trap 'cleanup; exit 130' INT TERM
trap stop TERM
trap oneline INT
trap - TERM
trap '' INT
trap '' XFSZ
# trap cleanup TERM
trap 'kill -TERM "$child"' EXIT
# signal-trap-continues: the loop reads the flag
trap 'stopping=1' TERM
trap 'stopping=1' TERM  # signal-trap-continues: the loop reads the flag
stop() {
    kill "$child"
    exit 0
}
oneline() { rm -f "$tmp"; exit 130; }
"""


def selftest():
    failed = False
    bad = [number for number, _ in problems(BAD)]
    if bad != BAD_LINES:
        print(f"signal_traps: selftest: refused lines {bad}, want {BAD_LINES}", file=sys.stderr)
        failed = True
    good = problems(GOOD)
    if good:
        print(f"signal_traps: selftest: refused a trap that exits or is marked: {good}", file=sys.stderr)
        failed = True
    unreasoned = problems("trap 'stopping=1' TERM  # signal-trap-continues:\n")
    if len(unreasoned) != 1:
        print("signal_traps: selftest: a marker with no reason passed", file=sys.stderr)
        failed = True
    return 1 if failed else 0


def main():
    if sys.argv[1:] == ["--selftest"]:
        return selftest()
    if any(a.startswith("-") for a in sys.argv[1:]):
        print("usage: signal_traps.py [--selftest | PATH...]", file=sys.stderr)
        return 2
    paths = [p for p in sys.argv[1:] if p]
    if not paths:
        print("signal_traps: no path to judge", file=sys.stderr)
        return 2
    count = 0
    for path, text in shell_files(paths):
        for number, what in problems(text):
            count += 1
            print(f"{path}:{number}: {what}", file=sys.stderr)
    if count:
        print(
            "signal_traps: a script whose handler does not exit carries on after the signal. Trap EXIT\n"
            "  for the cleanup and end each signal (trap 'exit 143' TERM), or mark the trap with\n"
            "  '# signal-trap-continues: <reason>'. See helpers/signal_traps.py.",
            file=sys.stderr,
        )
        return 1
    return 0


sys.exit(main())
