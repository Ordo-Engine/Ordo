# Drafts and Releases

Edits never go straight to an engine. They are saved as a draft, and a release sends a draft to the engines of an environment after review.

## Drafts

Saving in Studio, or `ordo push` from the CLI, updates the ruleset's draft. Each save carries the sequence number it started from. If someone else saved in between, the save is rejected with `409 Conflict`, and Studio (or `ordo pull`) brings in the newer draft first. Nothing is overwritten by accident.

A released version number stays with that release. When a draft still has the number that is live, saving in Studio moves it to the next free one, such as `1.0.0` to `1.0.1`. A higher number that you typed is kept. Restoring a released version from the history works the same way: its content becomes a draft with the next free number.

You can try a draft on sample input before it is released. See [Studio](./studio#try-a-run).

Every release adds an entry to the ruleset's history, with the author and a snapshot. Studio shows the diff between any two entries.

## Release requests

A release request names the rulesets, their versions and the target environment. Studio shows the diff against what that environment runs now.

Submitting fixes what will be released: the rule, and the sub-rules and concepts it uses. Editing those later does not affect the request, and its page lists what was edited and left out.

Each version of a rule identifies one snapshot in its environment. When only a concept or sub-rule changed and the number stayed the same, submitting or publishing moves it to the next free number, and the page says so.

Release policies decide who must approve. A policy applies to a project or an environment and sets:

- the minimum number of approvals and who may approve,
- whether authors may approve their own request,
- how the release rolls out: all at once, in fixed-size batches, in percentage batches, or in batches on a timer,
- when to pause (error rate, metric breach) and whether to roll back automatically when instances fail.

Everyone on the approver list is notified and can approve or reject, with a reason. The request is approved as soon as enough different people have approved it, whoever they are, and then leaves the others' to-do list. One rejection ends it.

## Running a release

After approval, run the release. The platform sends the rules to the engines bound to that environment, batch by batch, and shows progress live. A running release can be paused, resumed or rolled back.

Rolling back returns the environment to the version it ran before that release, with the sub-rules and concepts it used then. Redeploying from the release history does the same. The rollback is recorded like any other step, so history keeps every change.

Older records may lack the original concepts or sub-rules. Studio flags these records. Executing, rolling back or redeploying them uses current definitions for any missing content, so the result may differ from the original.

## Tests and releases

Tests do not run on their own when a release is created. Run them in Studio before you open the request, or in CI with `ordo test` on the files pulled with `ordo pull`. See [Testing and Impact](/en/guide/testing).
