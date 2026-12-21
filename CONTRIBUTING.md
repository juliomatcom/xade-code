# Contributing

Thanks for helping. Xade is **simple, opinionated and really fast**; changes that keep it that way are the easiest to merge.

**Project focus:** Xade prioritizes **Teams and cross-provider interaction**—making teams of agents across different providers plan, build, review, share memory, and hand off work together as nowhere else. We do not aim to keep pace with every individual provider CLI's standalone features; provider adapters stay lean around shared primitives.

1. For anything bigger than a small fix, open an issue first so we can agree on the approach.
2. Fork, branch from `main`, and keep the change focused.
3. Read [`wiki-llm/index.md`](wiki-llm/index.md) and [`wiki-llm/conventions.md`](wiki-llm/conventions.md) for the architecture and the project rules.
4. Before opening a pull request, make sure these pass:
   - `cargo fmt`
   - `cargo clippy --locked --workspace --all-targets -- -D warnings`
   - `cargo test --workspace`
   - `cargo test -p xade --test e2e`
5. Open a pull request using the template. By contributing you agree your work is released under the [MITNC-1.0 license](LICENSE).

UI text goes through `i18n::t()`; see the conventions page.
