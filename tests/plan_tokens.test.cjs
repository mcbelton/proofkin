// Cases for the plan editor's tokenizer (ui/plan-text.js tokenize and typingAt): the parts
// of each plan line, for the colors, and what is typed at the caret, for the suggestions.
// tests/ui.rs runs this with node.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

// Loaded the way the page loads it: a classic script, in a context of its own.
const code = fs.readFileSync(path.join(__dirname, "..", "ui", "plan-text.js"), "utf8");
const planText = vm.runInNewContext(`${code}\n;planText`, {});

// Each part as type:text, with ! for a step name or claim id the parser refuses and ? for
// an option key it doesn't take.
function parts(text) {
  const tokens = planText.tokenize(text);
  tokens.forEach((t, i) => {
    assert.ok(t.from < t.to, `part ${i} of ${JSON.stringify(text)} is empty`);
    assert.ok(i === 0 || tokens[i - 1].to <= t.from, `parts of ${JSON.stringify(text)} overlap or are out of order`);
  });
  return tokens.map((t) => `${t.type}${t.invalid ? "!" : ""}${t.unknown ? "?" : ""}:${text.slice(t.from, t.to)}`).join(" ");
}

// "|" marks the caret; the result shows what is typed, the part a suggestion replaces in
// [brackets], and the rest of what typingAt says.
function typing(textWithCaret) {
  const pos = textWithCaret.indexOf("|");
  const text = textWithCaret.replace("|", "");
  const at = planText.typingAt(text, pos);
  if (!at) return null;
  const { what, from, to, typed, ...more } = at;
  assert.equal(typed, text.slice(from, pos), "typed is what is before the caret");
  const rest = Object.entries(more).map(([k, v]) => `${k}=${Array.isArray(v) ? v.join(",") : v}`);
  return [`${what} ${JSON.stringify(typed)}`, `${text.slice(0, from)}[${text.slice(from, to)}]${text.slice(to)}`, ...rest].join(" | ");
}

const partCases = [
  // Headers, with their values.
  ["track: #12", "header:track: issue:#12"],
  ["track: acme/app#7", "header:track: issue:acme/app#7"],
  ["track: ado:acme/shop#42", "header:track: issue:ado:acme/shop#42"],
  ["track: off", "header:track: value:off"],
  ["track: Fix the #3 crash", "header:track: text:Fix the issue:#3 text:crash"],
  ["track:", "header:track:"],
  ["tracker: acme/app\nretro: off\nresume: off\ndelegate: off",
    "header:tracker: value:acme/app header:retro: value:off header:resume: value:off header:delegate: value:off"],
  ["model: claude-sonnet-5.5\neffort: high\nkind: bug",
    "header:model: value:claude-sonnet-5.5 header:effort: value:high header:kind: value:bug"],
  ["about: Fix #4 for good", "header:about: text:Fix issue:#4 text:for good"],
  // Claims and their ids.
  ["claim: C-1 It works", "header:claim: claim:C-1 text:It works"],
  ["claim: .bad It works", "header:claim: claim!:.bad text:It works"],
  // Comments, even indented.
  ["// a note\n  // indented", "comment:// a note comment:// indented"],
  // Steps: name, after a,b, kind, target, using, options, what to do.
  ["fix after a,b @alice:app using claude verify=test,lint Fix it",
    "step:fix keyword:after step-ref:a step-ref:b target:@alice:app keyword:using value:claude option:verify= value:test,lint text:Fix it"],
  ["ok after fix approve @me claims=C-1,C-2 changes=1 Check it",
    "step:ok keyword:after step-ref:fix kind:approve target:@me option:claims= claim-ref:C-1 claim-ref:C-2 option:changes= value:1 text:Check it"],
  ["lead team #squad:app levels=2 Plan it", "step:lead kind:team target:#squad:app option:levels= value:2 text:Plan it"],
  ["p after a pr #qa:app reviewers=me draft=on Ship", "step:p keyword:after step-ref:a kind:pr target:#qa:app option:reviewers= value:me option:draft= value:on text:Ship"],
  ["a @workiq agent=sales:1 save=notes What did we decide?",
    "step:a target:@workiq option:agent= value:sales:1 option:save= value:notes text:What did we decide?"],
  ["send after ok @workiq apply=draft", "step:send keyword:after step-ref:ok target:@workiq option:apply= step-ref:draft"],
  // Issue references: issue=#N and in what to do.
  ["a @x issue=#12 Fix #7 and acme/app#8, not x#9 or #10a", "step:a target:@x option:issue= issue:#12 text:Fix issue:#7 text:and issue:acme/app#8 text:, not x#9 or #10a"],
  // Availability: now only after offline @peer; no options or text.
  ["p pause @x\ni offline @y now\nn online @x now", "step:p kind:pause target:@x step:i kind:offline target:@y kind:now step:n kind:online target:@x text:now"],
  // Every option key the parser takes is an option; an unknown key starts what to do.
  [`a @x ${planText.GRAMMAR.options.map((k) => `${k}=1`).join(" ")} Go`,
    `step:a target:@x ${planText.GRAMMAR.options.map((k) => `option:${k}= ${k === "issue" ? "issue" : k === "apply" ? "step-ref" : k.startsWith("claim") ? "claim-ref" : "value"}:1`).join(" ")} text:Go`],
  ["a @x verfy=test skill=adr Do it", "step:a target:@x option?:verfy= value:test text:skill=adr Do it"],
  ["a @x verify=test Do skill=adr", "step:a target:@x option:verify= value:test text:Do skill=adr"],
  ["a @x verify= Do", "step:a target:@x option:verify= text:Do"],
  // Words in the wrong place are what the parser reads them as.
  ["a Do it", "step:a text:Do it"],
  ["now @x Do it", "step!:now target:@x text:Do it"],
  ["@x Do it", "step!:@x text:Do it"],
  ["after @x Do it", "step:after target:@x text:Do it"],
  // Lines indented under a step or about: continue its text.
  ["a @x Do it\n  track: #3\n  b @y verify=test more\n\n  // kept\nb @y Next",
    "step:a target:@x text:Do it text:track: issue:#3 text:b @y verify=test more text:// kept step:b target:@y text:Next"],
  ["about: The plan\n  claim: C-1 not a claim\nclaim: C-2 A claim",
    "header:about: text:The plan text:claim: C-1 not a claim header:claim: claim:C-2 text:A claim"],
  ["  a @x Do\n  b @y Do", "step:a target:@x text:Do step:b target:@y text:Do"],
];

const typingCases = [
  // Who runs it, after @ or #, with the step's kind.
  ["a @|", 'target "@" | a [@] | kind=null | step=a'],
  ["a @bo| Do it", 'target "@bo" | a [@bo] Do it | kind=null | step=a'],
  ["a @bob:ap|p Do it", 'target "@bob:ap" | a [@bob:app] Do it | kind=null | step=a'],
  ["ok after a approve @|", 'target "@" | ok after a approve [@] | kind=approve | step=ok'],
  ["p after a pr #q|", 'target "#q" | p after a pr [#q] | kind=pr | step=p'],
  ["a |@bob Do", 'kind "" | a []@bob Do | step=a | after=true'],
  ["@b|", null],
  ["a @x Do it @b|", null],
  // What a line starts with: a header line or a step, in its only word or an empty line.
  ["|", 'line "" | []'],
  ["a @x Do\n|\nb @y Go", 'line "" | a @x Do\n[]\nb @y Go'],
  ["tr|", 'line "tr" | [tr]'],
  ["a @x Do\ncla|", 'line "cla" | a @x Do\n[cla]'],
  ["t|r", null],
  ["  tr|", null],
  ["s1|", null],
  ["a @x Do\n  |", null],
  // A step's kind after its name or the steps after names, before who runs it.
  ["a |", 'kind "" | a [] | step=a | after=true'],
  ["a ap|", 'kind "ap" | a [ap] | step=a | after=true'],
  ["a p| @x:f Ship", 'kind "p" | a [p] @x:f Ship | step=a | after=true'],
  ["b after a |", 'kind "" | b after a [] | step=b | after=false'],
  ["b after a te|", 'kind "te" | b after a [te] | step=b | after=false'],
  ["a pr |", null],
  ["a pr |@x:f", null],
  ["a Do it|", null],
  // An option's key: after who runs a step (and its options), in the first word of what to do.
  ["a @x |", 'key "" | a @x [] | step=a | kind=null'],
  ["a @x ver|", 'key "ver" | a @x [ver] | step=a | kind=null'],
  ["p after a pr @x:f d| Ship", 'key "d" | p after a pr @x:f [d] Ship | step=p | kind=pr'],
  ["a @x verify=test | Do", 'key "" | a @x verify=test [] Do | step=a | kind=null'],
  ["a @x using claude sk|", 'key "sk" | a @x using claude [sk] | step=a | kind=null'],
  ["a @x |Do it", 'key "" | a @x []Do it | step=a | kind=null | tail= '],
  ["a @x Do it|", null],
  ["a @x Do i|", null],
  ["a @x verfy=1 |", null],
  ["a @x using |", null],
  ["o offline @x |", null],
  ["o offline @x n|", null],
  // Issues after # in issue= and track:.
  ["a @x issue=#1| Do", 'issue "#1" | a @x issue=[#1] Do | key=issue'],
  ["a @x issue=| Do", 'issue "" | a @x issue=[] Do | key=issue'],
  ["track: #|", 'issue "#" | track: [#] | key=track'],
  ["track: acme/app#4|2", 'issue "acme/app#4" | track: [acme/app#42] | key=track'],
  ["track: Fix it|", null],
  ["track: |", null],
  // A known option's value after =: one of a list's values, or the whole value.
  ["a @x verify=te| Do", 'value "te" | a @x verify=[te] Do | key=verify | option=verify | listed='],
  ["a @x skills=adr,ap|i,docs Do", 'value "ap" | a @x skills=adr,[api],docs Do | key=skills | option=skill | listed=adr,docs'],
  ["a @x skill=adr,| Do", 'value "" | a @x skill=adr,[] Do | key=skill | option=skill | listed=adr'],
  ["a @x claims=| Do", 'value "" | a @x claims=[] Do | key=claims | option=claims | listed='],
  ["a @x agent=se| Do", 'value "se" | a @x agent=[se] Do | key=agent | option=agent'],
  ["a @x verif|y=test Do", null],
  ["a @x verfy=te| Do", null],
  ["a @x Do verify=te|", null],
  // A step name in after or apply=.
  ["b after |", 'step "" | b after [] | step=b | key=after | listed='],
  ["b after a,|", 'step "" | b after a,[] | step=b | key=after | listed=a'],
  ["b after a,c|d,e @x Do", 'step "c" | b after a,[cd],e @x Do | step=b | key=after | listed=a,e'],
  ["send @workiq apply=dr|", 'step "dr" | send @workiq apply=[dr] | step=send | key=apply | listed='],
  // Not on a step's own line: continuations, comments, claims and other headers.
  ["a @x Do\n  b @|", null],
  ["// a @|", null],
  ["claim: C-1 @|", null],
  ["model: |", null],
];

let failed = 0;
for (const [text, want] of partCases) {
  const got = parts(text);
  if (got !== want) {
    failed++;
    console.error(`parts of ${JSON.stringify(text)}\n  got:  ${got}\n  want: ${want}`);
  }
}
for (const [text, want] of typingCases) {
  const got = typing(text);
  if (got !== want) {
    failed++;
    console.error(`typing at ${JSON.stringify(text)}\n  got:  ${got}\n  want: ${want}`);
  }
}

// The grammar's lists drive the line kinds: each header is a header, each kind a kind.
for (const key of planText.GRAMMAR.headers) {
  assert.match(parts(`${key}: x`), new RegExp(`^header:${key}: `), key);
}
for (const kind of planText.GRAMMAR.kinds) {
  assert.match(parts(`s ${kind} @x`), new RegExp(`^step:s kind:${kind} target:@x$`), kind);
}
for (const name of planText.GRAMMAR.reserved) {
  assert.match(parts(`${name} @x Do`), new RegExp(`^step!:${name} `), name);
}

if (failed) {
  console.error(`${failed} plan tokenizer cases failed`);
  process.exitCode = 1;
} else {
  console.log(`ok: ${partCases.length} plan line part cases, ${typingCases.length} caret cases`);
}
