// The web console's search fold (console.js) against the cases the server's
// api::fold and the TV app pass (testdata/search_fold.txt):
//   node crates/httpd/tests/console_fold.js
"use strict";
const fs = require("fs");
const path = require("path");
const vm = require("vm");

const read = (name) => fs.readFileSync(path.join(__dirname, "..", name), "utf8");
const window = {};
vm.runInNewContext(read("src/web_ui/assets/console.js"), {
  window,
  document: { documentElement: { lang: "en" } },
  addEventListener() {},
  Intl,
});
const unescape = (text) => text.replace(/\\u([0-9a-fA-F]{4})/g, (_, code) => String.fromCharCode(parseInt(code, 16)));

let cases = 0;
let failed = 0;
for (const line of read("testdata/search_fold.txt").split("\n")) {
  const tab = line.indexOf("\t");
  if (tab < 0) continue;
  const text = unescape(line.slice(0, tab));
  const want = unescape(line.slice(tab + 1));
  const got = window.seedpipe.fold(text);
  cases += 1;
  if (got !== want) {
    failed += 1;
    console.error(`${JSON.stringify(text)}: got ${JSON.stringify(got)}, want ${JSON.stringify(want)}`);
  }
}
if (failed || cases < 20) {
  console.error(`${failed} of ${cases} cases failed`);
  process.exit(1);
}
console.log(`console fold: ${cases} cases pass`);
