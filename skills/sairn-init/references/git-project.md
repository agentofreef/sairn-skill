# Prepare the Git project

1. Confirm the exact project directory with its owner. Do not use `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, or Git configuration overrides. In an existing checkout, `git -C "$PROJECT_ROOT" rev-parse --show-toplevel` must match its physical path, with a real `.git` directory. Stop for a nested path, linked worktree, bare repository, unexpected error, or ongoing Git operation. Leave a valid existing repository and its attached committed branch alone.
2. If the project is a confirmed standalone directory with no Git metadata in it, its ancestors, or embedded repos, ask its owner to initialize it and then recheck the project path. Do not run `git init` yourself: initialization can trigger inherited hooks. Never suggest initializing a home directory or a broad parent folder.
3. Need a project-local Git identity for human commits? The Human can set `git -C "$PROJECT_ROOT" config --local user.name 'YOUR NAME'` and `git -C "$PROJECT_ROOT" config --local user.email 'YOUR EMAIL OR NOREPLY ADDRESS'`. Do not change global Git email, credential helpers, remotes, or signing. For a synthetic baseline, the command below uses a one-off identity instead.
4. Only if the owner approves, `HEAD` is unborn, there are no refs, and the index is verified empty, create an empty baseline. Leave it for the owner if there are staged entries or any `hook.*` entries in the effective Git configuration; `core.hooksPath` alone does not block config-defined hooks. Do not clear the index or change hook configuration. Review files manually before any later commit of real content. Keep `.env`, `jcode.env`, tokens, and private logs outside Git.

   ```sh
   (
     set -eu
     hook_status=0
     git -C "$PROJECT_ROOT" config --includes --name-only --get-regexp '^hook\.' >/dev/null || hook_status=$?
     test "$hook_status" -eq 1
     entries=$(git -C "$PROJECT_ROOT" -c core.fsmonitor=false ls-files --cached)
     test -z "$entries"
     git -C "$PROJECT_ROOT" -c core.hooksPath=/dev/null -c core.fsmonitor=false \
       -c 'user.name=SAIRN Setup' -c user.email=setup@sairn.invalid \
       commit --allow-empty --only --no-gpg-sign -m 'Initialize SAIRN workspace'
   )
   ```

5. Verify `git -C "$PROJECT_ROOT" branch --show-current` returns the intended local branch and `git -C "$PROJECT_ROOT" rev-parse --verify 'HEAD^{commit}'` returns its commit. Do not push. An empty baseline does not share files or grant the Agent workspace access. Enroll an Agent only as a separate, explicitly authorized operation.
