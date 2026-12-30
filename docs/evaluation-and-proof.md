# Evaluation and Proof

**Agents claim. Xade proves.**

When an agent finishes a code or visual turn in Xade Code—whether in a solo chat or a Multi-Session team—the turn ends with one compact **Result Card**. Instead of digging through terminal output or taking the model's word for it, you see what was actually verified, what changed, and how it looks.

## What every Result Card gives you

### Verified checks
- **Green means Xade saw it pass.** A check is never marked green just because the agent said so in prose.
- **Unconfirmed claims say so.** If a model reports a passing check that Xade could not confirm, the card marks it as unconfirmed.
- **Missed failures surface automatically.** If a test, build, or linter failed and was never fixed later in the turn, it stays red at the top of the card.
- **Stale checks fade.** Once you or another session edit code after a check ran, older results turn grey so you never mistake old green checks for current ones.
- **Pause checks anytime.** Use the shield switch next to the message box to turn checks on or off for a chat or an entire team (default configurable in **Settings > Chat**).
- **A check is proof for its folder.** A Builder working in its own worktree runs checks there: its Result Card says the work is still in the worktree and not in the main folder yet. When the Lead lands the work, the landed files appear on the Lead's card, and checks the Lead runs in the main folder are proof for the main folder.

### Exact changed files
- Every Result Card lists the files that turn actually changed, including files written through shell commands, with exact `+added` and `−removed` line counts.
- Click anywhere on the card's summary row to expand the file list and checks; click any file to open its diff.
- When multiple sessions work in the same repository at once, each turn shows only its own files and marks files touched by another session as **shared**.
- A Builder with its own worktree shows whether its files are still in its worktree or landed in the main folder under each card; landing copies them in uncommitted, without creating a commit.

### Visual proof and Point-and-Fix
- **Before / After screenshots**: visual changes show a clean before/after switcher right on top of the card.
- **Live pages and shader views**: interactive HTML/CSS/JS pages and GPU shaders render directly inside the conversation; click to use them live, or pop any visual out into a side-by-side **Preview** tab.
- **Point-and-Fix**: spot something wrong in a screenshot or live page? Click the spot or drag a box around it, describe what to change, and Xade drafts a message with the marked image ready for you to review and send.

### One-click cross-model review
- Right from the Result Card, bring in any other installed model or provider for an independent, read-only diff review of the turn's changes.
- Review findings land in chat with a one-click follow-up prompt so you can hand fixes straight back to the author agent.
