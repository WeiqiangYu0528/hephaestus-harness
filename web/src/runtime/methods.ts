// web-client-plan.md Task 18: the protocol-coverage checklist, from both ends (spec §10.4, as
// amended by Amendment 3). `crates/tui/tests/end_to_end.rs:1082-1099` asserts SET EQUALITY over
// a thirteen-method list for the REPL/TUI; this client's own list is different in both
// directions (Amendment 3's own table), and the ruling is stronger than set equality: it is a
// PARTITION. `SLOT_BOUND ∪ CONTROL ∪ NEVER` must equal `REQUEST_METHODS` (`wire/generated/
// kinds.ts`, itself sourced from `Request::METHODS`, `crates/protocol/src/request.rs`), and the
// three buckets must be pairwise disjoint -- strictly stronger than set equality, because it
// breaks the day a method is ADDED to the protocol without anyone deciding which bucket it goes
// in (items 7/8's `blob/put`/`blob/get`/`session/delete` are exactly that: each one a decision,
// not a default, per this module's own `partitionInvariants` catching an unbucketed addition --
// `blob/put`/`blob/get` were decided into NEVER at Task 18, then RE-DECIDED into SLOT_BOUND at
// item 7/batch G2 once paste-to-attach gave this client a real caller for one of the two;
// `session/delete` was decided into NEVER at Task 18 the same way, then RE-DECIDED into
// SLOT_BOUND at item 8's UI half, 2026-09-19, once the sidebar's own delete affordance gave this
// client a real caller for it too).
import { REQUEST_METHODS } from "../wire/generated/kinds";

/** PROVENANCE: NONE -- not a measured value, a closed list (Amendment 3's own table, RE-BUCKETED
 * gui.md §8 item 7, batch G2, again for item 9, diffs-plan.md Task 11, and again for compaction,
 * compaction-plan.md Task 12, once more for docs/design/websearch.md's key field, and once more for
 * the MCP-in-Settings spec's `mcp/servers`): the methods reachable from a client code path that
 * occupy the SINGLE in-flight ordinary slot (Global Constraint 7) -- `initialize` (the connection
 * handshake, `runtime/connection.ts`), `models/list` + `session/list` + `session/create` +
 * `stream/subscribe` (the entry sequence, `runtime/entry.ts`), `session/resume` +
 * `stream/unsubscribe` + `session/close` + `turn/submit` (the switch/new/close/submit chains,
 * `runtime/reducer.ts`), `blob/put` (paste-to-attach,
 * `runtime/reducer.ts`'s `paste_image` case: measured client-side, sent on the ordinary slot
 * exactly like every other SLOT_BOUND method here, no new bypass) + `blob/get` (bucketed here on
 * the SAME reasoning as `blob/put` -- it rides the identical protocol shape and slot -- even
 * though THIS client never actually emits it: `runtime/blobs.ts`'s `GET /blob/{hash}` HTTP
 * accelerator owns the read path instead, Ruling B3a. `methods.test.ts`'s own layer-1 walk
 * carves this one exception out of its "reaches every SLOT_BOUND member" assertion, by name,
 * rather than silently passing), `turn/diff` (diffs.md §6.3, `runtime/reducer.ts`'s
 * `fetch_turn_diff` case), and NOW `turn/compact` (compaction.md §6.4, `runtime/reducer.ts`'s
 * `compact` case, the `/compact` command's own request). `turn/diff` and `turn/compact` are
 * bucketed here and NOT in `CONTROL` deliberately, for the identical reason stated once: the
 * three `CONTROL` methods bypass the slot because an approval that waited for it would deadlock
 * on the `turn/submit` occupying it (web-client.md §4.3) -- neither a `turn/diff` fetch nor a
 * `turn/compact` request has that shape. For `turn/diff`, nothing on the server blocks waiting
 * for a client to ask for a diff. For `turn/compact`, compaction.md §6.4 states the same thing
 * in its own words: nothing on the server blocks waiting for a client to ask for a compaction,
 * so there is no deadlock for a bypass to solve -- `turn/compact` is not one of the three control
 * methods (`approval/respond`, `turn/steer`, `turn/interrupt`), so a `Compact` frame arriving
 * mid-turn is simply deferred by `ControlInbox` and served in arrival order after the turn ends
 * (server-crate.md §6.4.4), exactly like any other ordinary request. §4.4's own event ordering
 * (`TurnEnded` -> the `WorkspaceSnapshotted` manifest, on the notification path that has no slot
 * at all -> the `turn/submit` reply that frees THIS slot) is what makes bucketing `turn/diff`
 * here cost nothing in practice: the manifest is already on screen by the time the slot frees for
 * a user to click "View diff" at all.
 *
 * `skill/list` (skills.md §10.2, skills-plan.md Task 11): bucketed here for the identical
 * reasoning as `turn/diff`/`turn/compact` -- it rides the ordinary in-flight slot like every
 * other read, and has none of the deadlock shape that puts a method in `CONTROL` (nothing on
 * the server blocks waiting for a client to ask for a skill list). No client code path sends
 * it yet (the composer's `/` menu is Task 16's own job), so `methods.test.ts`'s layer-1 walk
 * carves it out by name, the same way it already does for `blob/get`/`turn/diff`/
 * `turn/compact`.
 *
 * `log/events` (observability.md §4.7, observability-plan.md Task 5): RE-BUCKETED here from
 * `NEVER`, in the identical shape `blob/put`/`blob/get`/`turn/compact` already went through --
 * the trace pane's `Session log ⤓` button pages `log/events` from `Seq(0)` client-side
 * (`runtime/reducer.ts`'s `export_session_log` case and its own `awaiting_log_export` chain).
 * Not `CONTROL`: nothing on the server blocks waiting for a client to ask for a log page, so
 * there is no deadlock shape for a bypass to solve -- the identical reasoning `turn/diff`/
 * `turn/compact` already state, restated a fourth time. Its capability is
 * `Capability::EventStream`, already served and already required by `stream/subscribe`, so no
 * capability changes and none is added. `methods.test.ts`'s layer-1 walk carves this one out by
 * name too (a session-lifecycle walk with no export button click in it never drives it),
 * alongside `blob/get`/`turn/diff`/`turn/compact`/`skill/list`.
 *
 * `session/delete` (gui.md §8 item 8's UI half, landed 2026-09-19): RE-BUCKETED here from
 * `NEVER`, the sixth method to go through this exact shape. The sidebar's own delete affordance
 * (`ui/Sidebar.tsx`'s `data-session-delete` row control) sends it on the ordinary slot from the
 * `delete_session` case (`runtime/reducer.ts`); reused for the "show hidden" toggle's own
 * `session/list` re-fetches too, but the method THIS row names is `session/delete` itself,
 * bucketed for the identical reasoning `turn/diff`/`turn/compact`/`log/events` each already
 * state: nothing on the server blocks waiting for a client to ask for a session to be hidden, so
 * there is no deadlock for a bypass to solve and `CONTROL` is the wrong bucket. Its capability is
 * `Capability::Sessions`, already served and already required by `session/close`/`session/list`,
 * so no capability changes and none is added. `methods.test.ts`'s layer-1 walk drives it
 * directly (unlike `blob/get`/`turn/diff`/`turn/compact`/`skill/list`/`log/events`, which it
 * carves out by name): a session-lifecycle walk that creates a second session and deletes it is
 * exactly the shape that test already exercises for close, extended by one more step.
 *
 * `session/setMode` (permission-modes-plan.md Task 5/8, permission-modes.md §6.1, §6.2): the
 * seventh method to go through this exact shape. Bucketed here rather than `CONTROL` for the
 * identical reasoning `turn/diff`/`turn/compact`/`log/events`/`session/delete` each already
 * state -- this file's own rule at the top (`:32-34`) is that `CONTROL` exists ONLY for the
 * deadlock where the server blocks waiting on a client's answer, and nothing blocks on a mode
 * change: `dispatch_set_mode` appends and answers `Response::ModeSet` synchronously, the same
 * ordinary-request shape `turn/compact` already has. The chip that sends it
 * (permission-modes-plan.md Task 9) is a later task's own file list, not this one's, but the
 * method itself reaches the wire the moment Task 4/5 land, so it must be bucketed now or the
 * partition below fails the moment it runs. `methods.test.ts`'s layer-1 walk drives it directly,
 * the same way it now drives `session/delete`.
 *
 * `websearch/key` (docs/design/websearch.md, 2026-10-03; `Request::WebsearchKey`, PROTOCOL_VERSION
 * 23 -> 24): the eighth method to go through the re-bucketing shape, and the second to enter
 * `NEVER` as a brand-new method and leave it in a later commit (`blob/put`/`blob/get` are the
 * first). It entered `NEVER` because nothing sent it yet; the Settings sheet's "Web search" key
 * field is its sender (`runtime/reducer.ts`'s `websearch_key` case: `status` when the sheet opens,
 * `set` from Save, `clear` from Remove), so it moves here in the same commit. Bucketed here rather
 * than `CONTROL` for the identical reasoning `turn/diff`/`turn/compact`/`session/setMode` each
 * already state: the daemon answers all three actions synchronously from its credentials file and
 * nothing on the server blocks waiting for a client's answer, so there is no deadlock for a bypass
 * to solve. Its capability is `Capability::Models` (the standing the other session-less,
 * deployment-scoped method has), already served and already required by `models/list`, so no
 * capability changes and none is added. `methods.test.ts`'s layer-1 walk drives it directly,
 * the same way it drives `session/setMode`.
 *
 * `mcp/servers` (the MCP-in-Settings spec, 2026-10-05; `Request::McpServers`, PROTOCOL_VERSION
 * 24 -> 25): the ninth method to go through the re-bucketing shape, and the third to enter `NEVER`
 * as a brand-new method and leave it in a later commit (`blob/put`/`blob/get` and `websearch/key`
 * are the first two). It entered `NEVER` because nothing sent it yet; the Settings sheet's "MCP
 * servers" group is its sender (`runtime/reducer.ts`'s `mcp_servers` case: `list` when the sheet
 * opens, `save` from the form, `remove` from a row's confirmed Remove), so it moves here in the same
 * commit. Bucketed here rather than `CONTROL` for the identical reasoning `websearch/key` states:
 * the daemon answers all three actions synchronously from a file in its state directory and
 * nothing on the server blocks waiting for a client's answer, so there is no deadlock for a bypass
 * to solve. Its capability is `Capability::Models`, already served and already required by
 * `models/list` and `websearch/key`, so no capability changes and none is added. It shares the
 * ordinary slot with `websearch/key` and the Settings sheet asks both questions when it opens, so
 * the reducer lets a `list` wait for the key row's reply instead of refusing it
 * (`runtime/reducer.ts`'s `sendMcpServers`). `methods.test.ts`'s layer-1 walk drives it directly,
 * the same way it drives `websearch/key`.
 *
 * `approval/remembered` (the T2a brief, 2026-10-06, `Request::RememberedApprovals`,
 * PROTOCOL_VERSION 26 -> 27; the T2b brief, same day): the tenth method to go through the
 * re-bucketing shape, and the fourth to enter `NEVER` as a brand-new method and leave it in a later
 * commit (`blob/put`/`blob/get`, `websearch/key` and `mcp/servers` are the first three). It entered
 * `NEVER` because nothing sent it yet; the Settings sheet's "Remembered approvals" section is its
 * sender (`runtime/reducer.ts`'s `remembered_approvals` case: `list` when the sheet opens, `remove`
 * from a row's confirmed Remove), so it moves here in the same commit. Bucketed here rather than
 * `CONTROL` for the identical reasoning `mcp/servers` states: the daemon answers both actions
 * synchronously from its pin store and nothing on the server blocks waiting for a client's answer,
 * so there is no deadlock for a bypass to solve (the name starts with `approval/`, but it is not
 * `approval/respond`: no turn is parked on it, and it names no session). Its capability is
 * `Capability::Approvals`, which the reducer does not gate on -- a daemon that does not serve it
 * refuses the request, and the refusal is the section's own notice. It shares the ordinary slot
 * with `websearch/key` and `mcp/servers`, and the Settings sheet asks all three questions when it
 * opens, so the reducer lets its `list` wait behind the other two instead of refusing it
 * (`runtime/reducer.ts`'s `sendRememberedApprovals`). `methods.test.ts`'s layer-1 walk drives it
 * directly, the same way it drives `mcp/servers`.
 *
 * `session/fork` and `workspace/undoRestore` (the T1b brief, 2026-10-06; `Request::ForkSession` and
 * `Request::UndoRestore`, PROTOCOL_VERSION 27 -> 28; the T1c brief, same day): the eleventh and
 * twelfth methods to be bucketed, and the first two to be bucketed WITH their senders in the commit
 * that brought them to the web client -- no stop in `NEVER` (the generated `kinds.ts` named them
 * before this client could send either). The senders are `runtime/reducer.ts`'s `fork_session` case
 * (the message actions' "Fork from here", the header's "Fork session" and the rewind dialog's Rewind)
 * and its `undo_restore` case (the restore banner's Undo and Redo). Both are bucketed here rather than
 * `CONTROL` for the identical reasoning `mcp/servers` states: the daemon answers each synchronously
 * (a rewind runs `git` on its dispatch thread and then answers, as the per-turn snapshot does) and
 * nothing on the server blocks waiting for a client's answer, so there is no deadlock for a bypass to
 * solve. Their capabilities are `Capability::Sessions` and `Capability::Diffs`, both already served
 * and already required by `session/setMode` and `turn/diff`, so no capability changes and none is
 * added. They share the ordinary slot with every request above and are refused, never queued, when
 * it is busy (`runtime/reducer.ts`'s `forkRefusal`). `methods.test.ts`'s layer-1 walk drives both
 * directly, the same way it drives `approval/remembered`. */
export const SLOT_BOUND = [
  "initialize",
  "models/list",
  "session/create",
  "session/list",
  "session/resume",
  "session/close",
  "session/delete",
  "session/setMode",
  "stream/subscribe",
  "stream/unsubscribe",
  "turn/submit",
  "team/submit",
  "goal/submit",
  "blob/put",
  "blob/get",
  "turn/diff",
  "turn/compact",
  "skill/list",
  "log/events",
  "websearch/key",
  "mcp/servers",
  "approval/remembered",
  "session/fork",
  "workspace/undoRestore",
] as const;

/** PROVENANCE: NONE -- not a measured value, a closed list (Amendment 3's own table): the
 * methods that ride `Effect.send_control` (`runtime/effects.ts`) rather than the ordinary slot
 * -- they never touch it, by construction (Global Constraint 7), and are proven end to end
 * against a controls-bearing server by `runtime/steering.test.ts` and `runtime/
 * approvals.test.ts` rather than by this module's own layer-1 walk (which only claims the
 * SLOT_BOUND eleven, minus `blob/get` by name -- see `SLOT_BOUND`'s own doc -- mirroring
 * `end_to_end.rs`'s own "amended twice" note: a control method is structurally excluded from the
 * slot-bound measurement by matching on the effect VARIANT, not the method string).
 *
 * `question/respond` (the ask_user spec, 2026-10-06; `Request::QuestionResponse`, PROTOCOL_VERSION
 * 25 -> 26) is the fourth, and it is here for the reason `approval/respond` is: the turn is parked
 * inside the `ask_user` tool call waiting for this very request, so one queued behind the
 * `turn/submit` that occupies the ordinary slot would never be sent and the question would wait
 * out its timeout. The server treats it as a control method too -- it names no session and is
 * answered while a turn runs. `runtime/slot.ts`'s `isControlMethod` is the second list this
 * addition touches: it is what routes the reply back as a `control_reply`.
 * Local diagnostics also bypass the ordinary slot so a cold load or a
 * comparison cannot delay the next prompt or consume its reply. */
export const CONTROL = ["goal/control", "team/activity", "team/mode", "turn/preview", "session/search", "models/warm", "turn/compare", "approval/respond", "question/respond", "turn/steer", "turn/interrupt"] as const;

/** PROVENANCE: NONE -- not a measured value, a closed list (Amendment 3's own table): every
 * `Request::METHODS` entry no web-client code path ever reaches. `log/append` is absent from
 * both this list and the wire itself is NOT the reason it is here -- it is absent because
 * Constraint 3 forbids a wire-only client from minting event drafts (the fallback `say` arm the
 * TUI keeps is a `NOT_PORTED` row, `notported/tables.ts`). `blob/put`/`blob/get` moved OUT of
 * this bucket in batch G2 (gui.md §8 item 7) -- see `SLOT_BOUND`'s own doc for where they landed
 * and why blob/get moved even though this client still never calls it directly. `turn/compact`
 * moved OUT of this bucket at compaction-plan.md Task 12 (compaction.md §6.4, §9.1 item 1) -- it
 * used to read "plus `turn/compact`, which has no path in ANY client yet"; that clause is
 * deleted here because the `/compact` command (`runtime/reducer.ts`'s `compact` case) is now
 * that path. `session/delete` moved OUT of this bucket at gui.md §8 item 8's UI half
 * (2026-09-19) -- it used to read "gui.md §8 item 8 -- deliberately after this client"; that
 * clause is deleted here because this IS that later client work, and the sidebar's own delete
 * row (`ui/Sidebar.tsx`) is now that path. See `SLOT_BOUND`'s own doc for each re-bucketing's
 * full reasoning -- the partition mechanism being used exactly as designed, six times over now,
 * the way the `blob/put`/`blob/get` row first set the precedent for.
 *
 * `log/eventsBySeq` and `log/context` STAY here, deliberately, with their reason UNCHANGED --
 * this is what keeps `log/events`'s own move (see `SLOT_BOUND`'s own doc, observability.md §4.7,
 * observability-plan.md Task 5) a re-bucketing rather than an erosion of the ruling. The three
 * were originally one clause -- "the other three inspectors (`log/events`, `log/eventsBySeq`,
 * `log/context`) are absent because spec §6.4 dropped them and cli-crate.md §4.1 keeps the REPL
 * as the conformance tool" -- and that reason is answered on its own terms for `log/events`
 * alone, in three parts (observability.md §4.7): (1) §6.4 dropped the three *inspectors*, and
 * the trace pane's export is not one -- it renders no raw event, no frame, no request body; what
 * moves is not "the log becomes browsable," it is "the log becomes savable," a `/export`
 * affordance with its own separate (and by now stale) §6.4 row (Amendment 3). (2) The REPL keeps
 * the conformance job untouched -- cli-crate.md §4.1's claim is not contested by this move.
 * (3) This is a re-bucketing, the exact shape `blob/put`/`blob/get`/`turn/compact` each already
 * went through -- the partition stays a partition, still pairwise disjoint, still equal to
 * `REQUEST_METHODS`. `log/eventsBySeq` and `log/context` have no affordance of their own making
 * either argument for them, so they stay exactly where they were, for exactly the reason they
 * always were.
 *
 * `websearch/key` (docs/design/websearch.md, 2026-10-03) entered here as a brand-new method,
 * decided into `NEVER` only because no web-client code path sent it yet, and moved OUT of this
 * bucket with its sender, the Settings sheet's key field -- see `SLOT_BOUND`'s own doc for where it
 * landed and why. The clause that used to end this paragraph ("until then no client can reach it,
 * and the key it carries has no client-side home at all") is deleted with it: the key has still
 * no client-side home, by design -- `runtime/webSearchKey.ts` explains why -- but the method now
 * has a client path.
 *
 * `mcp/servers` (the MCP-in-Settings spec, 2026-10-05; `Request::McpServers`, PROTOCOL_VERSION
 * 24 -> 25) entered here as a brand-new method, decided into `NEVER` only because no web-client
 * code path sent it yet, and moved OUT of this bucket with its sender, the Settings sheet's "MCP
 * servers" group -- see `SLOT_BOUND`'s own doc for where it landed and why, the third time this
 * bucket has held a new method for exactly one task (`blob/put`/`blob/get`, `websearch/key`). The
 * clause that used to end this paragraph ("until then no client can reach it, and the secret values
 * it carries have no client-side home at all") is deleted with it: the values have still no
 * client-side home, by design -- `runtime/mcpServers.ts` explains why -- but the method now has a
 * client path. What is left here is the three `log/*` methods no client path reaches.
 *
 * `approval/remembered` (the T2a brief, 2026-10-06; `Request::RememberedApprovals`,
 * PROTOCOL_VERSION 26 -> 27) entered here as a brand-new method, decided into `NEVER` only because
 * no web-client code path sent it yet, and moved OUT of this bucket with its sender, the Settings
 * sheet's "Remembered approvals" section (the T2b brief) -- see `SLOT_BOUND`'s own doc for where it
 * landed and why, the fourth time this bucket has held a new method for exactly one task
 * (`blob/put`/`blob/get`, `websearch/key`, `mcp/servers`). What is left here is the three `log/*`
 * methods no client path reaches. */
export const NEVER = ["log/append", "log/eventsBySeq", "log/context"] as const;

/** The whole bucket set, keyed by name -- one place both `partitionInvariants()` and a test
 * fixture walk to check an arbitrary bucket assignment against an arbitrary universe. */
export type BucketName = "SLOT_BOUND" | "CONTROL" | "NEVER";

export interface PartitionCheck {
  /** Every method that landed in MORE than one bucket, and which ones -- an entry here is what
   * makes the union fail to be a partition (buckets not pairwise disjoint). */
  readonly overlaps: readonly { readonly method: string; readonly buckets: readonly string[] }[];
  /** Every method in `universe` that landed in NO bucket at all -- naming it is the point (Task
   * 18's own "Tests first" list, item 3: "naming it, because that message is the one a future
   * implementer reads"). */
  readonly unbucketed: readonly string[];
  /** Every bucketed method that is NOT actually in `universe` -- a bucket naming a typo'd or
   * removed method would otherwise silently narrow what the partition actually covers (mirrors
   * `end_to_end.rs`'s own belt-and-braces: "`repl_only` itself must name real protocol
   * methods"). */
  readonly phantom: readonly string[];
}

/** Checks an arbitrary `buckets` assignment against an arbitrary `universe` for the two
 * failure modes a partition (as opposed to a mere set equality) must rule out: overlap (a
 * method in more than one bucket) and omission (a `universe` method in no bucket), plus the
 * belt-and-braces phantom check (a bucket naming something outside `universe` at all). Generic
 * over both arguments -- not hard-coded to `SLOT_BOUND`/`CONTROL`/`NEVER`/`REQUEST_METHODS` --
 * so `methods.test.ts` can prove each failure mode is actually CAUGHT (not vacuous) against a
 * synthetic fixture, the same "prove, do not assert" discipline `constants.test.ts`'s own
 * `missingProvenance` fixtures already use, before trusting the one call below that checks the
 * REAL production data. */
export function checkPartition(buckets: Readonly<Record<string, readonly string[]>>, universe: readonly string[]): PartitionCheck {
  const bucketsOf = new Map<string, string[]>();
  for (const [bucketName, methods] of Object.entries(buckets)) {
    for (const method of methods) {
      const existing = bucketsOf.get(method);
      if (existing === undefined) {
        bucketsOf.set(method, [bucketName]);
      } else {
        existing.push(bucketName);
      }
    }
  }

  const overlaps = [...bucketsOf.entries()]
    .filter(([, names]) => names.length > 1)
    .map(([method, names]) => ({ method, buckets: names }));

  const universeSet = new Set(universe);
  const unbucketed = universe.filter((method) => !bucketsOf.has(method));
  const phantom = [...bucketsOf.keys()].filter((method) => !universeSet.has(method));

  return { overlaps, unbucketed, phantom };
}

/** The real production partition: `SLOT_BOUND ∪ CONTROL ∪ NEVER` against `REQUEST_METHODS`
 * (spec §10.4's Ruling, quoted in this module's header doc). Clean (`overlaps`/`unbucketed`/
 * `phantom` all empty) is the assertion Task 18 exists to keep true. */
export function partitionInvariants(): PartitionCheck {
  return checkPartition({ SLOT_BOUND, CONTROL, NEVER }, REQUEST_METHODS);
}

/** The union of `SLOT_BOUND` and `CONTROL` -- what a real wire session may legitimately emit
 * (layer 2's own assertion, `web/tests/e2e/coverage.spec.ts`: the `--method-log`'s set must be
 * a subset of exactly this union, "the same property proven on the wire rather than in the
 * reducer"). Exported rather than recomputed at each call site so the Playwright spec and this
 * module's own tests read the identical set. */
export function reachableOnTheWire(): ReadonlySet<string> {
  return new Set<string>([...SLOT_BOUND, ...CONTROL]);
}
