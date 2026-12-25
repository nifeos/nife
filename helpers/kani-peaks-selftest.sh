#!/bin/sh
# helpers/kani-peaks-selftest.sh: `helpers/kani_peaks.py measure` records no peak for a run that its
# memory cap cut off, inside a script/heavy reservation and outside one. Each case runs both ways.
#
#   over the cap: the proof exits 0 and `memory.events` has `max 3`. `measure` exits nonzero and
#      writes no row. Fails if the exit status and `memory.peak` alone decide what is recorded.
#   under the cap: the proof exits 0 with `max 0`. The row records the peak. Fails if `measure`
#      refuses every run, or reads the wrong file.
#   proof fails: the proof exits 7 with `max 0`. No row. Fails if reading `memory.events` or
#      `memory.peak` hides the exit status of the proof.
#   proof fails over the cap: the proof exits 7 with `max 3`. No row, and the status stays 7. Fails
#      if the cap check replaces the status of a failed proof.
#
# A plain directory stands in for the cgroup of the scope: a stub `systemd-run` runs the shell of the
# scope directly, and a stub `cut` points that shell at the directory. So this file needs no systemd,
# no memory and no Kani.
#
# Run by script/lint.
set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
if [ "$(uname -s)" != Linux ]; then
	echo "kani-peaks selftest: skipped, since kani_peaks.py measure is Linux only"
	exit 0
fi
tmp="$(mktemp -d "${TMPDIR:-/tmp}/nife-kani-peaks-selftest.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
fail() { echo "kani-peaks-selftest: $*" >&2; exit 1; }

mkdir -p "$tmp/bin" "$tmp/scope" "$tmp/cgroup"
# Drop the arguments of systemd-run up to `sh`, start a new scope, and run the rest inside it.
cat >"$tmp/bin/systemd-run" <<'STUB'
#!/bin/sh
while [ "$1" != sh ]; do shift; done
echo "max 0" >"${NIFE_SELFTEST_CGROUP:?}/memory.events"
PATH="${NIFE_SELFTEST_SCOPE:?}:$PATH" exec "$@"
STUB
# The shell of the scope reads /sys/fs/cgroup$(cut ...), so the three `..` climb back to / and the
# path names the stand-in directory.
cat >"$tmp/scope/cut" <<'STUB'
#!/bin/sh
echo "/../../..${NIFE_SELFTEST_CGROUP:?}"
STUB
chmod +x "$tmp/bin/systemd-run" "$tmp/scope/cut"
export PATH="$tmp/bin:$PATH"
export NIFE_SELFTEST_CGROUP="$tmp/cgroup" NIFE_SELFTEST_SCOPE="$tmp/scope"

python3 - "$root/helpers" "$tmp" <<'PY' || fail "measure did not record what its run earned"
import contextlib, io, os, subprocess, sys
sys.path.insert(0, sys.argv[1])
import kani_peaks
tmp = sys.argv[2]
repo = os.path.join(tmp, "repo")
os.makedirs(os.path.join(repo, "crates/a/src"))
os.makedirs(os.path.join(repo, "script"))


def sh(*args):
    subprocess.run(["git", "-C", repo, "-c", "user.name=t", "-c", "user.email=t@t", *args],
                   check=True, capture_output=True)


def write(path, text):
    with open(os.path.join(repo, path), "w") as f:
        f.write(text)


write("crates/a/src/lib.rs", "pub fn a() {}\n")
write(".kani-version", "0.68.0\n")
write("script/verify", """#!/bin/sh
echo "max $NIFE_SELFTEST_MAX" >"$NIFE_SELFTEST_CGROUP/memory.events"
echo 1048576000 >"$NIFE_SELFTEST_CGROUP/memory.peak"
exit "$NIFE_SELFTEST_EXIT"
""")
os.chmod(os.path.join(repo, "script/verify"), 0o755)
sh("init", "-q")
sh("add", "-A")
sh("commit", "-q", "-m", "a")

table = os.path.join(tmp, "peaks.tsv")
os.environ["NIFE_KANI_PEAKS"] = table
kani_peaks.ROOT = repo
kani_peaks.verify_rows = lambda: ["a"]
kani_peaks.crate_dirs = lambda root: {"a": "crates/a"}

# (case, `max` count, exit status of the proof, the status that must be reported or None for a row)
CASES = [("over the cap", 3, 0, 75),
         ("under the cap", 0, 0, None),
         ("proof fails", 0, 7, 7),
         ("proof fails over the cap", 3, 7, 7)]

for case, events_max, status, wanted in CASES:
    for where, reservation in (("outside", None), ("inside", 1 << 30)):
        name = "%s, %s a reservation" % (case, where)
        kani_peaks.heavy_reservation = lambda: reservation
        os.environ["NIFE_SELFTEST_MAX"] = str(events_max)
        os.environ["NIFE_SELFTEST_EXIT"] = str(status)
        with contextlib.suppress(FileNotFoundError):
            os.remove(table)
        left = None
        with contextlib.redirect_stderr(io.StringIO()) as err:
            try:
                kani_peaks.measure(["a"], 1)
            except SystemExit as e:
                left = e
        said, rows = err.getvalue(), kani_peaks.load(table)
        if wanted is None:
            assert left is None, "%s: exited with %r: %s" % (name, left.code, said)
            assert rows.get("a", {}).get("peak_mib") == 1000, "%s: rows %r" % (name, rows)
        else:
            assert left is not None and left.code, "%s: no nonzero exit, rows %r" % (name, rows)
            assert not rows, "%s: recorded %r" % (name, rows)
            assert "a exited %d after" % wanted in said, "%s: stderr %r" % (name, said)
            if wanted == 75:
                assert "nothing recorded" in said, "%s: stderr %r" % (name, said)
PY

echo "kani-peaks selftest: a run the memory cap cut off records nothing, a run under it records its peak, and a failed proof keeps its status, inside a reservation and outside one"
