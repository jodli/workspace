---
name: ws
description: Multi-repo worktree workspace. Use for any work inside a ws workspace (a directory with ws.toml): starting work on a ticket or a spike, finding where work lives, reviewing an existing branch, cleaning up finished work. repos/ is read-only; all work happens in spaces/.
---

# ws

```text
repos/<repo>            canonical checkout on the default branch. Read only.
spaces/<space>/<repo>   a worktree per repo; work happens here
spaces/<space>/SPACE.md notes for the space, below the +++ frontmatter
```

Every command prints one JSON object. Exit 0: done. Exit 1: done in part, the
result says what was kept or failed. Exit 2 to 6: `{"error": {kind, message, hint}}`;
the hint names the fix.

## Start work

1. Read the ticket type in the ticket system and map it:
   - Bug: `--issue bug`
   - Story or feature: `--issue story`
   - Task: `--issue task --change <c>`. Judge `<c>` from the ticket: `feat`, `fix`, `chore`, `refactor`, `docs`, `test`, `ci`, `perf` or `build`.
   - Sub-task: the parent ticket's type with the rule above, plus `--parent <PARENT-KEY>`.
   - Epic: not worked on directly. Start one of its child tickets.
   - No ticket, exploration: `--issue spike`, with a lowercase name instead
     of the key. The branch is `private/<name>` in every repo.
2. `ws start <KEY> --issue <type> [--change <c>] <repo>...`. Work in the
   `path` of each worktree in the result. The branch prefix follows each
   repo's convention.
3. Not from the default branch: `--base <ref>` starts every new branch from
   a branch on origin, a tag or a commit; `--base <repo>=<ref>` for one repo.
   Use it to stack on an unmerged branch or to fix a release tag. A base that
   does not exist in a repo fails the whole call; nothing is created.
4. An existing branch, e.g. to review a PR/MR: `ws adopt <space> <repo> <branch>`.

Re-running any of these is safe; existing worktrees are reported and left
alone, with `base_mismatch` if they were started from another base. New
worktrees get `target/` and `node_modules/` copied from another worktree of
the repo; pass `--cold` to skip that.

Follow the repo's commit convention. Where release tooling parses
conventional commits, the commit type sets the version, not the branch name.

## Look

`ws list` shows every repo and space, `ws status <space>` one space. Both read
local refs only: remote state (`behind`, `upstream`) is as of each repo's
`fetched` time. `ws sync` refreshes it. `ahead` and `behind` count against
the worktree's `base`: its `--base`, else the default branch (`kind: default`).
A base that no longer exists shows `kind: gone` and counts against the default
branch. A repo's `state` is `cloned`, `not_cloned`, `empty` (origin has no
commits yet, nothing to start from) or `failed` (see its `error`).

## Clean up

1. `ws prune` fetches, then reports each worktree as one of:
   - `finished`: the work landed, in its base or the default branch. Removed by `--yes`.
   - `active`: safe, but not landed (`progress`: `no_commits` or `unmerged`). Left alone.
   - `kept`: removing it would lose work (`reason`). Leave it to whoever owns it.
2. Where an entry has `merge_check`, run its `command` (the forge CLI, `gh` or
   `glab`). It prints the head sha of each merged request from that branch. If
   the worktree's `head` is among them, the work landed: pass
   `merge_check.if_merged` in step 3.
3. `ws prune --yes [--merged <repo>=<sha>...]` removes spaces whose worktrees
   are all finished.
4. `ws drop <space> [--merged ...]` removes one space now, as far as nothing
   would be lost (open PRs/MRs included). Never pass `--force` unless the user
   asks for it: it discards work.

## Repos

- `ws sync`: fetch and fast-forward every default branch.
- `ws add <remote path> [--gitflow]`: add a repo (`group/project` or
  `owner/repo`, as the forge CLI shows it). `--gitflow` for repos
  that name branches `feature/` and `bugfix/`.
- `ws doctor`: git, forge reachability, workspace invariants.

The plugin's hook denies writes into `repos/` and raw `git worktree`
commands; the denial names the `ws` command to use.
