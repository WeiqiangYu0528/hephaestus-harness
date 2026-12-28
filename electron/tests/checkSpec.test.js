import test from "node:test";
import assert from "node:assert/strict";
import { inspectBox, permittedResource, validateCheck } from "../src/checkSpec.js";

test("local page checks require an explicit isolated development address", () => {
  const input = { url:"http://localhost:5173/",name:"sessions",role:"navigation",check:"edges",click:"" };
  const app = "http://127.0.0.1:4555/";
  assert.deepEqual(validateCheck(input,app), input);
  for (const url of ["https://example.org", "http://127.0.0.1:4555", "http://localhost:4555/", "http://localhost:5173/?token=foo",
    "http://localhost:5173/#access", "http://localhost.evil/", "file:///tmp/example", "http://user@127.0.0.1:5173", "http://127.1:5173"]) {
    assert.throws(() => validateCheck({...input,url},app));
  }
  assert.ok(permittedResource("http://localhost:5173",input.url+"app.css","GET"));
  assert.equal(permittedResource("http://localhost:5173",input.url,"POST"),false);
  assert.equal(permittedResource("http://localhost:5173","http://localhost:5174/a","GET"),false);
  assert.equal(permittedResource("http://localhost:5173","ws://localhost:5173","GET"),false);
});

test("an image cannot make a hidden, padded, short or empty element pass", () => {
  assert.equal(inspectBox([0,0,250,0,250,800,0,800],1280,800,"edges").passed,true);
  for (const quad of [[0,1,250,1,250,800,0,800], [6,0,250,0,250,800,6,800], [0,0,250,0,250,799,0,799], [0,0,0,0,0,800,0,800], []]) {
    assert.equal(inspectBox(quad,1280,800,"edges").passed,false);
  }
  assert.equal(inspectBox([-50,10,-5,10,-5,16,-50,16],1280,800,"visible").passed,false);
});
