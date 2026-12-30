# helpers/open-question.jq: does a pull request or issue hold a question for an architect that no
# ruling has answered yet?
#
# lane/architect-queue, 2026-10-06 (UTC). Ruled: the architect needs a reliable work queue, as the
# agents have. The queue is the `needs-architect` label, and that day it failed both ways: #1783 kept the
# label after the ruling (the label said the pull request still needed the architect's attention), and #1745 changed
# the system call surface without it. The invariant this file makes checkable: an item that carries
# `needs-architect` has an open `Ask:` comment; an ask without the label is waiting for the
# repository owner's review. Two readers splice it in front of their
# own program, the way helpers/queue-eligible.jq is spliced (jq cannot compose `-f` with an inline
# program): helpers/needs-orchestrator.jq's two architect causes, and script/architect-queue.
#
# An ASK is a comment whose body starts with `Ask:`, in one of the forms
# [Asking for a ruling](https://github.com/nifeos/agent_workflow/blob/main/skills/writing/SKILL.md#asking-for-a-ruling)
# defines. One ask per item. A pull request body carries no separate section of questions. A
# `## What I need from you` heading is no longer read, in a body or in a comment, and a comment in
# that old form is not an ask.
#
# **A task for a person that needs the merge first goes under `## After this merges`** (name
# provisional, lane/after-this-merges-asks-nothing, 2026-11-11 UTC), and no reader here counts it.
# #3476's body asked for a bench session there while `## What I need from you` was still read; that
# section is gone, and the task has one home.
#
# A RULING closes every ask older than it. It is a comment that is not a partial record, does not
# start with `Ask:`, and carries one of:
#   - `<!-- architect-ruling -->`, which script/record-ruling writes;
#   - a `## Ruling` or `## Sent back` heading, the hand-written forms of 2026-10-06
#     (#1781, #1785, #1786, #1783);
#   - a line that starts `Ruling:` and holds text, which the decision-maker posts on the item
#     (nifeos/agent_workflow `skills/writing/SKILL.md`, "Asking for a ruling");
#   - `architect-ruled` or `held-by-lane` being applied, which is how every older ruling was
#     recorded.
# `<!-- architect-ruling partial -->` (script/record-ruling --partial) and a `## Partial ruling`
# heading are records that close nothing.
#
# The input is a node in the shape helpers/merge-drain.sh's `NM_QUERY` asks for: `body`,
# `createdAt`, `url`, `comments.nodes[] {createdAt, url, body}` and `labelEvents.nodes[] {createdAt,
# label {name}}`. A missing field reads as empty, so an older fixture has no ask.
#
# BUGS
#   - A hand-written `## Ruling on Fork 1` closes the forks still unruled beside it (#1785 ruled two
#     forks in two comments). Use `script/record-ruling --partial` for all but the last.
#   - A `Ruling:` line or a ruling heading is counted from any author: the drain's query now fetches
#     `authorAssociation` for its release check, but `open-question.jq` still reads no author, and
#     script/architect-queue's query asks for it neither, so an untrusted `Ruling:` line can close an
#     ask and make the item show `[no open question]`, though it removes no label. The trust gate
#     for rulings lives in the repository owner's `ruling.py` in nifeos/agent_workflow.
#   - An `Ask:` at the start of a pull request body is not read: the ask is a comment.
#   - Only the newest 30 comments and 20 label events are read (the query's window). An ask older
#     than that on a busy pull request is missed.

def oq_ts: if . == null or . == "" then 0 else fromdateiso8601 end;

# The first non-empty line of an ask body, trimmed: the `Ask: <the decision>` line.
def oq_first_line:
  ( . // "" | split("\n")
    | map(gsub("^\\s+|\\s+$"; ""))
    | map(select(. != ""))
    | first // "" );

# An ask is a comment whose body starts with `Ask:`. A pull request body is not an ask.
def oq_is_ask: (. // "") | test("^Ask:");

# A ruling is a comment that is not a partial record and does not start with `Ask:`, and carries
# the marker, a hand-written heading, or a `Ruling:` line of its own.
def oq_is_ruling:
  (. // "") as $b
  | ($b | test("<!-- architect-ruling partial -->")
         or test("(?m)^#{2,3}[ \t]*Partial ruling\\b")
         or test("^Ask:")) as $closes_nothing
  | if $closes_nothing then false
    else ($b | test("<!-- architect-ruling -->")
               or test("(?m)^#{2,3}[ \t]*(Ruling|Sent back)\\b")
               or test("(?m)^Ruling:[ \t]*\\S"))
    end;

def oq_asks:
  [ .comments.nodes[]? | select(.body // "" | oq_is_ask)
    | { at: .createdAt, url: .url, line: (.body | oq_first_line) } ];

def oq_rulings:
  [ (.comments.nodes[]? | select(.body // "" | oq_is_ruling) | .createdAt),
    (.labelEvents.nodes[]? | select(.label.name == "architect-ruled" or .label.name == "held-by-lane") | .createdAt) ];

# The newest ask, if no ruling is as new as it; otherwise null.
def oq_open:
  (oq_asks | max_by(.at | oq_ts)) as $ask
  | (oq_rulings | map(oq_ts) | max // 0) as $ruled
  | if $ask != null and ($ask.at | oq_ts) > $ruled then $ask else null end;

# When the newest ruling was recorded, or null.
def oq_last_ruling: (oq_rulings | max_by(oq_ts));

def oq_has_label($name): ([.labels.nodes[]?.name] | index($name)) != null;
