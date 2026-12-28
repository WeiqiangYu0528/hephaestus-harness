import { describe, expect, it } from "vitest";

import { addedTest } from "./TestComparison";

const diff = (path: string, body: string) => [
  `diff --git a/${path} b/${path}`, `--- a/${path}`, `+++ b/${path}`, "@@ -1,2 +1,5 @@", body,
].join("\n");

describe("suggestions from a captured patch", () => {
  const file = "rooms/test_reservations.py";
  it("only suggests a single added test in the selected file", () => {
    const patch = diff(file, "     def test_before(self):\n+    def test_new(self):\n+        pass") +
      "\n" + diff("test_other.py", "+def test_other():");
    expect(addedTest(patch, file)).toBe("test_new");
    expect(addedTest(patch, "test_other.py")).toBe("test_other");
    expect(addedTest(patch, "other.py")).toBeNull();
  });
  it("leaves ambiguous, moved and edited definitions blank", () => {
    expect(addedTest(diff(file, "+def test_a():\n+def test_b():"), file)).toBeNull();
    expect(addedTest(diff(file, "-def test_a():\n+def test_a(self):"), file)).toBeNull();
    expect(addedTest(diff(file, " def test_a():\n+    assert 1"), file)).toBeNull();
  });
  it("skips Rust helpers without a test attribute", () => {
    const path = "tests/rooms.rs";
    expect(addedTest(diff(path, "+fn helper() {}\n+#[test]\n+fn back_to_back() {}"), path)).toBe("back_to_back");
  });
});
