// Every backoff, timeout, threshold and ladder step this client defines lives HERE and nowhere
// else, so Global Constraint 8 ("constants cite provenance") is auditable by reading one file —
// mirroring `crates/core/src/config.rs` and its test `every_constant_has_a_provenance_comment`
// (`crates/core/src/config.rs:115-158`). Each constant added here must carry a `PROVENANCE:`
// comment naming the harness, incident, or measurement it came from; where none exists, the
// comment says `PROVENANCE: NONE.` and explains the bound (`config.rs:42-48`'s precedent).
//
// The reconnect ladder (R1-R8) lands in Task 9 and will be the first NUMERIC constant this file
// holds, with its own `every_constant_has_a_provenance_comment`-style test.
//
// `DATA_ATTRIBUTES` below is not a provenance-bearing threshold (Constraint 8 is about backoff
// budgets and timeouts), but it is exactly the kind of thing Constraint 8's surrounding rule --
// "one auditable module, not scattered files" -- exists for: Task 7 declares this contract
// ONCE (spec §10.3 mechanism 3), and every later task that adds a `data-turn`/`data-echo`/
// `data-approval`/`data-seq-high` value extends the same object rather than inventing a new
// attribute name somewhere else in the tree. `ui/App.tsx` is the only place these are written to
// the DOM; Task 8's Playwright suite is the only reader that matters (they are also what
// accessibility needs, per this task's own text).
/** PROVENANCE: NONE -- these are attribute NAMES, not tuned values; there is nothing to
 * measure. The names themselves are dictated by the plan text (web-client-plan.md Task 7),
 * not chosen here. */
export const DATA_ATTRIBUTES = {
  /** The connection supervisor's state (`ConnectionStatus["type"]`). */
  connection: "data-conn",
  /** The reconnect attempt count -- `0` outside `reconnecting` (`attemptsOf`). */
  attempts: "data-attempts",
  /** The running turn's status. Static `"idle"` until session/turn state exists (Task 10+). */
  turn: "data-turn",
  /** The local echo of the most recently sent message. Static `"none"` until turn submission
   * exists (Task 10+). */
  echo: "data-echo",
  /** The pending approval prompt, if any. Static `"none"` until approvals exist (a later
   * task). */
  approval: "data-approval",
  /** The highest `Seq` this client has applied. Static `"0"` until a chat log/projection
   * exists (a later task). */
  seqHigh: "data-seq-high",
} as const;
