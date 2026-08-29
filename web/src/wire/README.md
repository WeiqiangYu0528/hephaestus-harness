# `wire/`

The only place a wire shape is named: `ts-rs`-generated types (`wire/generated/`, committed,
Task 4) plus the frame codec and the exhaustiveness kit (Task 5). May import nothing outside
this directory — no other local layer, per `web-client-plan.md` Global Constraint 14 (as
corrected: no *cross-layer* imports, since the generated files legitimately import each other).
