## FerroIDE — Version control: Commit, Git log, diff viewer and merge.
## Every message here must also exist in pl/vcs.ftl (checked by tests).

## Common
vcs-refresh = Refresh
vcs-retry = Retry
vcs-show-diff = Show Diff
vcs-file-count = { $count ->
    [one] { $count } file
   *[other] { $count } files
}
vcs-time-now = just now
vcs-time-minutes = { $n } min ago
vcs-time-hours = { $n } h ago
vcs-time-days = { $n ->
    [one] { $n } day ago
   *[other] { $n } days ago
}
vcs-kind-modified = modified
vcs-kind-added = added
vcs-kind-deleted = deleted
vcs-kind-renamed = renamed
vcs-kind-untracked = unversioned
vcs-kind-conflicted = merge conflict

## Commit tool window
vcs-changes = Changes
vcs-loading-changes = Reading changes…
vcs-changes-failed = Could not read the changes
vcs-no-changes = No changes
vcs-rollback = Rollback
vcs-rollback-not-available = Rollback is not available on mock data.
vcs-expand-all = Expand All
vcs-collapse-all = Collapse All
vcs-amend = Amend
vcs-amend-not-available = Amend is not available on mock data; a new commit is created.
vcs-selected-count = { $count ->
    [one] { $count } file selected
   *[other] { $count } files selected
}
vcs-commit-message = Commit message
vcs-commit-message-placeholder = Commit message
vcs-commit = Commit
vcs-committed = Committed { $count ->
    [one] { $count } file
   *[other] { $count } files
} as { $hash }

## Git log
vcs-log = Git log
vcs-log-filter-placeholder = Filter by text, author or hash
vcs-log-branch-filter = Filter by branch
vcs-log-all-branches = All branches
vcs-log-loading = Reading the log…
vcs-log-failed = Could not read the log
vcs-log-empty = No commits yet
vcs-log-no-match = No commits match the filter
vcs-log-details = Commit details
vcs-log-authored = { $author }, { $date }
vcs-log-merge-of = Merge of { $count } parents

## Diff viewer
vcs-diff = Diff
vcs-diff-tab = { $file } (diff)
vcs-diff-loading = Computing the diff…
vcs-diff-failed = Could not compute the diff
vcs-diff-no-changes = The file has no changes
vcs-diff-side-by-side = Side by side
vcs-diff-unified = Unified
vcs-diff-next-change = Next change (F7)
vcs-diff-previous-change = Previous change (Shift+F7)

## Merge
vcs-merge = Merge
vcs-merge-tab = { $file } (merge)
vcs-merge-loading = Reading the conflicts…
vcs-merge-failed = Could not read the conflicts
vcs-merge-no-conflicts = There are no merge conflicts.
vcs-merge-no-conflicts-in-file = This file has no merge conflicts
vcs-merge-ours = Yours ({ $label })
vcs-merge-theirs = Theirs ({ $label })
vcs-merge-base = Base
vcs-merge-result = Result
vcs-merge-unresolved = Unresolved conflict
vcs-merge-accept-left = Accept Left
vcs-merge-accept-right = Accept Right
vcs-merge-accept-both = Accept Both
vcs-merge-ignore = Ignore
vcs-merge-next-conflict = Next conflict (F7)
vcs-merge-previous-conflict = Previous conflict (Shift+F7)
vcs-merge-counter = Conflict { $current } of { $total } · { $unresolved } unresolved
vcs-merge-show-base = Show Base
vcs-merge-apply = Apply
vcs-merge-done = Resolved
vcs-merge-applied = { $file }: conflicts resolved

## Stage 9: commit view — partial commits, changelists, rollback, shelve, stash
vcs-amend-commit = Amend Commit
vcs-commit-and-push = Commit and Push…
vcs-hunk-modified = Lines { $start }–{ $end } · modified
vcs-hunk-added = Lines { $start }–{ $end } · added
vcs-hunk-deleted = { $count ->
    [one] { $count } line deleted after line { $line }
   *[other] { $count } lines deleted after line { $line }
}
vcs-nothing-selected = Select the files first.
vcs-rollback-title = Rollback Changes
vcs-rollback-confirm = { $count ->
    [one] Discard the changes of { $count } file? This cannot be undone.
   *[other] Discard the changes of { $count } files? This cannot be undone.
}
vcs-rolled-back = { $count ->
    [one] Rolled back { $count } file
   *[other] Rolled back { $count } files
}
vcs-shelf-name = Shelf name
vcs-shelve = Shelve
vcs-shelved = { $count ->
    [one] Shelved { $count } file to “{ $name }”
   *[other] Shelved { $count } files to “{ $name }”
}
vcs-stash = Stash
vcs-stash-message = Message
vcs-stash-message-placeholder = WIP (optional)
vcs-stash-untracked = Include unversioned files
vcs-stashed = Changes stashed
vcs-name-empty = Enter a name.
vcs-new-changelist = New Changelist…
vcs-delete-changelist = Delete Changelist
vcs-changelist-name = Changelist name
vcs-changelists-existing = Existing changelists: { $lists }
vcs-move-to-changelist = Move to Changelist
vcs-move = Move
vcs-create = Create

## Stage 9: gutter change markers
vcs-change-modified = Lines { $start }–{ $end } modified
vcs-change-added = Lines { $start }–{ $end } added
vcs-change-deleted = { $count ->
    [one] { $count } line deleted
   *[other] { $count } lines deleted
}
vcs-change-copy = Copy Old Text

## Stage 9: branches
vcs-branches-title = Git Branches
vcs-branches-search-placeholder = Search for branches and actions
vcs-branches-no-match = No branches or actions match
vcs-branch-checkout = Checkout
vcs-branch-new-from = New Branch from “{ $branch }”…
vcs-branch-checkout-rebase = Checkout and Rebase onto “{ $current }”
vcs-branch-rebase-onto = Rebase “{ $current }” onto “{ $branch }”
vcs-branch-merge-into = Merge “{ $branch }” into “{ $current }”
vcs-branch-push = Push…
vcs-branch-rename = Rename…
vcs-branch-delete = Delete
vcs-branch-rename-title = Rename Branch
vcs-branch-delete-title = Delete Branch
vcs-branch-not-merged = The branch “{ $branch }” is not fully merged. Delete it anyway? Its unmerged commits may be lost.
vcs-branch-force-delete = Force Delete
vcs-branch-created = Created the branch { $branch }
vcs-branch-deleted = Deleted the branch { $branch }
vcs-branch-renamed = Renamed the branch to { $branch }
vcs-branch-exists = A branch named “{ $branch }” already exists.
vcs-branch-name-empty = Enter a branch name.
vcs-branch-name-invalid = This is not a valid branch name (no spaces, “..”, “~”, “^”, “:”, “?”, “*”, “[”, “\” or a leading “-”).
vcs-new-branch-name = New branch name
vcs-new-branch-from = Starts from { $branch }
vcs-new-branch-checkout = Checkout branch
vcs-rename = Rename
vcs-checked-out = Checked out { $branch }
vcs-checkout = Checkout
vcs-checkout-revision = Checkout Tag or Revision…
vcs-checkout-revision-label = Tag, branch or commit hash
vcs-checkout-revision-placeholder = v1.0 or 3f2a9c1
vcs-revision-empty = Enter a tag or revision.

## Stage 9: network and operations
vcs-op-fetch = Fetching
vcs-op-pull = Updating the project
vcs-op-push = Pushing
vcs-op-clone = Cloning
vcs-op-checkout = Checking out
vcs-op-merge = Merging
vcs-op-rebase = Rebasing
vcs-op-other = Running Git
vcs-op-done = Done
vcs-op-aborted = The operation was aborted
vcs-update-from = Update the current branch from { $target }:
vcs-update-merge = Merge the incoming changes into the current branch
vcs-update-rebase = Rebase the current branch on top of the incoming changes
vcs-push = Push
vcs-push-commits = { $count ->
    [one] { $count } commit
   *[other] { $count } commits
}
vcs-push-force = Force push (--force-with-lease)
vcs-state-merging = Merge in progress
vcs-state-rebasing = Rebase in progress
vcs-state-rebasing-step = Rebasing { $step }/{ $total }
vcs-state-cherry-picking = Cherry-pick in progress
vcs-state-reverting = Revert in progress
vcs-state-bisecting = Bisecting
vcs-state-conflicts = { $count ->
    [one] { $count } conflicted file
   *[other] { $count } conflicted files
}
vcs-continue = Continue
vcs-abort = Abort
vcs-abort-confirm = Abort the operation in progress? The repository returns to the state before it started.
vcs-close = Close
vcs-accept-yours = Accept Yours
vcs-accept-theirs = Accept Theirs
vcs-merge-file = Merge…
vcs-conflicts-all-resolved = All conflicts are resolved. Continue to finish the operation.

## Stage 9: Git log, Annotate, file history, Stashes & Shelf, Local History
menu-local-history = Local History
action-show-git-log = Show Git Log
action-annotate-with-git-blame = Annotate with Git Blame
action-toggle-inline-blame = Toggle Inline Blame
action-show-file-history = Show History
action-show-local-history = Show Local History
action-show-stashes-and-shelf = Stashes & Shelf
vcs-no-active-file = Open a file in the editor first.
vcs-diff-tab-revision = { $file } ({ $revision })
vcs-log-tab = Log
vcs-log-author-placeholder = Author
vcs-log-path-placeholder = Path
vcs-log-since-filter = Filter by date
vcs-log-since-any = Any time
vcs-log-since-day = Last 24 hours
vcs-log-since-week = Last 7 days
vcs-log-since-month = Last 30 days
vcs-log-since-year = Last year
vcs-log-details-loading = Reading the commit…
vcs-log-authored-by = { $author } <{ $email }>, { $date }
vcs-log-committed-by = committed by { $committer }, { $date }
vcs-log-in-branches = In { $count ->
    [one] { $count } branch
   *[other] { $count } branches
}: { $branches }
vcs-log-copy-revision = Copy Revision Number
vcs-log-show-changes = Show Changes
vcs-log-checkout-revision = Checkout Revision
vcs-log-new-branch-menu = New Branch…
vcs-log-new-tag-menu = New Tag…
vcs-log-cherry-pick = Cherry-Pick
vcs-log-revert-commit = Revert Commit
vcs-log-reset-menu = Reset Current Branch to Here…
vcs-log-new-branch = New Branch
vcs-log-branch-name = Branch name
vcs-log-new-tag = New Tag
vcs-log-tag-name = Tag name
vcs-log-create = Create
vcs-log-checked-out = Checked out { $revision }
vcs-log-branch-created = Created branch { $branch }
vcs-log-tag-created = Created tag { $tag }
vcs-log-reset-title = Reset Current Branch
vcs-log-reset-message = Reset the current branch to { $revision }:
vcs-log-reset-soft = Soft
vcs-log-reset-soft-note = Files and the index stay as they are; the changes of later commits become staged.
vcs-log-reset-mixed = Mixed
vcs-log-reset-mixed-note = Files stay as they are; the index is reset.
vcs-log-reset-hard = Hard
vcs-log-reset-hard-note = Files and the index are reset; all local changes are lost.
vcs-log-reset-keep = Keep
vcs-log-reset-keep-note = Files and the index are reset; local changes are kept when they do not conflict.
vcs-log-reset-ok = Reset
vcs-log-reset-done = Reset the current branch to { $revision }
vcs-annotate = Annotations
vcs-annotate-uncommitted = Not committed yet
vcs-annotate-inline = { $author }, { $time } • { $subject }
vcs-annotate-inline-uncommitted = You • Uncommitted changes
vcs-history = File history
vcs-history-tab = History: { $file }
vcs-history-failed = Could not read the history
vcs-history-empty = No commits changed this file
vcs-history-compare-with-local = Compare with Local
vcs-history-vs-local = { $revision } ↔ local
vcs-stash-shelf = Stashes & Shelf
vcs-stashes = Stashes
vcs-stashes-empty = No stashes
vcs-shelf = Shelf
vcs-shelf-empty = Nothing shelved
vcs-stash-apply = Apply
vcs-stash-pop = Pop
vcs-stash-drop = Drop
vcs-stash-dropped = Dropped '{ $stash }'
vcs-shelf-unshelve = Unshelve
vcs-shelf-unshelve-keep = Unshelve and Keep
vcs-shelf-delete = Delete
vcs-shelf-deleted = Deleted shelf '{ $shelf }'
vcs-local-history = Local History
vcs-local-history-tab = Local History: { $file }
vcs-local-history-failed = Could not read the local history
vcs-local-history-empty = No local history for this file yet. Snapshots are taken on every save.
vcs-local-history-saved = Saved
vcs-local-history-revert = Revert
vcs-local-history-reverted = Reverted to the version of { $time }
vcs-local-history-before-revert = Before reverting from Local History
vcs-local-history-before-reset = Before reset
vcs-local-history-before-checkout = Before checkout
vcs-local-history-before-cherry-pick = Before cherry-pick
vcs-local-history-before-revert-commit = Before revert
vcs-local-history-before-unstash = Before unstash
vcs-local-history-before-unshelve = Before unshelve
vcs-local-history-before-replace = Before Replace in Files
