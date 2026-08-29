# `projection/`

The chat projection and the sanitizer — pure, no React, no IO. May import `wire/` only, per
`web-client-plan.md` Global Constraint 14. Forbidden from importing `react` (enforced by
`check_boundaries.py`'s second half).
