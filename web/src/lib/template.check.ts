// Self-check for the sample-variable helpers: npm run check
import assert from "node:assert/strict"
import { placeholders, sampleVars } from "./template"

assert.deepEqual(placeholders("{{a}} {{ b.c }}", "{{a}}", "{{ never closed"), ["a", "b.c"])
assert.deepEqual(sampleVars(["first_name", "b.c", "b.d"]), { first_name: "First name", b: { c: "C", d: "D" } })
console.log("template.check ok")
