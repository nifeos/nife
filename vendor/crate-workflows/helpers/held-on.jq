# helpers/held-on.jq: the pull requests a body's `Held on` lines name. Provisional name.
#
#     jq -Rrs --arg repo <owner>/<repo> -f helpers/held-on.jq < body
#
# Reads a pull request body as one raw string and prints each target as `<owner>/<repo>#N`, one a
# line, in the order written and without repeats. `#N` alone names a pull request in `$repo`. The
# form is pinned in nifeos/record:notes/held-on-line.md; every reader runs this file, so a change to
# the form is a change here.

[ split("\n")[]
  | capture("^[ \t>*-]*Held on[ \t]+(?:(?<repo>[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+))?#(?<n>[0-9]+)(?![0-9A-Za-z_])"; "i")
  | "\(.repo // $repo)#\(.n)" ]
| reduce .[] as $t ([]; if any(.[]; . == $t) then . else . + [$t] end)
| .[]
