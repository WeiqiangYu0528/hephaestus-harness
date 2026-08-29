// Global Constraint 16(b): the tail of every residual `switch` over a closed set (a) already
// makes a total record for. Reachable only if a variant is added to the underlying union
// without adding a corresponding `case` -- TypeScript then narrows the switch's residual type
// to something other than `never`, and the CALL to `assertNever` fails to typecheck, not the
// call inside it. `codec.test.ts`'s `assertNever` fixture pins the negative with a
// `@ts-expect-error` on exactly that call.
//
// If this is ever actually reached at runtime -- a JSON payload the codec's own validation let
// through despite an unhandled discriminant -- throwing loudly is the honest failure mode.
// Silently returning would be "ignore the frame", which Global Constraint 6 forbids for a
// decoded frame with an unknown discriminant: an unknown shape means a peer this client should
// not trust, not a case to shrug off.
export function assertNever(value: never): never {
  throw new Error(`assertNever: unreachable case reached with value ${JSON.stringify(value)}`);
}
