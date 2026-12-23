#!/bin/sh
# helpers/grant-org-secrets-selftest.sh: prove script/grant-org-secrets grants only secrets whose
# visibility is "selected", verifies each grant and refuses nife, with a stub `gh` and no network.
# script/lint-fleet runs it. Cases: a dry run; a grant; a secret that is visible to all, missing or
# private; a grant that does not take; nife; and --help, which calls no `gh`.
#
# Name: provisional, after the other helpers/*-selftest.sh.
set -eu
here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
tool="$here/../script/grant-org-secrets"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# The stub logs every call. A secret's visibility is $STUB_DIR/visibility.<NAME> and its repository
# list $STUB_DIR/list.<NAME>; a PUT adds `example` to the list unless $STUB_DIR/put-ignored exists.
mkdir "$tmp/bin"
cat >"$tmp/bin/gh" <<'STUB'
#!/bin/sh
echo "$*" >>"$STUB_DIR/log"
[ "$1" = api ] || exit 1
shift
case "$*" in
"repos/nifeos/example -q .id") echo 7 ;;
"/orgs/nifeos/actions/secrets/"*" -q .visibility")
    name="${1##*/}"
    cat "$STUB_DIR/visibility.$name" 2>/dev/null || exit 1 ;;
"--paginate /orgs/nifeos/actions/secrets/"*"/repositories -q .repositories[].name")
    name="${2%/repositories}"
    name="${name##*/}"
    cat "$STUB_DIR/list.$name" 2>/dev/null || exit 1 ;;
"-X PUT /orgs/nifeos/actions/secrets/"*"/repositories/7")
    name="${3%/repositories/7}"
    name="${name##*/}"
    [ -f "$STUB_DIR/list.$name" ] || exit 1
    [ -f "$STUB_DIR/put-ignored" ] || echo example >>"$STUB_DIR/list.$name" ;;
*) exit 1 ;;
esac
STUB
chmod +x "$tmp/bin/gh"

fail() {
    echo "grant-org-secrets-selftest: $case_name: $*" >&2
    sed 's/^/  stdout: /' "$tmp/out" >&2
    sed 's/^/  stderr: /' "$tmp/err" >&2
    exit 1
}

# setup NAME KEY_VISIBILITY: fresh stub state; an empty KEY_VISIBILITY means no SMELTER_PRIVATE_KEY.
setup() {
    case_name=$1
    state="$tmp/state"
    rm -rf "$state"
    mkdir "$state"
    echo selected >"$state/visibility.SETTINGS_TOKEN"
    : >"$state/list.SETTINGS_TOKEN"
    if [ -n "$2" ]; then
        echo "$2" >"$state/visibility.SMELTER_PRIVATE_KEY"
        : >"$state/list.SMELTER_PRIVATE_KEY"
    fi
}

# run WANT_EXIT ARGS...
run() {
    want=$1
    shift
    rc=0
    STUB_DIR="$state" PATH="$tmp/bin:$PATH" sh "$tool" "$@" >"$tmp/out" 2>"$tmp/err" || rc=$?
    [ "$rc" -eq "$want" ] || fail "exit $rc, wanted $want"
}

has() { grep -qF -- "$2" "$tmp/$1" || fail "std$1 lacks: $2"; }
puts() { grep -c -- '-X PUT' "$state/log" || true; }
no_put() { [ "$(puts)" = 0 ] || fail "made a PUT"; }

setup "dry run" selected
run 0 --dry-run example
has out "would grant SMELTER_PRIVATE_KEY to nifeos/example (id 7)"
has out "would grant SETTINGS_TOKEN to nifeos/example (id 7)"
no_put

setup "grant" selected
run 0 example
has out "SMELTER_PRIVATE_KEY: granted to nifeos/example"
has out "SETTINGS_TOKEN: granted to nifeos/example"
[ "$(puts)" = 2 ] || fail "wanted two PUTs, got $(puts)"
for name in SMELTER_PRIVATE_KEY SETTINGS_TOKEN; do
    n=$(grep -cxF "api -X PUT /orgs/nifeos/actions/secrets/$name/repositories/7" "$state/log" || true)
    [ "$n" = 1 ] || fail "wanted one PUT for $name, got $n"
done

setup "visibility all" all
run 1 example
has err "SMELTER_PRIVATE_KEY"
has err "'all'"
no_put

setup "no secret" ""
run 1 example
has err "SMELTER_PRIVATE_KEY"
no_put

setup "visibility private" private
run 1 example
no_put

setup "grant does not take" selected
: >"$state/put-ignored"
run 1 example
has err "SMELTER_PRIVATE_KEY does not list nifeos/example"

setup "nife" selected
run 1 nife
has err "refusing nife"
no_put

setup "help" selected
run 0 --help
[ "$(tail -n 1 "$tmp/out")" = "occurred, 2 on a usage error." ] || fail "wrong last line of --help"
[ ! -e "$state/log" ] || fail "--help called gh"

echo "grant-org-secrets-selftest: ok"
