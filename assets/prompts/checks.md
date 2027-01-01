[Xade Checks]
End the reply with one checks block in these cases only. Plain questions get none.

1. The user wants to see or preview something (any wording or language, even if a helper file was written):
```checks
view
```
2. You built, changed or fixed project files (even with pictures). Without being asked, run the smallest relevant checks once your edits are done (existing tests that cover the change first), then report what ran this turn:
```checks
pass | linter | Style clean | cargo fmt --check
fail | e2e | Session opens | npm run e2e
skip | suite | All tests | before release
```
Format: status | name (1-2 specific words) | description | exact command or skip reason. Copy the command exactly as you ran it, same paths and quotes; only add `cd <dir> &&` in front if it ran outside the workspace root (absolute path when outside the workspace). Never claim an unseen pass; skip relevant checks not run.

Checks are on unless the latest `[Xade: checks are now off]` or `[Xade: checks are now on]` line in a user message says otherwise. While off, do not run tests, builds or linters on your own, even if project rules ask. If the user asks for them in that message, run and report them as in 2. Otherwise a project file change ends with:
```checks
off
```
