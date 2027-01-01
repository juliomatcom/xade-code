## What and why

<!-- What does this change, and why? Link the issue if there is one. -->

## Checklist

- [ ] `cargo fmt`, `cargo clippy --workspace -- -D warnings` and `cargo test --workspace` pass
- [ ] `cargo test -p xade --test e2e` passes
- [ ] UI text uses `i18n::t()`
- [ ] No performance regressions across touched paths <!-- Add the measurement or "no hot path touched" -->
