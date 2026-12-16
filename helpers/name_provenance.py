"""Reading a `Name:` provenance block, for the `script/` entry points that count them.

**Why this file exists.** Milestone 115 put a name's provenance in the header of the thing it names
(`//! Name: ratified 2026-08-04 (calef, milestone 63). Refused `x` (why).`), and `script/names`
derives the table from it. Milestone 276 put the same four-word vocabulary on the metrics dashboard
as a weekly series, which is a second reader of the same blocks. The derivation is shared rather
than copied for milestone 236's reason: a gate and a dashboard that each carry their own copy of a
definition will drift, both will look authoritative, and nothing will fire. `helpers/rust_source.py`
is the same move for the `unsafe` census and the harness count, and its docstring is the longer
argument.

**What is deliberately NOT here, and it is the same line `rust_source.py` draws.** Only the
derivation over text is shared; the file *sourcing* stays in each caller. `script/names` walks the
working tree with `os.listdir` and `os.walk`, because a gate is asked about the tree in front of it.
`script/metrics` enumerates the same four kinds out of a `git ls-tree` at a historical revision and
never checks anything out, because a report is asked about the past and AGENTS.md forbids the
checkout that would be needed. The two enumerations cannot be one function; the two parses can, and
are.

**Form only.** Nothing here can tell whether a reason is true, whether a date is right, or whether a
`recorded` citation leads anywhere. That is `script/names`' own recorded limit and it is not
closeable by a script: a reason is prose, and prose is checked by reading.

**The block, the state and the date are the shared reader's** (`partsfoundry/crate-workflows#305`).
`name_block.py` in the template reads the grammar `nifeos/record:design/naming/provenance.md`
defines, and this module imports it from `vendor/crate-workflows-names/`, pinned at the commit
`vendor/crate-workflows-names.pin` names. One reader decides what a block says; what stays here is
what the template does not carry: the refusal index (a refusal is not a ratification), the discovery
of item and documentation blocks (nife's census), and the local `#` surface for scripts and Cargo
manifests.

Name: provisional, minted by milestone 276's lane on 2026-09-11. It is a shared python module under
`helpers/`, which `script/names` puts out of its own scope, so it carries no `Name:` block of its
own and this paragraph is the record instead. `provenance` alone was considered and reads as the
mechanism rather than the subject, which is the same objection `script/names`' own header records
against `provenance` as a command name; `naming` names the whole topic, including the conventions in
nifeos/record:design/naming.md that this file knows nothing about. An architect names modules, and none has
ratified it.
"""

import re

# The four words, in the order a reader meets them in `script/names`' own report. `provisional` is a
# claim about INTENT (whoever chose this expects it to change) where the other three are claims about
# the RECORD; §89 added it on 2026-08-16 and the states are orthogonal in principle. The tree spends
# one word on the common case rather than modelling the cross product.
STATUSES = ['ratified', 'recorded', 'provisional', 'unrecorded']

_HEAD = re.compile(r"(ratified|recorded|unrecorded|provisional)\b")
_DATE = re.compile(r"ratified (\d{4}-\d{2}-\d{2})\b")

# `recorded` claims the reasoning is somewhere else, so it has to point: `recorded (milestone 46)`,
# `recorded (nifeos/record:design/naming.md)`. Same shape of check as the date on `ratified`, and the same limit,
# since nothing here follows the citation to see whether it says what the block claims.
CITED = re.compile(r"^recorded \([^()]+\)")

TICKED = re.compile(r"`([^`]+)`")
PAREN = re.compile(r"\([^()]*\)")
# A refused name is a bare identifier: a crate, program or script/ entry that could have existed.
# Anything with a dot, a `::`, a bracket or a SLASH in it is a citation, not a candidate. The slash
# joined that list on 2026-09-18, when widening `block` surfaced `crates/gpt`, `fixtures/` and
# `script/repeat-under-load` as refusals: those are places a thing was refused, not names anybody
# proposed, and `script/names <name>` is asked about names. A `script/` entry point is recorded
# under its bare command (`board-console`), never under its path, so nothing real is lost.
# One leading dot is the exception: a dotfile is a name somebody proposed (§258 (names for two
# installed versions of one program) refused `.nife-versions`), and a citation never starts with
# one.
NAMEISH = re.compile(r"\.?[A-Za-z][A-Za-z0-9_-]*$")

# A line that RECORDS a refusal, as against one that mentions the word: `Refused` followed by a
# backticked candidate name. Used only by `refusals_outside`, which is asked whether a record
# sits where the parse cannot reach it, not whether a word appears.
RECORDS_REFUSAL = re.compile(r"\bRefused\s+`[A-Za-z][A-Za-z0-9_-]*`")

# ---- what a READER takes for a header, which is wider than what `block()` can parse -------------
#
# The gap between those two is where two of calef's ratifications went missing (milestone 283). A
# file carried `//! **Name: ratified 2026-09-08 ...**` under a stale `//! Name: provisional` block;
# the bold prefix does not match `head` below, so the parse read the proposal and reported
# `provisional`, which is a legitimate answer nothing disputes. Neither defect was visible alone.
# `strays` closes it by asking the other question: what in this file LOOKS like a header and is not
# the one that was read.

# A surface's block prefix says which language's comments to read, not which marker the block must
# wear: a header written `///` in a `//!` file is exactly the mistake this is looking for, so the
# wider set is scanned and the marker is then part of the answer.
COMMENT_MARKERS = {"//!": ("//!", "///", "//"), "///": ("///",), "#": ("#",)}

# Markdown a header can wear while still reading as one: bold and italic (`**Name:`), a heading
# (`# Name:`), a block quote. **Backticks are deliberately absent.** `` `Name:` `` at the start of a
# comment line is a MENTION of the convention, which the scripts that implement it write constantly,
# and reading a mention as a claim would make this module's own callers fail their own gate.
_MARKUP = re.compile(r"^[\s*_#>]+")

# A line showing the FORM rather than making a claim: `Name: ratified <YYYY-MM-DD> (<who>, <where>)`.
# `script/names`' own header documents the three spellings that way. An angle-bracket placeholder is
# the tree's existing mark for "substitute something here" and no real block has ever carried one, so
# it is the discriminator, and it leaves the next person writing an example an escape they can see.
# It is applied only to STRAYS: the line `block()` actually read is never dropped by it, so a block
# that somehow did contain a placeholder still reports rather than vanishing.
_TEMPLATE = re.compile(r"<[^<>]+>")

# Why a stray header could not be read, as a token rather than a sentence, for the same reason
# `NO_STATUS` and friends are tokens: `script/names` phrases it for a contributor, and the judgement
# is here.
STRAY_MARKUP = 'markup'   # markdown between the comment marker and `Name:`
STRAY_INDENT = 'indent'   # more whitespace than the single space the parse allows
STRAY_MARKER = 'marker'   # a comment marker other than this surface's block prefix
STRAY_SECOND = 'second'   # it parses; it is simply not the first, so nothing reads it


# ---- the shared reader decides the block, the state and the date -------------------------------
#
# `name_block` is partsfoundry/crate-workflows' reader for the grammar
# `nifeos/record:design/naming/provenance.md` defines, vendored at the commit
# `vendor/crate-workflows-names.pin` names. The grammar lines that used to sit here are gone: a
# change to what a block may say is one change, in the template, and this tree moves its pin.
#
# What stays here is what the template does not carry: the refusal index (a refusal is not a
# ratification), the discovery of item and documentation blocks (nife's census, which the issue that
# adopted this reader says is not shared), and one local rule kept rather than flattened: a
# `script/` entry point and a Cargo manifest carry a `#` block, where the template read Rust
# comments only.

import os
import sys

sys.path.insert(0, os.path.join(
    os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "vendor", "crate-workflows-names", "helpers"))
import name_block  # noqa: E402

# The `#` surface, registered on the shared reader rather than read by a second copy of it.
name_block.COMMENT_MARKERS = dict(name_block.COMMENT_MARKERS, **{"#": ("#",)})

STATUSES = ["ratified", "recorded", "provisional", "unrecorded"]

NO_STATUS = name_block.NO_STATUS
NO_DATE = name_block.NO_DATE
NO_CITATION = name_block.NO_CITATION
NO_CALENDAR = name_block.NO_CALENDAR
NO_FUTURE = name_block.NO_FUTURE
STRAY_MARKUP = name_block.STRAY_MARKUP
STRAY_INDENT = name_block.STRAY_INDENT
STRAY_MARKER = name_block.STRAY_MARKER
STRAY_SECOND = name_block.STRAY_SECOND

_head = name_block.head
stray_reason = name_block.stray_reason
strays = name_block.strays


def block(text, prefix):
    """The provenance block inside one file's text, or None: `name_block.first_block` without
    the line number, which is the shape every caller here already held."""
    found = name_block.first_block(text, prefix)
    return found[1] if found else None


def headers(text, prefix):
    """Every `(line number, line)` a reader would take as this surface's header. 1-based."""
    return name_block.header_lines(text, prefix)


def parse(text):
    """(status, date, [refused names]). Form only: this cannot judge a reason."""
    status, date = name_block.parse(text)
    return status, date, refused_in(text)


def classify(text):
    """(status, date, refused, problem) for one block's text; `problem` is None when well formed.

    The block, the state and the date are the shared reader's, including its stricter date rule: a
    `ratified` day the calendar does not have, or one after this run, is form this tree now refuses
    too. The refusal list is nife's, because a refusal is not a ratification.
    """
    status, date, problem = name_block.classify(text)
    return status, date, refused_in(text), problem


def refused_in(text):
    """Every name recorded as refused, in order, without duplicates.

    Two rules make this parseable without a syntax nobody would remember. **A reason goes in
    parentheses**, so parenthesized spans are removed before the names are read (otherwise
    `capsh(1)`, cited as the Linux tool that refused `capsh`, reads as a refusal of its own). And
    **the refusal clause ends at its sentence or at a paragraph break**, so the prose that follows it
    can name other things freely: `grant_plan` explains after its list that it is deliberately not
    named for `swish`, and neither `swish` nor the `dwarden` it compares itself to is a refusal.

    The paragraph half arrived with the 2026-09-18 widening of [`block`]: once a block spans
    paragraphs, a clause that ended only at a sentence ran on into the next argument and swept its
    examples up. A paragraph break is a stronger boundary than a sentence and it is now treated as
    one.

    **What this still gets wrong, measured rather than guessed.** A name mentioned in backticks
    *inside* a refusal's own sentence is read as refused too, so `outlaw`'s block, whose clause runs
    `Refused ...: it collides with ... module also drives `hello`, `flaky` and `worker``, reports
    four refusals where it made one. Eight of the 273 refusals on 2026-09-18 were of that shape.

    **Ending the clause at a colon as well was tried and refused**: it removes all eight, and 26
    real refusals with them, including `pci`, `elf` and `mdr`, because `Refused `x`: why` is a form
    the tree uses constantly. Losing a real refusal is the failure this record exists to prevent;
    reporting a spurious one is noise a reader can see through by opening the block. So the noise
    stays, named here rather than discovered.
    """
    out = []
    for chunk in re.split(r"\bRefused\b", text)[1:]:
        flat, prev = chunk, None
        while flat != prev:
            prev = flat
            flat = PAREN.sub(" ", flat)
        clause = re.split(r"\.\s|\n", flat)[0]
        for token in TICKED.findall(clause):
            if NAMEISH.fullmatch(token) and token not in out:
                out.append(token)
    return out


def refusals_outside(text, prefix):
    """`(line number, line)` for every `Refused` in this file's comments that [`block`] cannot read.

    The sibling of [`strays`], asking the other half of the same question. `strays` finds a line that
    reads as a provenance *header* and was not the one parsed; this finds a *refusal* recorded where
    the parse does not reach, which is the failure milestone 115 exists to prevent: a refused name
    that is in the file, read by a human, and invisible to `script/names --refused`.

    It was worth a gate because the old parse stopped at the first empty comment line, so a block
    written one argument per paragraph, which is how the tree's best ones are written, put every
    refusal out of reach. `crates/screen_console` recorded four and the tool could see none. Nobody
    noticed for as long as the convention had existed, and it surfaced on 2026-09-18 only because a
    maintainer edit made the tree-wide count go DOWN by three.

    [`block`] now reads to the end of the comment run, so the remaining shape is narrow: a refusal
    after the doc comment ends, or in a file whose block is not the last thing in it. Narrow is
    exactly when a gate earns its keep, because nobody will catch it by eye.
    """
    # **This surface's own block marker only**, unlike `strays`. A header wearing the wrong marker is
    # exactly what `strays` is looking for; a refusal is not, and an item's `///` doc discussing a
    # refusal elsewhere in the crate is prose rather than a provenance record. Scanning the wider set
    # reported 35 lines, all of them item docs hundreds of lines below the block.
    read = block(text, prefix) or ""
    out = []
    seen_name = False
    for number, line in enumerate(text.split("\n"), 1):
        s = line.strip()
        if not s.startswith(prefix):
            continue
        body = s[len(prefix):].strip()
        if body.startswith("Name:") or _MARKUP.sub("", body).startswith("Name:"):
            seen_name = True
            continue
        # **The recording form, not the word.** `Refused` also names a return value in this tree
        # (`regions::destroy_outcome` returns `Refused`), and a module doc that mentions it is prose.
        # What records a refusal is the word followed by a backticked candidate name, which is the
        # form `refused_in` reads and the form the convention documents.
        if not seen_name or not RECORDS_REFUSAL.search(body):
            continue
        # A line whose text the parse actually took is fine wherever it sits.
        if body and body[:40] in read:
            continue
        out.append((number, line))
    return out


# The keyword ends at a word boundary, or a field such as `pub structure: u32` reads as a struct.
_ITEM = re.compile(
    r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)?"
    r"(?:(?:const|async|unsafe|default|extern(?:\s+\"[^\"]*\")?)\s+)*"
    r"(fn|const|static|struct|enum|union|trait|type|mod|macro_rules!)(?![A-Za-z0-9_])\s*(?:mut\s+)?"
    r"([A-Za-z_][A-Za-z0-9_]*)")
# A struct field or an enum variant, the two things a `///` can document that are not items.
_FIELD = re.compile(r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)?([a-z_][A-Za-z0-9_]*)\s*:(?!:)")
_VARIANT = re.compile(r"^\s*([A-Z][A-Za-z0-9_]*)\s*(?:[,({=]|$)")
ITEM_KINDS = {"fn": "function", "const": "constant", "static": "constant", "struct": "type",
              "enum": "type", "union": "type", "trait": "type", "type": "type", "mod": "module",
              "macro_rules!": "macro"}

# An ad-hoc marker: a doc line that opens by calling itself a provisional name in bold, which is
# how lanes wrote it before this grammar reached items. It reads as a record to a person and is
# invisible to the worklist, which is the exact failure `strays` exists for, one level along.
# `Name provisional`, with or without emphasis, joined it on 2026-09-25: 54 doc lines opened that
# way, including two above a ratified block they contradicted, and all were converted the same day.
AD_HOC = re.compile(r"^(?:\*\*Provisional names?\b|[*_]*Name provisional\b)")


def attached(lines, i):
    """(what, name) for the item a doc run ending above line `i` (0-based) documents, or None."""
    depth = 0
    while i < len(lines):
        s = lines[i].strip()
        if depth or s.startswith("#[") or s.startswith("#!["):
            depth += s.count("[") - s.count("]")
            depth = max(depth, 0)
            i += 1
            continue
        if not s or s.startswith("//"):
            i += 1
            continue
        m = _ITEM.match(lines[i])
        if m:
            return ITEM_KINDS[m.group(1)], m.group(2)
        m = _FIELD.match(lines[i])
        if m:
            return "field", m.group(1)
        m = _VARIANT.match(lines[i])
        if m:
            return "variant", m.group(1)
        return None
    return None


def rust_items(text):
    """Every `///` doc run in one Rust file that carries or imitates a provenance header.

    Yields dicts: `line` (1-based, of the header), `what` (function, constant, type, module, macro,
    field, variant) and `name`, or `None` for both when the run documents nothing the parse can
    name; `block` (as `block()` reads it, or None); `strays` (as `strays()` reports them, against
    the run alone); `ad_hoc` (line numbers of `**Provisional name` or `Name provisional` openers).
    """
    lines = text.split("\n")
    i = 0
    while i < len(lines):
        if not re.match(r"^\s*///(?!/)", lines[i]):
            i += 1
            continue
        start = i
        while i < len(lines) and re.match(r"^\s*///(?!/)", lines[i]):
            i += 1
        run = [line.strip() for line in lines[start:i]]
        run_text = "\n".join(run)
        found = block(run_text, "///")
        loose = strays(run_text, "///")
        ad_hoc = [start + 1 + k for k, line in enumerate(run)
                  if AD_HOC.match(line[3:].strip())]
        if found is None and not loose and not ad_hoc:
            continue
        where = attached(lines, i)
        header = next((start + 1 + k for k, line in enumerate(run)
                       if _head("///").match(line)), start + 1)
        yield {"line": header, "what": where[0] if where else None,
               "name": where[1] if where else None, "block": found,
               "strays": [(start + n, line, why) for n, line, why in loose], "ad_hoc": ad_hoc}


def defined_names(text):
    """`(defined, blocked)`: every item name one Rust file defines, and those carrying a `///` block.

    Any visibility, since a block may sit on a private item; a macro-generated item is not seen.
    """
    defined = {m.group(2) for m in map(_ITEM.match, text.split("\n")) if m}
    blocked = {it["name"] for it in rust_items(text) if it["block"] is not None and it["name"]}
    return defined, blocked


# ---- a block that claims names beyond the one it sits on ----------------------------------------
#
# A block is read for the ONE name it is attached to: provenance lives at the name
# (nifeos/record:design/naming/provenance.md), and calef rules each name on its own, so each needs
# its own block for a ruling to land on. A block that claims more ("for the module and every item in
# it", "(module, `Arch`, `Flag`, `Words`)", "with every constant below") reads as a record to a
# person and puts none of those names on the worklist, the `strays` failure one level along.
# `coverage_claims` finds the two shapes the tree writes, in a block's first sentence, where the
# status and its scope are stated: a quantifier over a kind of item, and a list of backticked items
# the same file defines with no block of their own. A list item gains its own block and stops
# counting, so the list may stay as prose; a quantifier names nobody, so it is reworded.

_KIND = r"(?:item|function|constant|type|variant|field|method|row|value|entry point|test)"
QUANTIFIER = re.compile(
    rf"\b(?:every|each|all)\s+(?:public\s+)?{_KIND}s?\b"
    rf"|\bboth\s+(?:\w+\s+)?{_KIND}s\b"
    r"|\b(?:two|three|four|five|six|seven|eight|nine|ten)\s+(?:\w+\s+)?(?:below|above)\b"
    rf"|\b{_KIND}s?\s+(?:below|above)\b", re.I)
_LISTED = re.compile(r"\[?`([A-Za-z_][A-Za-z0-9_]*)!?(?:\(\))?`\]?")
# What a list continues across, and the words that open a claim rather than a mention. `named for`,
# `beside`, `as`, `replacing` and `twin of` cite a sibling; `for`, a comma, `(` and `along with` (or
# `, with`) add one to the names the status covers. Measured on the tree on 2026-11-30 (UTC): these
# rules found every list a reader finds by hand and no sentence that only cites a sibling.
_CONTINUES = re.compile(r"^[\s,/]*(?:and\s+)?$")
_OPENS = re.compile(r"(?:\(|,|(?<!named )\bfor(?: this| the)?|\balong with|,\s*with|\bhere:)\s*$")


def lead(text):
    """A block's first sentence: the status and what it covers."""
    first = text.split("\n")[0]
    return re.split(r"(?<=[a-z0-9)\]`'])\.(?:\s|$)", first)[0]


def coverage_claims(text, own, unblocked):
    """What a block's first sentence claims beyond `own`, the name it sits on: a quantifier phrase,
    or each listed name in `unblocked` (names its file defines with no block of their own)."""
    first = lead(text)
    out = [m.group(0) for m in QUANTIFIER.finditer(first)]
    end, claimed = None, False
    for m in _LISTED.finditer(first):
        between = first[end if end is not None else 0:m.start()]
        if end is None or not _CONTINUES.match(between):
            claimed = bool(_OPENS.search(between))
        end = m.end()
        name = m.group(1)
        if claimed and name != own and name in unblocked:
            out.append(f"`{name}`")
    return out


def _selftest():
    unblocked = {"Arch", "Flag", "Words", "Cell", "require", "gsi_vector"}
    cases = [
        ("provisional (module, `Arch`, `Flag`, `Words`), minted 2026-11-30 (UTC) by a lane.",
         "arguments", ["`Arch`", "`Flag`", "`Words`"]),
        ("provisional, minted by a lane, for the module, the file and every item in it.",
         "m", ["every item"]),
        ("provisional, minted by a lane, with every constant below.", "FixedSlot",
         ["every constant"]),
        ("provisional, for this constant and the two below.", "A", ["two below"]),
        ("provisional, the type and both variants.", "E", ["both variants"]),
        ("provisional (a milestone), along with [`gsi_vector`] and the entry points below.",
         "BASE", ["entry points below", "`gsi_vector`"]),
        # Mentions, not claims: a sibling it is named for or sits beside, an own-name list entry,
        # a name past the first sentence, and a name that already has its own block.
        ("provisional, named for `Cell`, the type its other items fill.", "cell", []),
        ("provisional, to sit beside [`require`] and [`Arch`] as the third.", "x", []),
        ("provisional (`Arch` for the module).", "Arch", []),
        ("provisional, minted by a lane. It reads `Words`, `Flag` and every item.", "y", []),
        ("provisional, with [`Other`].", "z", []),
        ("provisional, like every new function in this tree until an architect rules.", "f", []),
        ("ratified 2026-10-18, for both the constant and the contract string `x`.", "S", []),
    ]
    for text, own, want in cases:
        got = coverage_claims(text, own, unblocked)
        assert sorted(got) == sorted(want), (text, got, want)
    print("name_provenance: selftest ok")


if __name__ == "__main__":
    import sys
    if sys.argv[1:] == ["--selftest"]:
        _selftest()
    else:
        sys.exit("usage: name_provenance.py --selftest")


# ---- documentation directories -----------------------------------------------------------------
#
# §75 (directories under `design/` and `notes/` carry provenance in their own README) already said
# a directory under `design/` or `notes/` records its name in its own README, and nothing read it.
# A README block is a markdown PARAGRAPH (or list item) that opens `Name:`, once emphasis is
# stripped, because that is how every existing README already wrote it (`*Name: ...*`). A document
# under `design/`, `notes/` or `briefs/` carries its own block the same way, as a paragraph of the
# document opening `Name:` (`document_block`), and one with none inherits its directory's: an
# appendix directory is minted in one piece, so one block usually speaks for every file in it. A
# README paragraph opening with a backticked file stem and then `Name:` is the older home of that
# stem's block, still read while helpers/document_name_migrate.py moves them into their documents.

_MD_WRAP = re.compile(r"^(?:[-+]\s+|\d+\.\s+)?[*_]*")
_MD_STEM = re.compile(r"^`([^`]+)`\s*[:.,]?\s*Name:\s*(.*)$", re.S)


def markdown_paragraphs(text):
    """`(first line, last line, paragraph)` for each markdown paragraph or list item, 1-based.

    A paragraph ends at a blank line, a heading, a table row, a code fence or the next list item,
    and its lines are joined with single spaces. Fenced code is skipped.
    """
    paragraphs, cur, first, last, fence = [], [], None, None, False
    for number, line in enumerate(text.split("\n"), 1):
        if line.strip().startswith("```"):
            fence = not fence
        if fence or not line.strip() or line.lstrip().startswith(("|", "#")):
            if cur:
                paragraphs.append((first, last, " ".join(cur)))
                cur = []
            continue
        if re.match(r"^\s*(?:[-+]|\d+\.)\s", line) and cur:
            paragraphs.append((first, last, " ".join(cur)))
            cur = []
        if not cur:
            first = number
        last = number
        cur.append(line.strip())
    if cur:
        paragraphs.append((first, last, " ".join(cur)))
    return paragraphs


def stem_paragraph(para):
    """`(stem, block)` when a README paragraph opens `` `stem` Name: ``, else None. Bold is not one."""
    body = para[re.match(r"^(?:[-+]\s+|\d+\.\s+)?", para).end():]
    m = _MD_STEM.match(body.lstrip("*_"))
    if m is None or body.startswith("**"):
        return None
    return re.sub(r"(\.md|/)$", "", m.group(1).strip()), m.group(2).strip().rstrip("*_").strip()


def document_block(text):
    """A document's own block: its first paragraph opening `Name:`, emphasis allowed, or None.

    The same parse as a README's directory block, because a document's block is written the same
    way (`*Name: provisional, minted <date> (UTC) by <lane>.*` under its title, nifeos/record:design/naming.md).
    """
    return markdown_blocks(text)[0]


def markdown_blocks(text):
    """(directory block or None, {stem: block}, [(line, paragraph) strays]) for one README.

    A stray is a paragraph that reads as a header and is not one this parse takes: bold `**Name:`,
    a second directory block, or a bold `**Provisional name**` opener.
    """
    paragraphs = [(first, para) for first, _last, para in markdown_paragraphs(text)]

    directory, stems, loose = None, {}, []
    for number, para in paragraphs:
        opener = re.match(r"^(?:[-+]\s+|\d+\.\s+)?", para)
        body = para[opener.end():]
        plain = body.lstrip("*_")
        bold = body.startswith("**")
        if plain.startswith("Name:") and not bold:
            content = plain[len("Name:"):].strip().rstrip("*_").strip()
            if directory is None:
                directory = content
            else:
                loose.append((number, para))
            continue
        hit = stem_paragraph(para)
        if hit:
            stems[hit[0]] = hit[1]
            continue
        if (plain.startswith("Name:") and bold) or AD_HOC.match(body):
            loose.append((number, para))
    return directory, stems, loose
