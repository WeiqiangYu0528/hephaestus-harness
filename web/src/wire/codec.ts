// The ONE place a raw NDJSON line off the wire is turned into a typed value (Global Constraint
// 14's `wire/` row). Generated types (`wire/generated/`) are erased at runtime -- they check
// nothing on their own, which is the whole reason this file exists. Decoding IS validating
// (spec §3.4 rule 3): every branch below is a real runtime check grounded in either a
// generated `kinds.ts` census array or an explicit field-shape test, never a blind `as` cast of
// an untrusted blob onto a wire type. `decodeFrame` returns a tagged result and never throws --
// `codec.test.ts`'s property test proves the second half over a corpus of mutated frames.
//
// Validation depth, and the one open item this leaves (see the coordinator report): the outer
// envelope (the `method` vs. `result`/`error` branch server-crate.md §5.1 calls out) and every
// discriminant this file can check against a real generated census array (`SURFACE_KINDS`,
// `JOURNAL_KINDS`, `NOTIFICATION_METHODS`) are validated by VALUE. Nested closed sets that
// `kinds.ts` carries no census array for at all -- `Response`'s `"type"` tag, `RpcError.data`'s
// `"kind"` tag, `ContentBlock`/`Delta`/`ToolOutcome`/`ShadowOp` -- are validated only for shape
// (an object with the right kind of tag field), not for closed membership: there is nothing
// generated to check that membership against without hand-writing a second copy of a variant
// list this codebase does not otherwise duplicate. Global Constraint 16(a) names `Response` and
// `ErrorData` as sets later tasks build total records over; that record's own runtime census
// (16(d)) is where an unknown `Response`/`ErrorData` variant becomes visible, the same way an
// unknown `SurfaceEvent`/`JournalEvent` variant is caught here.
import type { ApprovalId } from "./generated/ApprovalId";
import type { ApprovalPrompt } from "./generated/ApprovalPrompt";
import type { Event } from "./generated/Event";
import type { JsonRpcNotification } from "./generated/JsonRpcNotification";
import type { JsonRpcResponse } from "./generated/JsonRpcResponse";
import type { QuestionId } from "./generated/QuestionId";
import type { QuestionOption } from "./generated/QuestionOption";
import type { QuestionPrompt } from "./generated/QuestionPrompt";
import type { RequestId } from "./generated/RequestId";
import type { Response } from "./generated/Response";
import type { RpcError } from "./generated/RpcError";
import type { TurnId } from "./generated/TurnId";
import type { TurnProgress } from "./generated/TurnProgress";
import type { SessionId } from "./generated/SessionId";
import { JOURNAL_KINDS, NOTIFICATION_METHODS, SURFACE_KINDS } from "./generated/kinds";

/** A line that did not decode. Rendered as an error banner, never dropped (Constraint 6). */
export interface BadFrame {
  readonly type: "bad_frame";
  /** The raw line, verbatim, so the banner (and a bug report) can show exactly what arrived. */
  readonly raw: string;
  /** Human-readable: what specifically was wrong. */
  readonly detail: string;
}

/** The codec's tagged result. Never a throw, never a cast (this task's own Done criterion). */
export type DecodedFrame =
  | { readonly type: "notification"; readonly value: JsonRpcNotification }
  | { readonly type: "reply"; readonly value: JsonRpcResponse }
  | BadFrame;

const NOTIFICATION_METHOD_SET: ReadonlySet<string> = new Set(NOTIFICATION_METHODS);

function badFrame(raw: string, detail: string): BadFrame {
  return { type: "bad_frame", raw, detail };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isSessionIdShaped(value: unknown): value is SessionId {
  return typeof value === "string" && value.length > 0;
}

function counter(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function isTurnId(value: unknown): value is TurnId {
  return counter(value) && value <= 0xffffffff;
}

export function isGoalView(value: unknown): value is import("./generated/GoalView").GoalView {
  return isRecord(value) && typeof value.objective === "string" && typeof value.detail === "string" &&
    (value.effort === null || typeof value.effort === "string") &&
    isTurnId(value.start) && isTurnId(value.turn) && value.start <= value.turn &&
    counter(value.attempt) && counter(value.max_attempts) && value.attempt > 0 &&
    value.attempt <= value.max_attempts && value.max_attempts <= 20 &&
    Array.isArray(value.checks) && value.checks.length <= 8 && value.checks.every((c) => typeof c === "string") &&
    typeof value.status === "string" && ["running", "paused", "blocked", "exhausted", "complete"].includes(value.status);
}

export function isTeamLimits(value: unknown): value is import("./generated/TeamLimits").TeamLimits {
  return isRecord(value) && counter(value.max_calls) && value.max_calls >= 4 && value.max_calls <= 48 &&
    counter(value.slots) && value.slots >= 1 && value.slots <= 4 &&
    (value.max_tokens === null || (counter(value.max_tokens) && value.max_tokens > 0)) &&
    (value.max_seconds === null || (counter(value.max_seconds) && value.max_seconds > 0));
}

function isTeamStats(value: unknown): boolean {
  return isRecord(value) && isTeamLimits(value.limits) && counter(value.calls) && counter(value.tools) &&
    counter(value.active_ms) && typeof value.waiting === "boolean" &&
    (value.tokens === null || counter(value.tokens)) &&
    (value.blocked === null || typeof value.blocked === "string") &&
    (value.continuation === null || (isRecord(value.continuation) &&
      isTurnId(value.continuation.turn) && typeof value.continuation.resume === "boolean"));
}

function isTeamWork(value: unknown): boolean {
  return isRecord(value) && (value.access === "inspect" || value.access === "edit") &&
    (value.review === undefined || (typeof value.review === "string" &&
      ["no_changes", "changes_requested", "check_failed", "incomplete", "untested", "reviewed"].includes(value.review))) &&
    Array.isArray(value.tasks) && value.tasks.every((t: unknown) => isRecord(t) &&
      counter(t.id) && typeof t.title === "string" && typeof t.done === "boolean" &&
      (t.owner === null || t.owner === "analyst" || t.owner === "reviewer")) &&
    Array.isArray(value.actions) && value.actions.every((a: unknown) => isRecord(a) &&
      typeof a.tool === "string" && typeof a.subject === "string" &&
      (a.result === null || typeof a.result === "string"));
}

function isTeamSnapshot(value: Record<string, unknown>): boolean {
  return (value.mode === "centralized" || value.mode === "swarm" || value.mode === "hybrid") &&
    Array.isArray(value.steps) && value.steps.length > 0 && value.steps.length <= 8 &&
    value.steps.every((step: unknown) => isRecord(step) &&
      typeof step.phase === "string" && ["plan", "work", "review", "synthesize"].includes(step.phase) &&
      typeof step.member === "string" && ["lead", "analyst", "reviewer"].includes(step.member) &&
      (step.stats === undefined || isTeamStats(step.stats)) &&
      (step.work === undefined || isTeamWork(step.work)) &&
      (step.report === null || typeof step.report === "string") &&
      Array.isArray(step.sent) && step.sent.every((m: unknown) => Array.isArray(m) && m.length === 2 &&
        typeof m[0] === "string" && typeof m[1] === "string"));
}

export function isTeamRun(value: unknown): value is import("./generated/TeamRunView").TeamRunView {
  return isRecord(value) && isTeamSnapshot(value) && counter(value.id) && counter(value.turn) &&
    typeof value.goal === "string" && typeof value.session === "string" && typeof value.status === "string" &&
    ["running", "completed", "failed", "stopped"].includes(value.status);
}

function isProgress(value: unknown): value is TurnProgress {
  if (!isRecord(value)) return false;
  if (value.kind === "team") return isTeamSnapshot(value);
  if (value.kind === "ollama") return counter(value.request) && typeof value.loaded === "boolean";
  return value.kind === "files" && counter(value.through) && counter(value.omitted) &&
    Array.isArray(value.files) && value.files.length <= 64 && value.files.every((file: unknown) =>
      isRecord(file) && typeof file.path === "string" &&
      (file.previous_path === null || typeof file.previous_path === "string") &&
      typeof file.status === "string" && ["added", "modified", "deleted", "renamed", "copied", "type_changed"].includes(file.status) &&
      (file.added === null || counter(file.added)) && (file.removed === null || counter(file.removed)));
}

function isApprovalIdShaped(value: unknown): value is ApprovalId {
  return typeof value === "number" && Number.isInteger(value);
}

function isApprovalPromptShaped(value: unknown): value is ApprovalPrompt {
  return (
    isRecord(value) &&
    // BUG FOUND DURING TASK 13 (this codec accepted no consumer of `approval/request` before
    // now, so this branch had never actually been exercised end to end): `call` is a
    // `ToolCallId` (`wire/generated/ToolCallId.ts`'s `string & { brand }`), not a number --
    // `ApprovalId` is the numeric one. The wrong check silently turned every real
    // `approval/request` frame into a `BadFrame` that nothing renders yet (Constraint 26: a
    // defect in an already-landed file, fixed here because it makes this task's own deliverable
    // structurally non-functional, and reported in the completion report rather than left for a
    // reviewer to rediscover).
    typeof value.call === "string" &&
    typeof value.name === "string" &&
    "args" in value &&
    typeof value.summary === "string" &&
    (value.check_mismatch === undefined ||
      (isRecord(value.check_mismatch) && typeof value.check_mismatch.cwd === "string" &&
        Array.isArray(value.check_mismatch.commands) && value.check_mismatch.commands.length > 0 &&
        value.check_mismatch.commands.every((command) => typeof command === "string"))) &&
    typeof value.policy === "string"
  );
}

/** `QuestionId` is a branded `number`, the `ApprovalId` shape. */
function isQuestionIdShaped(value: unknown): value is QuestionId {
  return typeof value === "number" && Number.isInteger(value);
}

function isQuestionOptionShaped(value: unknown): value is QuestionOption {
  return isRecord(value) && typeof value.label === "string" && "description" in value && (value.description === null || typeof value.description === "string");
}

/** One `QuestionPrompt` as `question/request` carries it. `header` and `description` are
 * `Option<String>` on the Rust side and arrive as `null` when absent, never as a missing key. */
function isQuestionPromptShaped(value: unknown): value is QuestionPrompt {
  return (
    isRecord(value) &&
    typeof value.question === "string" &&
    "header" in value &&
    (value.header === null || typeof value.header === "string") &&
    Array.isArray(value.options) &&
    value.options.every(isQuestionOptionShaped) &&
    typeof value.multiple === "boolean"
  );
}

/** `Response` carries no generated census array (see the file header) -- shape only: a
 * non-empty string `"type"` tag, the one thing every variant shares. */
function isResponseShaped(value: unknown): value is Response {
  return isRecord(value) && typeof value.type === "string" && value.type.length > 0;
}

/** `RpcError` itself IS fully specified here (it is not a variant set, just a record) --
 * `code`/`message` are required, `data` is validated only for null-or-object (see the file
 * header: `ErrorData`'s own `"kind"` tag has no census array to check membership against). */
function isRpcErrorShaped(value: unknown): value is RpcError {
  return (
    isRecord(value) &&
    typeof value.code === "number" &&
    typeof value.message === "string" &&
    (!("data" in value) || value.data === null || isRecord(value.data))
  );
}

/** Whether `value` is an object carrying a `"type"` field present in `kinds` -- the mechanism
 * behind this task's test (4): an unknown discriminant is named in the returned detail, never
 * silently accepted. Shared by the `SurfaceEvent` and `JournalEvent` checks below since both
 * are `{ "type": string, ...fields }` unions with a `kinds.ts` census array. */
function discriminantProblem(value: unknown, kinds: readonly string[], label: string): string | undefined {
  if (!isRecord(value)) {
    return `${label} is not an object`;
  }
  const tag = value.type;
  if (typeof tag !== "string") {
    return `${label} has no string \`type\` field`;
  }
  if (!kinds.includes(tag)) {
    return `unknown ${label} discriminant: ${JSON.stringify(tag)}`;
  }
  return undefined;
}

/** `EventBody = { surface: SurfaceEvent } | { journal: JournalEvent }` (externally tagged by
 * which key is present, spec §3.1). Returns a problem string, or `undefined` when the body is
 * one of the two shapes and its nested discriminant is a known one. */
function eventBodyProblem(body: unknown): string | undefined {
  if (!isRecord(body)) {
    return "event.body is not an object";
  }
  if ("surface" in body) {
    return discriminantProblem(body.surface, SURFACE_KINDS, "SurfaceEvent");
  }
  if ("journal" in body) {
    return discriminantProblem(body.journal, JOURNAL_KINDS, "JournalEvent");
  }
  return "event.body has neither `surface` nor `journal`";
}

function isEventShaped(value: unknown): value is Event {
  return (
    isRecord(value) &&
    "seq" in value &&
    typeof value.session === "string" &&
    "at" in value &&
    eventBodyProblem(value.body) === undefined
  );
}

/** `RequestId = bigint | string` (`generated/RequestId.ts`) -- but `JSON.parse` never produces
 * a JS `bigint` (JSON has no bigint literal), so a wire id serialized as a JSON number always
 * arrives here as a plain `number`. Converted to a real `bigint` so an id decoded off the wire
 * compares correctly (`===`) against an id minted by `runtime/connection.ts`'s counter, which
 * must therefore also mint `bigint`s (Task 6). Values above `Number.MAX_SAFE_INTEGER` have
 * already lost precision inside `JSON.parse` itself before this function ever sees them --
 * a limitation of carrying a `u64` over JSON at all, not one this codec introduces; every id
 * this client ever mints or reads back is a small sequential counter, nowhere near that bound.
 * Returns `undefined` for a value that is neither shape, so the caller can tell "absent/invalid"
 * apart from "valid null" without a cast. */
function normalizeId(value: unknown): RequestId | null | undefined {
  if (value === null) {
    return null;
  }
  if (typeof value === "string") {
    return value;
  }
  if (typeof value === "number" && Number.isInteger(value)) {
    return BigInt(value);
  }
  return undefined;
}

function decodeNotification(raw: string, parsed: Record<string, unknown>): DecodedFrame {
  const method = parsed.method;
  if (typeof method !== "string" || !NOTIFICATION_METHOD_SET.has(method)) {
    return badFrame(raw, `unknown notification method: ${JSON.stringify(method)}`);
  }
  const params = parsed.params;
  if (!isRecord(params)) {
    return badFrame(raw, `${method} params is not an object`);
  }

  // Exhaustive over `NOTIFICATION_METHODS` (checked above against the generated array) -- a
  // notification method landing in `kinds.ts` without a corresponding branch here is this file's
  // own maintenance debt, not a silent pass-through: it would fall through every `if` below to
  // the final `badFrame`.
  if (method === "stream/event") {
    if (!isSessionIdShaped(params.session)) {
      return badFrame(raw, "stream/event params.session is not a string");
    }
    const problem = eventBodyProblem(isRecord(params.event) ? params.event.body : undefined);
    if (!isRecord(params.event) || problem !== undefined) {
      return badFrame(raw, problem ?? "stream/event params.event is not an object");
    }
    if (!isEventShaped(params.event)) {
      return badFrame(raw, "stream/event params.event malformed");
    }
    const value: JsonRpcNotification = {
      jsonrpc: "2.0",
      method: "stream/event",
      params: { session: params.session, event: params.event },
    };
    return { type: "notification", value };
  }

  if (method === "turn/progress") {
    const { session, turn, progress } = params;
    if (!isSessionIdShaped(session) || !isTurnId(turn) || !isProgress(progress)) {
      return badFrame(raw, "turn/progress params malformed");
    }
    return { type: "notification", value: { jsonrpc: "2.0", method, params: { session, turn, progress } } };
  }

  if (method === "approval/request") {
    if (!isApprovalIdShaped(params.approval) || !isSessionIdShaped(params.session) || !isApprovalPromptShaped(params.request)) {
      return badFrame(raw, "approval/request params malformed");
    }
    const value: JsonRpcNotification = {
      jsonrpc: "2.0",
      method: "approval/request",
      params: { approval: params.approval, session: params.session, request: params.request },
    };
    return { type: "notification", value };
  }

  if (method === "approval/resolved") {
    if (!isApprovalIdShaped(params.approval) || !isSessionIdShaped(params.session)) {
      return badFrame(raw, "approval/resolved params malformed");
    }
    const value: JsonRpcNotification = {
      jsonrpc: "2.0",
      method: "approval/resolved",
      params: { approval: params.approval, session: params.session },
    };
    return { type: "notification", value };
  }

  if (method === "question/request") {
    if (!isQuestionIdShaped(params.question) || !isSessionIdShaped(params.session) || !Array.isArray(params.questions) || !params.questions.every(isQuestionPromptShaped)) {
      return badFrame(raw, "question/request params malformed");
    }
    const value: JsonRpcNotification = {
      jsonrpc: "2.0",
      method: "question/request",
      params: { question: params.question, session: params.session, questions: params.questions },
    };
    return { type: "notification", value };
  }

  if (method === "question/resolved") {
    if (!isQuestionIdShaped(params.question) || !isSessionIdShaped(params.session)) {
      return badFrame(raw, "question/resolved params malformed");
    }
    const value: JsonRpcNotification = {
      jsonrpc: "2.0",
      method: "question/resolved",
      params: { question: params.question, session: params.session },
    };
    return { type: "notification", value };
  }

  return badFrame(raw, `notification method recognized by NOTIFICATION_METHODS but not decoded: ${method}`);
}

function decodeReply(raw: string, parsed: Record<string, unknown>): DecodedFrame {
  if (!("id" in parsed)) {
    return badFrame(raw, "reply is missing its `id` field");
  }
  const id = normalizeId(parsed.id);
  if (id === undefined) {
    return badFrame(raw, `malformed id: ${JSON.stringify(parsed.id)}`);
  }

  const hasResult = "result" in parsed;
  const hasError = "error" in parsed;
  if (hasResult === hasError) {
    // Both, or neither -- `JsonRpcResponse` is `{jsonrpc, id} & ({result} | {error})`, exactly
    // one of the two. This branch is unreachable from `decodeFrame`'s own caller (it only
    // routes here when at least one of `result`/`error` is present), kept as a direct guard
    // anyway so this function stays correct if ever called from a second place.
    return badFrame(raw, "reply must carry exactly one of `result` or `error`");
  }

  if (hasResult) {
    if (!isResponseShaped(parsed.result)) {
      return badFrame(raw, `result is not a tagged Response object: ${JSON.stringify(parsed.result)}`);
    }
    const value: JsonRpcResponse = { jsonrpc: "2.0", id, result: parsed.result };
    return { type: "reply", value };
  }

  if (!isRpcErrorShaped(parsed.error)) {
    return badFrame(raw, `error is not a well-formed RpcError: ${JSON.stringify(parsed.error)}`);
  }
  const value: JsonRpcResponse = { jsonrpc: "2.0", id, error: parsed.error };
  return { type: "reply", value };
}

/** Turns one raw NDJSON line into a tagged, never-thrown result. */
export function decodeFrame(raw: string): DecodedFrame {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (error) {
    return badFrame(raw, `invalid JSON: ${error instanceof Error ? error.message : String(error)}`);
  }

  if (!isRecord(parsed)) {
    return badFrame(raw, "frame is not a JSON object");
  }
  if (parsed.jsonrpc !== "2.0") {
    return badFrame(raw, `unexpected jsonrpc version: ${JSON.stringify(parsed.jsonrpc)}`);
  }

  const hasMethod = "method" in parsed;
  const hasResult = "result" in parsed;
  const hasError = "error" in parsed;

  // server-crate.md §5.1's client guidance, verbatim: branch on the presence of a `"method"`
  // key BEFORE decoding either shape. A frame naming both `method` and `result`/`error` is not
  // a coin flip toward either interpretation -- it is a malformed frame (this task's test (3)).
  if (hasMethod && (hasResult || hasError)) {
    return badFrame(raw, "frame carries both `method` and `result`/`error` -- not a valid ServerMessage");
  }
  if (hasMethod) {
    return decodeNotification(raw, parsed);
  }
  if (hasResult || hasError) {
    return decodeReply(raw, parsed);
  }
  return badFrame(raw, "frame is neither a notification (`method`) nor a reply (`result`/`error`)");
}
