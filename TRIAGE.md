# Issue triage

How maintainers and agents label issues. Keep the label set small; add labels only when they change who
picks up the work.

## Readiness (one at a time)

| Label | Meaning | Next step |
|---|---|---|
| `triage/needs-triage` | Not looked at yet. New issues start here. | Reproduce it or ask for what is missing. |
| `triage/needs-info` | A specific fact is missing (a file, a command, `assembly doctor` output). | Name the missing fact in a comment. |
| `triage/needs-design` | The problem is clear; what the engine should do is not. | Name the decision a maintainer has to make. |
| `triage/ready` | Scope, a way to check the fix and acceptance criteria are written down. | Anyone may pick it up. |

## Difficulty (one, once it is understood)

`difficulty/easy`, `difficulty/medium`, `difficulty/hard`. Judge the whole job (setup, understanding,
testing, review), not the size of the diff. Leave it unset until the issue is understood.

## Inviting help

- `help wanted`: ready work a maintainer will review.
- `good first issue`: easy, help wanted, with links to the code, a suggested approach and a maintainer who
  has agreed to help.
- Remove both once someone has taken the issue or a pull request is linked.

## Type

`bug`, `enhancement`, `documentation`, `performance`, `breaking-change`. These also group the release notes
(`.github/release.yml`).

## Pull requests

Pull requests link their issue and carry a type label. Readiness and difficulty labels stay on issues. A
small, self-contained fix does not need an issue first.
