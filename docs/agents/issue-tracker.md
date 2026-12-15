# Issue tracker: GitHub Issues

Issues and specs for this repo are tracked as GitHub Issues on the repository
remote (`origin`, currently `4wdcoder/dutch-blitz-ai`), using the `gh` CLI.
This replaced the local-markdown tracker in `.scratch/`; that directory is a
frozen historical archive — do not create new specs or tickets there (existing
files and references to them, e.g. "ticket 40", remain as history).

## Conventions

- One GitHub issue per ticket — never a single combined tickets issue.
- A feature **spec** is a parent issue whose body holds the spec sections;
  each ticket issue references it with a `Spec: #<n>` line in its body.
- Issue titles are the ticket title without a number (GitHub assigns the
  number); bodies keep the old shape: what to build, `Blocked by:` line,
  and a `- [ ]` acceptance checklist.
- **Blocking:** a `Blocked by: #<n>, #<n>` line in the body. A ticket is
  unblocked when every issue it lists is closed.
- **Triage state** is recorded with GitHub labels (see `triage-labels.md`
  for the exact label strings).
- **Comments** and conversation history are GitHub issue comments
  (`gh issue comment <n>`), never edits appended to a local file.
- Implementation commits cite the issue number in the subject, e.g.
  `Add the pointy policy module (#42)`, replacing the old `(ticket NN)`
  suffix used for pre-switch local tickets.

## When a skill says "publish to the issue tracker"

Create a GitHub issue (`gh issue create --title "..." --label <label>
--body-file <file>`; write the body to a temp file first). Report the
returned issue number/URL to the user, and cross-link parent/child issues
in both bodies.

## When a skill says "fetch the relevant ticket"

Read the issue with `gh issue view <n> --comments`. The user will normally
pass the issue number or URL directly. A `.scratch/...` path denotes the
frozen archive: read the file for history, but new tracking happens on
GitHub.

## Wayfinding operations

Used by `/wayfinder`. The **map** is a GitHub issue whose body holds the
Notes / Decisions-so-far / Fog and a checklist linking its child tickets.

- **Child ticket**: a GitHub issue referencing the map issue, with the
  question in the body. A `Type:` line in the body records the ticket type
  (`research`/`prototype`/`grilling`/`task`).
- **Blocking**: a `Blocked by: #<n>, #<n>` line in the body. Unblocked when
  every listed issue is closed.
- **Frontier**: open child issues of the map that are unblocked and
  unclaimed (no assignee); lowest issue number wins.
- **Claim**: assign yourself (`gh issue edit <n> --add-assignee @me`)
  before any work.
- **Resolve**: post the answer as an issue comment under an `## Answer`
  heading, close the issue, then append a context pointer (gist + link)
  to the map issue.
