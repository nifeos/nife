#!/usr/bin/env python3
"""helpers/fuzz_windows.py: the row of state/windows.tsv, defined once.

    python3 -I helpers/fuzz_windows.py append PATH UTC DRIVER SLOT FIRST RAN MS STATUS COMMIT
    python3 -I helpers/fuzz_windows.py examples
    python3 -I helpers/fuzz_windows.py check PATH
    python3 -I helpers/fuzz_windows.py awaiting-replay PATH DAYS

`append` writes one row to PATH as a window does, checking it first. helpers/continuous-fuzz.sh
writes every row through it. The readers are helpers/fuzz-daily-publish.sh, whose `row_ok` mirrors
`problem` here and whose selftest holds the two to the same verdict on the same lines;
helpers/fuzz-status.py; and the filer in nifeos/fuzz-host, `bin/fuzz-filer`.

The example rows are helpers/fuzz-windows-fixtures/example-rows.tsv, and
`python3 -I helpers/fuzz_windows.py examples > helpers/fuzz-windows-fixtures/example-rows.tsv`
rewrites it. nifeos/fuzz-host#40 is to test the filer's reader against a copy of that fixture. A
change to the fixture reaches that copy as the cross-repository rule says: a pull request in
nifeos/fuzz-host that cites the landed nife commit.

A quiet replay of a held budget expiry writes a verdict row. It has the same eight fields, its slot
is QUIET_REPLAY_SLOT and its status is one of VERDICT_STATUSES. Its key is VERDICT_KEY: a verdict
row names the held window it judges by those three fields, which are the held row's own, while its
`utc`, `ran` and `ms` are the replay's.

`awaiting-replay` prints the key of each `held-budget-expired` window of the last DAYS days that no
verdict row names yet, one per line, tab-separated, which is how helpers/continuous-fuzz.sh finds
the windows to replay; it prints held seeds, so its output goes to the supervisor and never to a log
or a public text.

Name: provisional, minted 2026-12-14 (UTC) by lane/quiet-replay-budget-expiry. No architect has
ruled on them: `helpers/fuzz_windows.py`, its constants `FIELDS`, `DRIVERS`, `WINDOW_STATUSES`,
`VERDICT_STATUSES`, `QUIET_REPLAY_SLOT` and `VERDICT_KEY`, its functions `problem`, `parse_row`,
`format_row`, `append` and `examples`, its subcommands `append`, `examples` and `check`, and the
fixture `helpers/fuzz-windows-fixtures/example-rows.tsv`. The words `quiet-replay`,
`replay-expired`, `replay-clean` and `replay-unconfirmed` are #4903's, provisional there.
`awaiting_replay` and the subcommand `awaiting-replay`: provisional, minted 2026-12-14 (UTC) by
lane/quiet-replay-run.
"""

import datetime
import fcntl
import os
import re
import sys

# The eight fields of a row, in the order they are written and read.
FIELDS = ("utc", "driver", "slot", "first", "ran", "ms", "status", "commit")
# The two fuzz drivers, as `driver_test` in helpers/continuous-fuzz.sh names them.
DRIVERS = ("kernel-thread", "confined")
# The statuses a window row carries: clean, infrastructure, or one of the four held classes.
WINDOW_STATUSES = ("ok", "infrastructure", "held-finding", "held-crash", "held-hang",
                   "held-budget-expired")
# The slot word a quiet replay's verdict row takes, which no window row uses.
QUIET_REPLAY_SLOT = "quiet-replay"
# The statuses a quiet replay's verdict row carries. `replay-expired`: the wait ran out its budget
# again on a quiet host. `replay-clean`: the replay finished, or ended with no budget expiry.
# `replay-unconfirmed`: the host was never quiet within its tries, or the replay could not build.
VERDICT_STATUSES = ("replay-expired", "replay-clean", "replay-unconfirmed")
# What a verdict row names: the held window it judges, by these three fields, which are the held
# row's own. Its `utc`, `ran` and `ms` are the replay's, and its `slot` is QUIET_REPLAY_SLOT.
VERDICT_KEY = ("driver", "first", "commit")

# ASCII patterns only: `[0-9]` and never `\d`, which takes digits of other scripts.
_UTC = r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z"
_DIGITS = r"[0-9]+"
_COMMIT = r"[0-9a-f]{4,40}"


def problem(fields):
    """Return None when `fields` is a row of windows.tsv, else one reason it is not.

    `fields` is a sequence of strings, the eight values in FIELDS order. The checks run in order and
    the first that fails names its field: the number of fields, `utc`, `driver`, `slot`, `first`,
    `ran`, `ms`, `status` and `commit`; last, that a verdict status goes with the quiet-replay slot
    and only a verdict status does.
    """
    if len(fields) != 8:
        return "it has %d fields, not 8" % len(fields)
    utc, driver, slot, first, ran, ms, status, commit = fields
    if re.fullmatch(_UTC, utc) is None:
        return "utc is not YYYY-MM-DDTHH:MM:SSZ"
    if driver not in DRIVERS:
        return "driver is not one of %s" % ", ".join(DRIVERS)
    if re.fullmatch(_DIGITS, slot) is None and slot != QUIET_REPLAY_SLOT:
        return "slot is not a number or %s" % QUIET_REPLAY_SLOT
    for name, value in (("first", first), ("ran", ran), ("ms", ms)):
        if re.fullmatch(_DIGITS, value) is None:
            return "%s is not a number" % name
    if status not in WINDOW_STATUSES + VERDICT_STATUSES:
        return "status is not one of %s" % ", ".join(WINDOW_STATUSES + VERDICT_STATUSES)
    if re.fullmatch(_COMMIT, commit) is None:
        return "commit is not 4 to 40 hex digits"
    if (slot == QUIET_REPLAY_SLOT) != (status in VERDICT_STATUSES):
        return "a verdict status goes with the slot quiet-replay, and only a verdict status"
    return None


def parse_row(line):
    """Return the row `line` holds as a dict keyed by FIELDS, or None when it is not a row.

    One trailing newline is dropped and the rest is split on tabs, so a line read from the file may
    be handed over whole. The pieces go to `problem`, and a line it refuses is not a row.
    """
    if line.endswith("\n"):
        line = line[:-1]
    parts = line.split("\t")
    if problem(parts) is not None:
        return None
    return dict(zip(FIELDS, parts))


def format_row(fields):
    """Return the eight fields joined by tabs, with no newline, or raise ValueError.

    The fields are checked by `problem` first, so a caller that gets a row back has one that any
    reader of the file accepts.
    """
    reason = problem(fields)
    if reason is not None:
        raise ValueError(reason)
    return "\t".join(fields)


def append(path, fields):
    """Append one row to `path`, whole, under an exclusive lock, or leave the file as it was.

    The fields are checked by `format_row` before the file is touched. Four slots append to the one
    file. A plain `>>` wrote a row in pieces when the disk was full (2026-11-20), and the next
    slot's row then landed on the end of the unterminated piece, so the file held lines like a
    status field running into the next row's time. Here the row is written under an exclusive lock
    on the file (flock, released when the process ends, so a killed slot leaves no stale lock); a
    file whose last byte is not a newline gets one first, so a piece left by an older writer stays a
    line of its own that readers skip; and a write that fails partway is cut back to the size the
    file had. Raises OSError when the row could not be written.
    """
    data = format_row(fields).encode() + b"\n"
    fd = os.open(path, os.O_RDWR | os.O_APPEND | os.O_CREAT, 0o644)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        size = os.fstat(fd).st_size
        if size and os.pread(fd, 1, size - 1) != b"\n":
            data = b"\n" + data
        try:
            done = 0
            while done < len(data):
                done += os.write(fd, data[done:])
        except OSError:
            os.ftruncate(fd, size)
            raise
    finally:
        os.close(fd)


def examples():
    """Return the example rows, each built by `format_row`, in this order.

    One row of each window status and one verdict of each kind, each verdict naming one
    held-budget-expired row by VERDICT_KEY; the seeds and commits are made up. The output is the
    fixture, helpers/fuzz-windows-fixtures/example-rows.tsv.
    """
    rows = [
        ("2026-12-14T00:00:00Z", "kernel-thread", "0", "10000000000", "1000", "61000", "ok", "0123456789ab"),
        ("2026-12-14T00:01:00Z", "confined", "1", "11000000000", "0", "2000", "infrastructure", "0123456789ab"),
        ("2026-12-14T00:02:00Z", "kernel-thread", "2", "12000000000", "12", "61000", "held-finding", "0123456789ab"),
        ("2026-12-14T00:03:00Z", "confined", "3", "13000000000", "0", "9000", "held-crash", "0123456789ab"),
        ("2026-12-14T00:04:00Z", "kernel-thread", "0", "10000001000", "0", "300000", "held-hang", "0123456789ab"),
        ("2026-12-14T00:05:00Z", "confined", "1", "11000000001", "40", "61000", "held-budget-expired", "0123456789ab"),
        ("2026-12-14T00:06:00Z", "kernel-thread", "2", "12000000013", "0", "61000", "held-budget-expired", "0123456789ab"),
        ("2026-12-14T00:07:00Z", "confined", "3", "13000000001", "0", "61000", "held-budget-expired", "fedcba987654"),
        ("2026-12-14T01:00:00Z", "confined", "quiet-replay", "11000000001", "0", "95000", "replay-expired", "0123456789ab"),
        ("2026-12-14T01:05:00Z", "kernel-thread", "quiet-replay", "12000000013", "1000", "180000", "replay-clean", "0123456789ab"),
        ("2026-12-14T04:00:00Z", "confined", "quiet-replay", "13000000001", "0", "0", "replay-unconfirmed", "fedcba987654"),
    ]
    return [format_row(row) for row in rows]


def awaiting_replay(lines, now, days):
    """Return the VERDICT_KEY values of the held budget expiries `lines` holds that wait for a replay.

    The values are `(driver, first, commit)`, the key a verdict row names its held window by. The
    `held-budget-expired` window rows `lines` holds that no verdict row names, whose `utc` is at most
    `days` days before `now`, each once, in the order of its first such row.

    `lines` are strings, each one line of the file with or without its newline; a line `parse_row`
    refuses is skipped. `now` is an aware UTC `datetime`. A verdict row names a window whatever its
    own age.
    """
    rows = [row for row in (parse_row(line) for line in lines) if row is not None]
    judged = set()
    for row in rows:
        if row["status"] in VERDICT_STATUSES:
            judged.add(tuple(row[field] for field in VERDICT_KEY))
    waiting = []
    for row in rows:
        if row["status"] != "held-budget-expired":
            continue
        key = tuple(row[field] for field in VERDICT_KEY)
        if key in judged or key in waiting:
            continue
        try:
            time = datetime.datetime.strptime(row["utc"], "%Y-%m-%dT%H:%M:%SZ").replace(
                tzinfo=datetime.timezone.utc)
        except ValueError:
            continue
        if now - time <= datetime.timedelta(days=days):
            waiting.append(key)
    return waiting


def check(path):
    """Print the row and malformed counts of `path`, and return 0, or 1 when a line is malformed.

    The file is read in binary and split on b"\\n" only, as awk and the filer do: Python's text mode
    also splits on "\\r", which would pass a line the others refuse. The one empty piece after a
    final newline is dropped, and every other piece is a line, an empty one included. A line is a
    row when it decodes as strict UTF-8 and `parse_row` takes it; everything else, a decode error
    included, is malformed. Prints `<rows> rows, <malformed> malformed` and never a line's
    contents. A file that cannot be opened prints its error and returns 1.
    """
    try:
        with open(path, "rb") as handle:
            data = handle.read()
    except OSError as failure:
        print("fuzz_windows: %s: %s" % (path, failure.strerror), file=sys.stderr)
        return 1
    pieces = data.split(b"\n")
    if pieces and not pieces[-1]:
        pieces.pop()
    rows = 0
    malformed = 0
    for piece in pieces:
        try:
            line = piece.decode("utf-8")
        except UnicodeDecodeError:
            malformed += 1
            continue
        if parse_row(line) is None:
            malformed += 1
        else:
            rows += 1
    print("%d rows, %d malformed" % (rows, malformed))
    return 1 if malformed else 0


def usage():
    """Print the four subcommands' usage on stderr."""
    print("usage: fuzz_windows.py append PATH UTC DRIVER SLOT FIRST RAN MS STATUS COMMIT\n"
          "       fuzz_windows.py examples\n"
          "       fuzz_windows.py check PATH\n"
          "       fuzz_windows.py awaiting-replay PATH DAYS", file=sys.stderr)


def main(argv):
    """Run one subcommand of `argv` and return its exit status."""
    if argv and argv[0] == "append":
        if len(argv) != 10:
            usage()
            return 2
        path = argv[1]
        try:
            append(path, argv[2:])
        except ValueError as refused:
            print("fuzz_windows: refusing the row: %s" % refused, file=sys.stderr)
            return 2
        except OSError as failure:
            print("fuzz_windows: %s: %s" % (path, failure.strerror), file=sys.stderr)
            return 1
        return 0
    if argv and argv[0] == "examples":
        if len(argv) != 1:
            usage()
            return 2
        for row in examples():
            print(row)
        return 0
    if argv and argv[0] == "check":
        if len(argv) != 2:
            usage()
            return 2
        return check(argv[1])
    if argv and argv[0] == "awaiting-replay":
        if len(argv) != 3 or re.fullmatch("[0-9]+", argv[2]) is None:
            usage()
            return 2
        path = argv[1]
        try:
            with open(path, "rb") as handle:
                data = handle.read()
        except FileNotFoundError:
            return 0
        except OSError as failure:
            print("fuzz_windows: %s: %s" % (path, failure.strerror), file=sys.stderr)
            return 1
        pieces = data.split(b"\n")
        if pieces and not pieces[-1]:
            pieces.pop()
        lines = []
        for piece in pieces:
            try:
                lines.append(piece.decode("utf-8"))
            except UnicodeDecodeError:
                continue
        now = datetime.datetime.now(datetime.timezone.utc)
        for key in awaiting_replay(lines, now, int(argv[2])):
            print("%s\t%s\t%s" % key)
        return 0
    usage()
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
