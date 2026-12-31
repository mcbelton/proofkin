// Cases for the plan editor (ui/plan-text.js): its palette, the plan check's fixes and the
// builder's model. tests/ui.rs runs this with node.
// "|" marks the cursor before a click; the result shows the selection in [brackets].
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

// Loaded the way the page loads it: a classic script, in a context of its own.
const code = fs.readFileSync(path.join(__dirname, "..", "ui", "plan-text.js"), "utf8");
const planText = vm.runInNewContext(`${code}\n;planText`, {});
const defaults = { target: "@worker:repo", check: "test" };
const { ERRORS } = planText;

function show(plan, change) {
  if (change.error) return `error: ${change.error}`;
  const out = plan.slice(0, change.from) + change.insert + plan.slice(change.to);
  const [start, end] = change.select;
  return `${out.slice(0, start)}[${out.slice(start, end)}]${out.slice(end)}`;
}
const cursor = (text) => [text.replace("|", ""), text.indexOf("|")];
const part = (text, value) => {
  const [plan, pos] = cursor(text);
  return show(plan, planText.addPart(plan, pos, value, defaults));
};
const line = (text, what, given = defaults) => {
  const [plan, pos] = cursor(text);
  return show(plan, planText.addLine(plan, pos, what, given));
};
const fixed = (text, edits) => planText.applyFix(text, edits);
/// Plan `text` after `change` edits its first step in the builder's model.
const edited = (text, change) => {
  const plan = planText.parsePlan(text);
  change(plan.steps[0]);
  return planText.formatPlan(plan).text;
};
const EXPECT = "a @x expect=^(DONE|OK),\\d{1,3}=<b>,,$ Do it";

const cases = [
  // expect='s pattern (#4569) is one value, whatever commas and = it has.
  ["Builder keeps an expected answer as written", edited(EXPECT, () => {}), EXPECT],
  ["An expected answer is read whole",
    planText.valuesOf(planText.parseStep(EXPECT), "expect").join(" and "), "^(DONE|OK),\\d{1,3}=<b>,,$"],
  ["Changing another option keeps the expected answer",
    edited(EXPECT, (s) => planText.setValues(s, "timeout", "1h")), EXPECT.replace(" Do it", " timeout=1h Do it")],
  ["An expected answer with commas is set whole",
    edited("a @x expect=OK Do it", (s) => planText.setValues(s, "expect", "a,,b")), "a @x expect=a,,b Do it"],
  ["A skill clicked beside an expected answer keeps it", part("a @x expect=^OK,,\\d{1,3}$ Do it|", "skill=adr"),
    "a @x expect=^OK,,\\d{1,3}$ skill=adr Do it[]"],
  ["Only a model step has an expected answer",
    ["a @x Do", "a @x access=read Do", "a approve @me Do", "a team #q:app Do", "a pr @x:app Do", "a @workiq Do"]
      .map((l) => planText.takesOption(planText.parseStep(l), "expect")).join(),
    "true,true,false,false,false,false"],
  ["Builder preserves a run's retrospective opt-out",
    planText.formatPlan(planText.parsePlan("retro: off\na @x Do it")).text,
    "retro: off\n\na @x Do it"],
  ["A retrospective line in a continuation is task text",
    planText.formatPlan(planText.parsePlan("a @x Do it\n  retro: off")).text,
    "a @x Do it\n  retro: off"],
  ["Builder preserves the automatic resume opt-out",
    planText.formatPlan(planText.parsePlan("resume: off\na @x Do it")).text,
    "resume: off\n\na @x Do it"],
  ["Builder preserves both sign-off delegation opt-outs",
    planText.formatPlan(planText.parsePlan("delegate: off\nok approve @me delegate=off Review")).text,
    "delegate: off\n\nok approve @me delegate=off Review"],
  ["A delegate header inside a step stays task text",
    planText.formatPlan(planText.parsePlan("a @x Do it\n  delegate: off")).text,
    "a @x Do it\n  delegate: off"],
  ["Builder preserves where checks CI also runs go",
    planText.formatPlan(planText.parsePlan("checks: auto\na @x Do it")).text,
    "checks: auto\n\na @x Do it"],
  // Skills clicked in an empty plan start a step, then add up.
  ["skill in an empty plan", part("|", "skill=adr"), "step1 @worker:repo skill=adr [What to do]"],
  ["a second skill", part("step1 @worker:repo skill=adr |What to do", "skill=api-contract"),
    "step1 @worker:repo skill=adr,api-contract [What to do]"],
  ["the same skill again", part("step1 @worker:repo skill=adr What| to do", "skill=adr"),
    "step1 @worker:repo skill=adr [What to do]"],
  ["a line that starts with options", part("skill=adr skill=api-contract|", "skill=code-review"),
    "step1 @worker:repo skill=adr,api-contract,code-review [What to do]"],
  // Options go before what to do, wherever the cursor is.
  ["option after the task text", part("fix @alice:app verify=test Make it work|", "skill=implement-change"),
    "fix @alice:app verify=test skill=implement-change Make it work[]"],
  ["option after using", part("fix @alice:app using claude Make| it work", "verify=lint"),
    "fix @alice:app using claude verify=lint Make it work[]"],
  ["one-value option replaced", part("fix @alice:app verify=test attempts=2 Do| it", "attempts=3"),
    "fix @alice:app verify=test attempts=3 Do it[]"],
  ["topic placeholder selected", part("fix @alice:app Do it|", "save=topic"), "fix @alice:app save=[topic] Do it"],
  ["indentation kept", part("  fix @x d|o", "skill=s"), "  fix @x skill=s do[]"],
  // Who runs it replaces who did; a sign-off is by a person.
  ["who runs it replaced", part("fix @alice:app verify=test Do| it", "@bob:web"), "fix @bob:web verify=test Do it[]"],
  ["plain words become what to do", part("Fix the login bug|", "@bob:web"), "step1 @bob:web Fix the login bug[]"],
  ["sign-off by the peer", part("ok after fix approve @me claims=C-1 Approve| it", "@carol:app"),
    "ok after fix approve @carol claims=C-1 Approve it[]"],
  ["no squad sign-off", part("ok approve @me Approve| it", "#qa"), `error: ${ERRORS.squadSignoff}`],
  ["no checks on a sign-off", part("ok approve @me Approve| it", "verify=test"), `error: ${ERRORS.signoffOption}`],
  ["no Microsoft 365 search on a sign-off", part("ok approve @me Approve| it", "workiq=all"),
    `error: ${ERRORS.signoffOption}`],
  ["workiq sources go before what to do", part("a @x Do| it", "workiq=email"), "a @x workiq=email Do it[]"],
  ["workiq sources add up", part("a @x workiq=email Do| it", "workiq=files,teams"),
    "a @x workiq=email,files,teams Do it[]"],
  ["the same workiq source again", part("a @x workiq=email Do| it", "workiq=email"), "a @x workiq=email Do it[]"],
  ["workiq=all replaces the sources", part("a @x workiq=email,files Do| it", "workiq=all"), "a @x workiq=all Do it[]"],
  ["a source replaces workiq=all", part("a @x workiq=all Do| it", "workiq=email"), "a @x workiq=email Do it[]"],
  ["workiq in a plan comes back as it was",
    planText.formatPlan(planText.parsePlan("a @x workiq=email,files verify=test Do it")).text,
    "a @x workiq=email,files verify=test Do it"],
  ["no agent on a sign-off", part("ok approve @me Approve| it", "agent=sec"), `error: ${ERRORS.signoffOption}`],
  // @workiq: the plan's own agent asks Microsoft 365; the answer is context, never proof.
  ["@workiq replaces who runs it", part("a @x Do| it", "@workiq"), "a @workiq Do it[]"],
  ["@workiq has no folder", part("a @x Do| it", "@workiq:app"), "a @workiq Do it[]"],
  ["a Work IQ agent id on @workiq", part("a @workiq Do| it", "agent=sales-agent:v1.2@acme"),
    "a @workiq agent=sales-agent:v1.2@acme Do it[]"],
  ["no checks on @workiq", part("a @workiq Do| it", "verify=test"), `error: ${ERRORS.workiqOption}`],
  ["no claims on @workiq", part("a @workiq Do| it", "claims=C-1"), `error: ${ERRORS.workiqOption}`],
  ["no skills on @workiq", part("a @workiq Do| it", "skill=adr"), `error: ${ERRORS.workiqOption}`],
  ["no MCP servers on @workiq", part("a @workiq Do| it", "mcp=docs"), `error: ${ERRORS.workiqOption}`],
  ["no search option on @workiq", part("a @workiq Do| it", "workiq=all"), `error: ${ERRORS.workiqOption}`],
  ["no @workiq for a step with checks", part("a @x verify=test Do| it", "@workiq"), `error: ${ERRORS.workiqOption}`],
  ["no @workiq sign-off", part("ok approve @me Approve| it", "@workiq"), `error: ${ERRORS.workiqKind}`],
  ["after and save fit @workiq", part("a @workiq save=notes Do| it", "after b"), "a after b @workiq save=notes Do it[]"],
  ["@workiq in a plan comes back as it was",
    planText.formatPlan(planText.parsePlan("a @workiq agent=sales:1 save=t What did we decide?")).text,
    "a @workiq agent=sales:1 save=t What did we decide?"],
  ["the builder says what a @workiq step can't have",
    planText.needs(planText.parsePlan("a @workiq claims=C-1 What did we decide?")).map((n) => n.message).join("|"),
    ERRORS.workiqOption],
  // @workiq apply=STEP makes the Microsoft 365 changes STEP proposed, once you signed them off.
  ["a step that makes changes comes back as it was",
    planText.formatPlan(planText.parsePlan("send after ok @workiq apply=draft")).text, "send after ok @workiq apply=draft"],
  ["a step that makes changes needs no words",
    planText.needs(planText.parsePlan("draft @x Draft\nok after draft approve @me Send them?\nsend after ok @workiq apply=draft"))
      .map((n) => n.message).join("|"), ""],
  ["a step that starts from other work doesn't become @workiq", part("b after a @x apply=a Do| it", "@workiq"),
    `error: ${ERRORS.workiqApply}`],
  ["one agent per step", part("a @x agent=old Do| it", "agent=new"), "a @x agent=new Do it[]"],
  // after: once, in its place, never on the step itself.
  ["after in its place", part("a @x do\nb @x Do| it", "after a"), "a @x do\nb after a @x Do it[]"],
  ["after adds up", part("a @x do\nb after a @x Do| it", "after c"), "a @x do\nb after a,c @x Do it[]"],
  ["no waiting for itself", part("a @x Do| it", "after a"), `error: ${ERRORS.ownStep("a")}`],
  // Availability keywords come before the peer, and only offline can end with now.
  ["pause, online and both offline modes round trip through the Builder",
    planText.formatPlan(planText.parsePlan("p pause @x\nb after p online @x\nn after b offline @x\ni offline @y now")).text,
    "p pause @x\nb after p online @x\nn after b offline @x\ni offline @y now"],
  ["availability steps have a peer but no model or task text",
    [planText.parseStep("p pause @x").availability, planText.parseStep("p pause @x").target,
      planText.modelSteps("p pause @x").length, planText.needs(planText.parsePlan("p pause @x")).length].join("|"),
    "pause|@x|0|0"],
  ["change the peer without adding a task prompt",
    part("night offline @x now|", "@y"), "night offline @y now[]"],
  ["availability needs a peer, not a folder",
    part("night offline @x|", "@y:folder"), `error: ${ERRORS.availabilityTarget}`],
  ["availability cannot take an option",
    part("night offline @x|", "verify=test"), `error: ${ERRORS.availabilityText}`],
  ["now cannot be used with pause",
    planText.needs(planText.parsePlan("p pause @x now")).map((n) => n.message).join("|"), ERRORS.availabilityNow],
  ["availability keywords are not step names", planText.stepIds("online @x\npause @x\noffline @x now\nnow @x do").join(), ""],
  // Elsewhere a part starts a new step: on an empty line there, after a comment, and
  // after the plan's end from a claim (claims come first).
  ["empty first line", part("|\nfix @x do", "skill=s"), "step2 @worker:repo skill=s [What to do]\nfix @x do"],
  ["after a comment", part("// notes|\na @x do", "mcp=browser"), "// notes\nstep2 @worker:repo mcp=browser [What to do]\na @x do"],
  ["from a claim line", part("claim: C-1 x|\nclaim: C-2 y", "skill=adr"),
    "claim: C-1 x\nclaim: C-2 y\nstep1 @worker:repo skill=adr [What to do]"],
  // Whole lines: claims with the claims, steps after the cursor's line, sign-offs on
  // the step at the cursor.
  ["claim after the claims", line("claim: C-1 x\nfix @x d|o", "claim"),
    "claim: C-1 x\nclaim: C-2 [What must be true at the end]\nfix @x do"],
  ["first claim before the steps", line("// plan\nfix @x d|o", "claim"),
    "// plan\nclaim: C-1 [What must be true at the end]\nfix @x do"],
  ["claim in a plan of notes", line("// only a note|", "claim"), "// only a note\nclaim: C-1 [What must be true at the end]"],
  ["step after the cursor's line", line("fix @x d|o\nlast @x do", "step"),
    "fix @x do\nstep3 @worker:repo verify=test [What to do]\nlast @x do"],
  ["step proves a claim if there is one", line("claim: C-1 x\nfix @x d|o", "step"),
    "claim: C-1 x\nfix @x do\nstep2 @worker:repo verify=test claims=C-1 [What to do]"],
  ["no claim for a step without a check", line("claim: C-1 x\nfix @x d|o", "step", { target: "@worker:repo" }),
    "claim: C-1 x\nfix @x do\nstep2 @worker:repo [What to do]"],
  ["sign-off on the step at the cursor", line("fix @x d|o\nship @x do", "signoff"),
    "fix @x do\nreview after fix approve @me [Check the result of fix and approve it]\nship @x do"],
  ["sign-off in an empty plan", line("|", "signoff"), "review approve @me [Approve it]"],
  // The plan check's fixes (Fix in src/plan.rs), made on the text.
  ["the sign-off proves it alone", fixed(
    "claim: C-1 x\nstep1 @worker:repo claims=C-1 skill=adr,api-contract Write\nreview after step1 approve @me claims=C-1 Check",
    [{ do: "remove", step: "step1", option: "claims=C-1" }]),
  "claim: C-1 x\nstep1 @worker:repo skill=adr,api-contract Write\nreview after step1 approve @me claims=C-1 Check"],
  ["one claim of two removed", fixed("a @x claims=C-1,C-2 do", [{ do: "remove", step: "a", option: "claims=C-1" }]),
    "a @x claims=C-2 do"],
  ["a sign-off takes a claim over", fixed("a @x claims=C-1 do\nok after a approve @me claims=C-2 Approve",
    [{ do: "remove", step: "a", option: "claims=C-1" }, { do: "add", step: "ok", option: "claims=C-1" }]),
  "a @x do\nok after a approve @me claims=C-2,C-1 Approve"],
  ["a new sign-off", fixed("a @x claims=C-1 do\nb @x do", [{ do: "remove", step: "a", option: "claims=C-1" },
    { do: "add_line", after: "a", line: "review after a approve @me claims=C-1 Check the result of a and approve it" }]),
  "a @x do\nreview after a approve @me claims=C-1 Check the result of a and approve it\nb @x do"],
  ["a check added", fixed("  a @x claims=C-1 do", [{ do: "add", step: "a", option: "verify=test" }]),
    "  a @x claims=C-1 verify=test do"],
  ["a claim removed", fixed("claim: C-1 x\nclaim: C-2 y\na @x do", [{ do: "remove_claim", claim: "C-2" }]),
    "claim: C-1 x\na @x do"],
  ["track the plan in its work repository", fixed(
    "track: Publish docs\na @x:docs Update the guide\n  Keep the examples",
    [{ do: "set_header", header: "tracker", value: "acme/docs" }]),
    "tracker: acme/docs\ntrack: Publish docs\na @x:docs Update the guide\n  Keep the examples"],
  ["track a new run issue without changing the existing step issue", fixed(
    "track: acme/shop#42\na @x:docs issue=#2 Update the guide",
    [{ do: "set_header", header: "tracker", value: "acme/docs" },
     { do: "set_header", header: "track", value: null },
     { do: "add", step: "a", option: "issue=acme/shop#2" }]),
    "tracker: acme/docs\na @x:docs issue=acme/shop#2 Update the guide"],
  ["the last line removed", fixed("a @x do\nclaim: C-2 y", [{ do: "remove_claim", claim: "C-2" }]), "a @x do"],
  ["a step moved to its conventions' squad", fixed("a @w1:app verify=fmt do\nb after a @w1:app do",
    [{ do: "set_target", step: "a", target: "#devs:app" }, { do: "set_target", step: "b", target: "#devs:app" }]),
    "a #devs:app verify=fmt do\nb after a #devs:app do"],
  ["a pinned step moved to a squad loses its fallback squad", fixed("a @w1:app or #web do",
    [{ do: "set_target", step: "a", target: "#devs:app" }]),
    "a #devs:app do"],
  ["a step on a peer shown by a name of several words moved to a squad keeps its options and task",
    fixed("fix @Office 2:app verify=fmt Change src/parser.rs\nship after fix pr @Office 2:app",
      [{ do: "set_target", step: "fix", target: "#devboxes:app" }, { do: "set_target", step: "ship", target: "#devboxes:app" }]),
    "fix #devboxes:app verify=fmt Change src/parser.rs\nship after fix pr #devboxes:app"],
  ["the conventions applied to the plan the check read", fixed("a #any:app do",
    [{ do: "set_text", from: "a #any:app do", text: "a #devs:app do\nship after a pr #devs:app" }]),
    "a #devs:app do\nship after a pr #devs:app"],
  ["the conventions not applied to a plan changed since the check", fixed("a #any:app do it",
    [{ do: "set_text", from: "a #any:app do", text: "a #devs:app do" }]),
    "a #any:app do it"],
];

// The plan builder's model: a plan's text comes back as it was; renames and removals
// keep it consistent; and what still has to be filled in, by card and field.
const playbook = [
  "// Existing project: reverse-engineer it.",
  "// Vars: peer, folder",
  "",
  "claim: KB-1 The architecture is documented",
  "claim: KB-2 Build and test are documented",
  "",
  "architecture @worker:repo skill=reverse-engineer save=architecture Reverse-engineer this codebase.",
  "build @worker:repo skill=build-run-discovery verify=test claims=KB-2 save=build-and-run Find out how to build it.",
  "confirm after architecture,build approve @me claims=KB-1 Check the knowledge.",
].join("\n");
const model = () => planText.parsePlan(playbook);
const text = (plan) => planText.formatPlan(plan).text;
const step = (plan, id) => plan.steps.find((s) => s.id === id);
const edit = (change) => {
  const plan = model();
  change(plan);
  return text(plan);
};
/// The plan `line` after the builder's `change` to its step.
const onStep = (line, change) => {
  const plan = planText.parsePlan(line);
  change(plan.steps[0]);
  return text(plan);
};
/// The builder's Microsoft 365 checkbox for `source`, turned on or off on step `s`.
const checkSource = (source, on) => (s) =>
  planText.setValues(s, "workiq", planText.toggleSource(planText.valuesOf(s, "workiq"), source, on));
const needs = (plan) => planText.needs(plan).map((n) => `${n.kind}${n.index}.${n.field}: ${n.message}`).join(" | ");
const broken = planText.parsePlan("skill=adr skill=api-contract");
const placeholders = planText.parsePlan(
  "claim: C-1 What must be true at the end\nstep1 @worker:repo skill=adr claims=C-1 What to do\nok approve @me",
);
cases.push(
  ["a plan comes back as it was", text(model()), playbook],
  ["which line is which", JSON.stringify(planText.formatPlan(model()).items.slice(2, 5)),
    JSON.stringify([null, { claim: "KB-1" }, { claim: "KB-2" }])],
  ["a half-written line is a step with parts missing", text(broken), "step1 skill=adr,api-contract"],
  ["what it still needs", needs(broken), "step0.target: Choose who does it | step0.todo: Say what this step should do"],
  ["placeholders count as missing", needs(placeholders),
    "claim0.text: Say what must be true | step0.todo: Say what this step should do"
    + " | step0.claims: Without a check, this step can't prove a claim: pick a check, or let a sign-off prove it"
    + " | step1.todo: Say what to check before signing off"],
  ["a forced check proves a claim without verify=",
    needs(planText.parsePlan("claim: C-1 Clippy passes\na @worker:repo force=clippy claims=C-1 Do it")), ""],
  ["a rename reaches the steps that wait for it", edit((p) => planText.renameStep(p, "build", "build-docs")).split("\n").at(-1),
    "confirm after architecture,build-docs approve @me claims=KB-1 Check the knowledge."],
  ["a removed step is no longer waited for", edit((p) => planText.removeStep(p, "architecture")).split("\n").at(-1),
    "confirm after build approve @me claims=KB-1 Check the knowledge."],
  ["a renamed claim is proven under its new id", edit((p) => planText.renameClaim(p, "KB-2", "KB-9")).split("\n").at(-2),
    "build @worker:repo skill=build-run-discovery verify=test claims=KB-9 save=build-and-run Find out how to build it."],
  ["a removed claim is proven by no step", edit((p) => planText.removeClaim(p, "KB-1")).split("\n").at(-1),
    "confirm after architecture,build approve @me Check the knowledge."],
  ["options change where they stand", edit((p) => planText.setValues(step(p, "build"), "skill", ["a", "b"])).split("\n").at(-2),
    "build @worker:repo skill=a,b verify=test claims=KB-2 save=build-and-run Find out how to build it."],
  ["an emptied option goes", edit((p) => planText.setValues(step(p, "build"), "verify", [])).split("\n").at(-2),
    "build @worker:repo skill=build-run-discovery claims=KB-2 save=build-and-run Find out how to build it."],
  ["no waiting in circles", [...planText.dependents(model(), "architecture")].join(","), "confirm"],
  // Microsoft 365 in the builder: a step's workiq= sources are checkboxes (all goes alone),
  // and Microsoft 365 Copilot (@workiq) runs a step with a Work IQ agent; each edit changes
  // only its own option.
  ["the builder reads a step's sources",
    planText.valuesOf(planText.parsePlan("a @x workiq=email,files Do it").steps[0], "workiq").join(","), "email,files"],
  ["a source checked changes only workiq=", onStep("a after b @x timeout=1h workiq=email save=t Do it", checkSource("files", true)),
    "a after b @x timeout=1h workiq=email,files save=t Do it"],
  ["all checked clears the other sources", onStep("a @x workiq=email,files save=t Do it", checkSource("all", true)),
    "a @x workiq=all save=t Do it"],
  ["another source checked clears all", planText.toggleSource(["all"], "teams").join(","), "teams"],
  ["a source unchecked", planText.toggleSource(["email", "files"], "email", false).join(","), "files"],
  ["the last source unchecked takes workiq= out", onStep("a @x workiq=email save=t Do it", checkSource("email", false)),
    "a @x save=t Do it"],
  ["the builder reads a @workiq step and its Work IQ agent", (() => {
    const s = planText.parsePlan("a @workiq agent=x Do it").steps[0];
    return `${planText.isWorkiq(s.target)} ${planText.valuesOf(s, "agent").join(",")}`;
  })(), "true x"],
  ["another Work IQ agent changes only agent=",
    onStep("ask after dates @workiq agent=x save=launch timeout=1h What changed?", (s) => planText.setValues(s, "agent", "sales:1")),
    "ask after dates @workiq agent=sales:1 save=launch timeout=1h What changed?"],
  ["no Work IQ agent: Microsoft 365 Copilot answers",
    onStep("ask @workiq agent=x save=launch What changed?", (s) => planText.setValues(s, "agent", null)),
    "ask @workiq save=launch What changed?"],
  ["@workiq takes out what it can't have and keeps the rest",
    onStep("a after b @x using claude skill=adr verify=test attempts=2 claims=C-1 mcp=docs workiq=email context=t model=m"
      + " effort=max levels=2 apply=b base=r:s agent=dev save=s timeout=1h issue=#3 Do it", (s) => planText.setTarget(s, "@workiq")),
    "a after b @workiq save=s timeout=1h issue=#3 Do it"],
  ["the builder's @workiq has no folder", onStep("a @x Do it", (s) => planText.setTarget(s, "@workiq:app")), "a @workiq Do it"],
  ["a Work IQ agent goes when a peer does the step",
    onStep("a @workiq agent=sales:1 save=t Ask", (s) => planText.setTarget(s, "@bob:app")), "a @bob:app save=t Ask"],
  ["your agent stays when another peer does the step",
    onStep("a @x agent=dev Do it", (s) => planText.setTarget(s, "@y")), "a @y agent=dev Do it"],
  // A team step: the lead's team plan does and proves it.
  ["a team step comes back as it was", text(planText.parsePlan("claim: C-1 x\nbuild after spec team @alice:app levels=2 timeout=2h claims=C-1 Build it")),
    "claim: C-1 x\n\nbuild after spec team @alice:app levels=2 timeout=2h claims=C-1 Build it"],
  ["a team step proves claims without checks of its own",
    needs(planText.parsePlan("claim: C-1 x\nbuild team @alice:app claims=C-1 Build it")), ""],
  ["no checks on a team step", part("build team @alice:app Build| it", "verify=test"), `error: ${ERRORS.teamOption}`],
  ["a team step's timeout", part("build team @alice:app Build| it", "timeout=30m"), "build team @alice:app timeout=30m Build it[]"],
  // A pull request step opens the pull request with the work before it: a title, if any,
  // a time limit and an issue, from a peer's folder.
  ["a pull request step comes back as it was", text(planText.parsePlan("ship after check pr @alice:app timeout=1d Add the parser")),
    "ship after check pr @alice:app timeout=1d Add the parser"],
  ["a pull request step needs no title", needs(planText.parsePlan("build @alice:app Build it\nship after build pr @alice:app")), ""],
  ["a pull request step is opened from a folder", needs(planText.parsePlan("build @alice:app Build it\nship after build pr @alice")),
    `step1.target: ${ERRORS.prTarget}`],
  ["no checks on a pull request step", part("ship pr @alice:app Add| it", "verify=test"), `error: ${ERRORS.prOption}`],
  ["a squad can open a pull request from its folder", part("ship pr |", "#devs:app"), "ship pr #devs:app[]"],
  ["a squad needs a folder for its pull request", part("ship pr |", "#devs"), `error: ${ERRORS.prTarget}`],
  ["a pull request step can turn off updates", part("ship pr @alice:app Add| it", "update=off"),
    "ship pr @alice:app update=off Add it[]"],
  ["no updates option on other steps", part("build @alice:app Build| it", "update=off"),
    `error: ${ERRORS.updateOption}`],
  ["the only updates option is off", part("ship pr @alice:app Add| it", "update=always"),
    `error: ${ERRORS.updateValue}`],
  ["a pull request step's issue", part("ship pr @alice:app Add| it", "issue=#7"), "ship pr @alice:app issue=#7 Add it[]"],
  ["a pull request step can open a draft", part("ship pr @alice:app Add| it", "draft=on"),
    "ship pr @alice:app draft=on Add it[]"],
  ["only a pull request step can open a draft", part("build @alice:app Build| it", "draft=on"),
    "error: Only a pull request step can open a draft (draft=on)."],
  ["a pull request step can leave merging to the owner", part("ship pr @alice:app Add| it", "merge=owner"),
    "ship pr @alice:app merge=owner Add it[]"],
  ["other steps cannot use merge=owner", needs(planText.parsePlan("build @alice:app merge=owner Build it")),
    `step0.target: ${ERRORS.mergeOption}`],
  ["a step cannot override the profile to merge automatically", needs(planText.parsePlan("ship pr @alice:app merge=auto Add it")),
    `step0.target: ${ERRORS.mergeValue}`],
  ["a pull request step can start with its merge held", part("ship pr @alice:app Add| it", "merge=hold"),
    "ship pr @alice:app merge=hold Add it[]"],
  ["a pull request step that starts held is a complete step", needs(planText.parsePlan("ship pr @alice:app merge=hold Add it")),
    ""],
  ["other steps cannot hold their merge", needs(planText.parsePlan("build @alice:app merge=hold Build it")),
    `step0.target: ${ERRORS.mergeOption}`],
  // A pinned step's fallback squad (#1050): `or #squad` after its peer, then move-after=.
  ["a pinned step's fallback squad comes back as it was",
    planText.formatPlan(planText.parsePlan("build @alice:app or #devboxes move-after=5 verify=test Build it")).text,
    "build @alice:app or #devboxes move-after=5 verify=test Build it"],
  ["a fallback step takes move-after=", part("build @alice:app or #devboxes Build| it", "move-after=5"),
    "build @alice:app or #devboxes move-after=5 Build it[]"],
  ["move-after= needs a step pinned to a peer", part("build #qa:app Build| it", "move-after=5"),
    `error: ${ERRORS.moveAfterOption}`],
  // A step pinned to a peer follows its folder's squad when its peer stays away (#1943):
  // move-after= says how long it waits first, and pin=strict keeps it on its peer.
  ["a pinned step without a fallback takes move-after= as its grace", part("build @alice:app Build| it", "move-after=30"),
    "build @alice:app move-after=30 Build it[]"],
  ["a pinned step takes pin=strict", part("build @alice:app Build| it", "pin=strict"),
    "build @alice:app pin=strict Build it[]"],
  ["a pinned strict step is a complete step", needs(planText.parsePlan("build @alice:app pin=strict Build it")), ""],
  ["a pinned step kept on the owner's own peer is a complete step",
    needs(planText.parsePlan("build @alice:app pin=own Build it")), ""],
  ["a pinned step takes pin=own", part("build @alice:app Build| it", "pin=own"),
    "build @alice:app pin=own Build it[]"],
  ["a pinned step takes pin=own with a squad", part("build @alice:app Build| it", "pin=own:devboxes"),
    "build @alice:app pin=own:devboxes Build it[]"],
  ["pin=own: needs a squad", needs(planText.parsePlan("build @alice:app pin=own: Build it")),
    `step0.target: ${ERRORS.pinValue}`],
  ["a squad step can't be pin=own", needs(planText.parsePlan("build #qa:app pin=own Build it")),
    `step0.target: ${ERRORS.pinOption}`],
  ["a squad step can't be strict", needs(planText.parsePlan("build #qa:app pin=strict Build it")),
    `step0.target: ${ERRORS.pinOption}`],
  ["a step with a fallback squad can't be strict", needs(planText.parsePlan("build @alice:app or #qa pin=strict Build it")),
    `step0.target: ${ERRORS.pinOption}`],
  ["pin= only takes strict or own", needs(planText.parsePlan("build @alice:app pin=loose Build it")),
    `step0.target: ${ERRORS.pinValue}`],
  ["or before words that aren't a squad is what to do",
    [planText.parseStep("build @alice:app or else").fallback ?? "none", planText.parseStep("build @alice:app or else").todo].join("|"),
    "none|or else"],
  ["only a step pinned to a peer has a fallback squad", needs(planText.parsePlan("build #qa:app or #devboxes Build it")),
    `step0.target: ${ERRORS.fallbackTarget}`],
  ["or and its squad are colored and say what they mean",
    planText.tokenize("build @alice:app or #devboxes Build it").filter((t) => t.from >= 17 && t.to <= 29)
      .map((t) => `${t.type}:${planText.partMeaning("build @alice:app or #devboxes Build it", t)}`).join("|"),
    "keyword:or #squad: where the step goes if it waits on its peer for move-after= minutes|"
      + "target:where it goes when it waits on its peer for move-after= minutes: squad devboxes"],
  ["a pull request step can leave declined comments to people", part("ship pr @alice:app Add| it", "delegate=off"),
    "ship pr @alice:app delegate=off Add it[]"],
  ["a pull request step can leave review comments to people", part("ship pr @alice:app Add| it", "comments=off"),
    "ship pr @alice:app comments=off Add it[]"],
  ["only a pull request step can turn off addressing comments", part("build @alice:app Build| it", "comments=off"),
    `error: ${ERRORS.commentsOption}`],
  ["the only comments option is off", needs(planText.parsePlan("ship pr @alice:app comments=on Add it")),
    `step0.target: ${ERRORS.commentsValue}`],
  ["a pull request step can leave failing checks to people", part("ship pr @alice:app Add| it", "ci=off"),
    "ship pr @alice:app ci=off Add it[]"],
  ["only a pull request step can turn off CI fixes", part("build @alice:app Build| it", "ci=off"),
    `error: ${ERRORS.ciOption}`],
  ["the only CI option is off", needs(planText.parsePlan("ship pr @alice:app ci=on Add it")),
    `step0.target: ${ERRORS.ciValue}`],
  ["a pull request step's reviewers add up", part("ship pr @alice:app reviewers=me Add| it", "reviewers=carol,me"),
    "ship pr @alice:app reviewers=me,carol Add it[]"],
  ["only a pull request step asks for reviews", part("build @alice:app Build| it", "reviewers=me"), `error: ${ERRORS.reviewersOption}`],
  ["reviewers typed on another step", needs(planText.parsePlan("build @alice:app reviewers=me Build it")),
    `step0.target: ${ERRORS.reviewersOption}`],
  ["a sign-off says how often changes may be asked for", part("ok after build approve @me Ship| it?", "changes=1"),
    "ok after build approve @me changes=1 Ship it?[]"],
  ["only a sign-off takes changes=", part("build @alice:app Build| it", "changes=1"), `error: ${ERRORS.changesOption}`],
  ["changes= typed on another step", needs(planText.parsePlan("build @alice:app changes=1 Build it")),
    `step0.target: ${ERRORS.changesOption}`],
  ["a step starts from an earlier run's work", part("build @alice:app Build| it", "base=run-1:impl"),
    "build @alice:app base=run-1:impl Build it[]"],
  ["a sign-off starts from no work", part("ok after build approve @me Ship| it?", "base=run-1:impl"),
    `error: ${ERRORS.signoffOption}`],
  // model= names the model a step runs on; a sign-off, team step or @workiq step has none.
  ["a step's model", part("a @x Do| it", "model=gpt-5.5"), "a @x model=gpt-5.5 Do it[]"],
  ["a step's model replaces its model", part("a @x model=gpt-5.5 Do| it", "model=claude-sonnet-5.5"), "a @x model=claude-sonnet-5.5 Do it[]"],
  ["no model on a sign-off", part("ok approve @me Approve| it", "model=gpt-5.5"), `error: ${ERRORS.signoffOption}`],
  ["no model on a team step", part("build team @alice:app Build| it", "model=gpt-5.5"), `error: ${ERRORS.teamOption}`],
  ["no model on @workiq", part("a @workiq Do| it", "model=gpt-5.5"), `error: ${ERRORS.workiqOption}`],
  ["a step's model comes back as it was", text(planText.parsePlan("a @x using claude model=claude-opus-5.5 Do it")),
    "a @x using claude model=claude-opus-5.5 Do it"],
  // effort= says how hard the model reasons, with the same limits as model=.
  ["a step's effort", part("a @x model=gpt-5.5 Do| it", "effort=max"), "a @x model=gpt-5.5 effort=max Do it[]"],
  ["a step's effort replaces its effort", part("a @x effort=low Do| it", "effort=max"), "a @x effort=max Do it[]"],
  ["no effort on a sign-off", part("ok approve @me Approve| it", "effort=max"), `error: ${ERRORS.signoffOption}`],
  ["no effort on a team step", part("build team @alice:app Build| it", "effort=max"), `error: ${ERRORS.teamOption}`],
  ["a step's effort comes back as it was", text(planText.parsePlan("a @x model=claude-opus-5.5 effort=max Do it")),
    "a @x model=claude-opus-5.5 effort=max Do it"],
  // How the run is tracked on GitHub: one track: line, kept as written; issue= is a step's.
  ["a tracked plan comes back as it was", text(planText.parsePlan("// The feature\ntrack: #12\nclaim: C-1 x\na @x issue=#15 Do it")),
    "// The feature\ntrack: #12\n\nclaim: C-1 x\n\na @x issue=#15 Do it"],
  ["track: is no step", needs(planText.parsePlan("track: Ship it\na @x Do it")), ""],
  ["tracking a plan", line("a @x Do| it", "track"), "track: #[1]\na @x Do it"],
  ["a plan tracked already", line("track: #4\na @x Do| it", "track"), "track: [#4]\na @x Do it"],
  ["a step's one issue", part("a @x issue=#3 Do| it", "issue=#5"), "a @x issue=#5 Do it[]"],
  // A step's task text goes on in the lines indented under it (src/plan.rs).
  ["task text over several lines comes back as it was",
    text(planText.parsePlan("a @x Do these:\n  - one\n    - nested\n\n  second\nb @x Next")),
    "a @x Do these:\n  - one\n    - nested\n\n  second\nb @x Next"],
  ["a step whose text starts on the next line", text(planText.parsePlan("a @x\n  Alpha\n  - b")), "a @x\n  Alpha\n  - b"],
  ["the task text of a step is all of it",
    planText.taskOf(planText.parsePlan("a @x One\n    - two\n      - three").steps[0]), "One\n- two\n  - three"],
  ["an option-looking word in a continuation line is text",
    JSON.stringify(planText.parsePlan("a @x Do\n  verify=test more").steps[0].options), "[]"],
  ["which lines are a step's text",
    planText.lineKinds("a @x One\n  more\n\n  x\n// c\nb @x Y").map((l) => l.kind).join(","),
    "step,text,text,text,comment,step"],
  ["a part clicked in a continuation line goes on the step's line",
    part("a @x Do these:\n  - o|ne", "verify=test"), "a @x verify=test Do these:[]\n  - one"],
  ["a line added after a step goes after its text",
    fixed("a @x One\n  more\nb @x Y", [{ do: "add_line", step: "a", line: "// hi" }]), "a @x One\n  more\n// hi\nb @x Y"],
  ["extra lines of a step are written indented", (() => {
    const plan = planText.parsePlan("a @x");
    planText.setTask(plan.steps[0], "One\n- two\n\n  - three");
    return text(plan);
  })(), "a @x One\n  - two\n\n    - three"],
  ...(() => {
    const base = "track: off\n\nclaim: C-1 Something works\n\na @x Do it\n  model: an example\n  effort: an example";
    const set = planText.setModels(base, { model: "Claude-Sonnet-5.5", effort: "HIGH" });
    return [
      ["set both defaults after tracking and before the claims", set,
        base.replace("track: off", "track: off\nmodel: Claude-Sonnet-5.5\neffort: HIGH")],
      ["read both headers as written", JSON.stringify(planText.modelsOf(set)),
        JSON.stringify({ model: "Claude-Sonnet-5.5", effort: "HIGH", context: null })],
      ["don't read defaults out of a step's own text", JSON.stringify(planText.modelsOf(base)),
        JSON.stringify({ model: null, effort: null, context: null })],
      ["a context window default goes after the model and effort",
        planText.setModels(set, { context: "max" }), set.replace("effort: HIGH", "effort: HIGH\ncontext: max")],
      ["the context window default round-trips through the Builder",
        text(planText.parsePlan(planText.setModels(set, { context: "default" }))),
        planText.setModels(set, { context: "default" })],
      ["both defaults round-trip through the Builder", text(planText.parsePlan(set)), set],
      ["change a choice without rewriting the other one",
        planText.setModels(set, { model: "gpt-5.5" }), set.replace("Claude-Sonnet-5.5", "gpt-5.5")],
      ["clear the choices without rewriting the step text",
        planText.setModels(set, { model: null, effort: null }), base],
      ["unrelated Builder edits don't drop duplicate or blank headers",
        text(planText.parsePlan("model: a\nmodel: b\neffort:\na @x Do it")),
        "model: a\nmodel: b\neffort:\n\na @x Do it"],
      ["only provider tasks drive the plan model pickers",
        planText.modelSteps("a @x Do it\nb #dev using claude Check it\nok approve @me Yes\nship pr @x:app\nlead team @y:app Lead\nask @workiq Ask\nsend @workiq apply=a")
          .map((s) => s.id).join(","), "a,b"],
    ];
  })(),
  // How a run is tracked: read from its track: line, and set by the choice beside Run plan.
  ["a tracker header is not a step and survives Builder edits",
    text(planText.parsePlan("tracker: acme/private\na @x issue=acme/docs#4 Do it")),
    "tracker: acme/private\n\na @x issue=acme/docs#4 Do it"],
  ["the Repository field writes and reads an override without a linked tracker",
    planText.trackerOf(planText.setTrackingRepo("a @x Do it", "acme/private", null)), "acme/private"],
  ["clearing the Repository field removes the tracker header",
    planText.setTrackingRepo("tracker: acme/private\na @x Do it", "", "acme/app"), "a @x Do it"],
  ["typing the linked repository removes the override case-insensitively",
    planText.setTrackingRepo("tracker: acme/private\na @x Do it", "ACME/App", "acme/app"), "a @x Do it"],
  ["editing the repository does not silently retarget a qualified issue",
    planText.setTrackingRepo("track: acme/docs#42\na @x Do it", "acme/app", null),
    "tracker: acme/app\ntrack: acme/docs#42\na @x Do it"],
  ["an existing issue can name its own repository",
    planText.issueRef(planText.trackOf("track: acme/docs#42")), "acme/docs#42"],
  // An issue that names its host, or one of a project's plan, is the agent's to place (#4430).
  ["an existing issue can name its host, as its address does",
    ["Corp.ghe.com/acme/app#497", "https://corp.ghe.com/acme/app/issues/497"]
      .map((issue) => planText.issueRef(planText.trackOf(`track: ${issue}\na @x Do it`))).join(" "),
    "corp.ghe.com/acme/app#497 corp.ghe.com/acme/app#497"],
  ["an issue that names its host is worked on there",
    planText.placedNote("track: https://corp.ghe.com/acme/app/issues/497\na @x Do it").join(""),
    "Running it works on corp.ghe.com/acme/app#497, on the host it names: its repository needs a connected GitHub account there."],
  ["a project's issue is where the project has it",
    ["#497", "acme/app#497"].map((issue) => planText.placedNote(`project: shop\ntrack: ${issue}\na @x Do it`).join("")).join("\n"),
    ["#497", "acme/app#497"].map((issue) => `Running it works on ${issue}, in the repository project shop has it in. The plan check asks which when the project doesn't say.`).join("\n")],
  ["a project's bare issue is where the project has it, whatever tracker: names",
    planText.placedNote("project: shop\ntracker: acme/other\ntrack: #497\na @x Do it")?.join(""),
    "Running it works on #497, in the repository project shop has it in. The plan check asks which when the project doesn't say."],
  ["any other issue is in the plan's tracker",
    JSON.stringify(["track: #497", "track: acme/app#497", "project: shop\ntracker: acme/other\ntrack: acme/app#497",
      "project: shop\ntracker: ado:acme/shop\ntrack: #497", "project: shop\ntrack: Ship it"]
      .map((lines) => planText.placedNote(`${lines}\na @x Do it`))), "[null,null,null,null,null]"],
  ["the existing issue chooses the destination when there is no header or link",
    planText.trackerForPlan("track: acme/docs#42", { signed_in: true }).repo, "acme/docs"],
  ["a signed-in profile without a link starts without a repository",
    planText.trackNote(planText.trackOf("a @x Do it"), planText.trackerForPlan("a @x Do it", { signed_in: true })).parts.join(""),
    "The run isn't tracked until you give a repository."],
  ["an explicit repository note names the repository, visibility and inherited board",
    planText.trackNote(planText.trackOf("tracker: acme/private"), {
      repo: "acme/private", visibility: "private", board: { title: "Work", url: "board" },
    }).parts.map((part) => part.text ?? part).join("").includes("in acme/private, with a sub-issue per step. They move on the Work board")
      && planText.trackNote({ kind: "new" }, { repo: "acme/private", visibility: "private" }).parts.join("").includes("The repository is private."), true],
  ["no track: line is a new issue", JSON.stringify(planText.trackOf("a @x Do it")), JSON.stringify({ kind: "new", title: "" })],
  ["track: #12 and 12 work on issue 12", JSON.stringify([planText.trackOf("track: #12\na @x Do it"), planText.trackOf("track: 12")]),
    JSON.stringify([{ kind: "issue", number: 12 }, { kind: "issue", number: 12 }])],
  ["track: OFF leaves it untracked", planText.trackOf("a @x Do it\ntrack: OFF").kind, "off"],
  ["track: a title is a new issue with it", JSON.stringify(planText.trackOf("track: Ship it\na @x Do it")),
    JSON.stringify({ kind: "new", title: "Ship it" })],
  ["a track: line in a step's text isn't the plan's", planText.trackOf("a @x Do it\n  track: off").kind, "new"],
  ["setting it adds the line first", planText.setTrack("a @x Do it", "off"), "track: off\na @x Do it"],
  ["setting it again replaces the line", planText.setTrack("// c\ntrack: off\na @x Do it", "#4"), "// c\ntrack: #4\na @x Do it"],
  ["no value takes it out", planText.setTrack("track: #4\na @x Do it", null), "a @x Do it"],
  ["no value takes out a last line too", planText.setTrack("a @x Do it\ntrack: off", null), "a @x Do it"],
  // An existing work item in Azure Boards (#1891), read as src/plan.rs NamedWorkItem::parse reads
  // ado:<organization>/<project>#N: its project tracks the run.
  ["track: ado:organization/project#N works on that work item, in its project",
    JSON.stringify(planText.trackOf("track: ado:acme/shop#42\na @x Do it")),
    JSON.stringify({ kind: "workitem", id: 42, organization: "acme", project: "shop", repo: "ado:acme/shop" })],
  ["a work item is named in any case, with the spaces the parser trims, as the agent names it",
    JSON.stringify(["ADO:acme/shop #7", " ado: acme/My Shop#007 "].map((v) => planText.workItemRef(planText.namedWorkItem(v)))),
    JSON.stringify(["ado:acme/shop#7", "ado:acme/My Shop#7"])],
  ["what isn't ado:organization/project#N names no work item",
    JSON.stringify(["ado:acme/shop", "ado:acme/shop#", "ado:acme/shop#0", "ado:acme/shop#4a", "ado:acme#4",
      "ado:acme corp/shop#4", "acme/shop#4", "#4"].map(planText.namedWorkItem)),
    JSON.stringify([null, null, null, null, null, null, null, null])],
  ["a track: work item without its number is one still to type, in the project it names if any",
    JSON.stringify([planText.trackOf("track: ado:acme/shop"), planText.trackOf("track: ado:acme#4")]),
    JSON.stringify([{ kind: "workitem", id: null, organization: "acme", project: "shop", repo: "ado:acme/shop" },
      { kind: "workitem", id: null }])],
  ["its project tracks the run though a GitHub repository is linked",
    planText.trackerForPlan("track: ado:acme/shop#42\na @x Do it", { signed_in: true, tracker: { repo: "acme/app" } }).repo,
    "ado:acme/shop"],
  ["with the link to its project, whatever its case",
    planText.trackerForPlan("track: ado:ACME/Shop#42", { tracker: { repo: "ado:acme/shop", work_item_type: "Bug" } }).work_item_type,
    "Bug"],
  ["the work item in track: means one in Azure Boards at the caret",
    (() => {
      const text = "track: ado:acme/shop#42";
      return planText.partMeaning(text, planText.tokenize(text).find((t) => t.type === "issue"));
    })(),
    "the work item in Azure Boards the run works on: its steps become Tasks under it"],
  // What running it does there, as the line under the choice says it.
  ...(() => {
    const say = (track, tracker) => {
      const { parts, warn } = planText.trackNote(track, tracker);
      return `${warn ? "! " : ""}${parts.map((p) => (typeof p === "string" ? p : `[${p.text}](${p.href})`)).join("")}`;
    };
    const shop = { repo: "ado:acme/shop" };
    return [
      ["a work item the plan names: a link to it, a Task per step under it, and it keeps its state",
        say(planText.trackOf("track: ado:acme/shop#42"), shop),
        "Running it works on [work item 42](https://dev.azure.com/acme/shop/_workitems/edit/42) in the Azure Boards of"
        + " [acme/shop](https://dev.azure.com/acme/shop/_boards): its steps become Tasks under it. Each Task's state follows its step,"
        + " and each result is commented on it (one that may hold Microsoft 365 content stays off Azure Boards)."
        + " Work item 42 keeps its state; its discussion says when the run starts and how it ends."],
      ["a work item without its number asks for it", say({ kind: "workitem", id: null }, shop),
        "Type the number of a work item in the Azure Boards of [acme/shop](https://dev.azure.com/acme/shop/_boards):"
        + " the run works on it, and its steps become Tasks under it."],
      ["a GitHub issue in Azure Boards: a warning that names a work item instead", say({ kind: "issue", number: 12 }, shop),
        "! A run tracked in Azure Boards can't work on a GitHub issue: name a work item there instead, choose New work item,"
        + " or give a GitHub repository."],
      ["a work item tracked in a GitHub repository: a warning that its project tracks the run",
        say(planText.trackOf("track: ado:acme/shop#42"), { repo: "acme/app" }),
        "! The work item is in ado:acme/shop, not acme/app: its project's Azure Boards track the run."],
      ["one that isn't ado:organization/project#N, tracked on GitHub, says how to name it",
        say({ kind: "workitem", id: null }, { repo: "acme/app" }), "! Name the work item as ado:organization/project#N."],
    ];
  })(),
  // The line under the choice says what running the plan does on GitHub.
  ...(() => {
    const repo = { repo: "acme/shop", repo_url: "https://github.com/acme/shop", login: "alice", visibility: "public",
      board: { title: "Shop", url: "https://github.com/users/alice/projects/4" } };
    const say = (track, found, tracker = repo) => {
      const { parts, warn } = planText.trackNote(track, tracker, found);
      return `${warn ? "! " : ""}${parts.map((p) => (typeof p === "string" ? p : `[${p.text}](${p.href})`)).join("")}`;
    };
    const issue = (open) => ({ issue: { number: 12, title: "Customers export orders", url: "https://github.com/acme/shop/issues/12", open } });
    const after = " They move on the [Shop board](https://github.com/users/alice/projects/4) as the steps run, and each result is commented on its issue"
      + " (one that may hold Microsoft 365 content stays off GitHub). The repository is public: anyone can read them.";
    return [
      ["a new issue: where, who, the board and who can read them", say(planText.trackOf("a @x Do it")),
        `Running it opens an issue in [acme/shop](https://github.com/acme/shop/issues), with a sub-issue per step, assigned to alice.${after}`],
      ["a new issue with a title names it", say(planText.trackOf("track: Ship it\na @x Do it")).split(" in ")[0],
        "Running it opens the issue “Ship it”"],
      ["an existing issue without its number asks for it", say({ kind: "issue", number: null }),
        "Type the number of an issue in [acme/shop](https://github.com/acme/shop/issues): the run works on it, and its steps become sub-issues of it."],
      ["its number is looked up", say({ kind: "issue", number: 12 }), "Looking up #12 in [acme/shop](https://github.com/acme/shop/issues)…"],
      ["an open issue is named, with a link", say({ kind: "issue", number: 12 }, issue(true)),
        "Running it works on [#12 Customers export orders](https://github.com/acme/shop/issues/12) in [acme/shop](https://github.com/acme/shop/issues): its steps become sub-issues of it"
        + ` (or take up the open ones an earlier run left), assigned to alice.${after}`],
      ["a closed one is reopened: a warning", say({ kind: "issue", number: 12 }, issue(false)).split(", and")[0],
        "! [#12 Customers export orders](https://github.com/acme/shop/issues/12) is closed in [acme/shop](https://github.com/acme/shop/issues): running it reopens it"],
      ["no such issue: the run wouldn't be tracked", say({ kind: "issue", number: 99 }, { missing: true }),
        "! [acme/shop](https://github.com/acme/shop/issues) has no issue #99: the plan would run without tracking. Check the number, or choose New issue."],
      ["a lookup that failed says why", say({ kind: "issue", number: 12 }, { error: "GitHub is down" }), "! Couldn't look up #12: GitHub is down"],
      ["not tracked: nothing goes to GitHub", say({ kind: "off" }), "Nothing goes to GitHub: the run is kept under Evidence runs only."],
      ["a private repository without a board names its visibility", say({ kind: "new", title: "" }, null,
        { repo: "acme/shop", host: "github.com", login: "alice", visibility: "private" }),
        "Running it opens an issue in [acme/shop](https://github.com/acme/shop/issues), with a sub-issue per step, assigned to alice."
        + " Each step's result is commented on its issue (one that may hold Microsoft 365 content stays off GitHub). The repository is private."],
      ...(() => {
        const tasks = { repo: "acme/tasks", host: "github.com", visibility: "private" };
        const state = { tracker: repo, tasks };
        const task = "kind: task\ndo @workiq Write a brief";
        return [
          ["a task note names the private tasks repository",
            say(planText.trackOf(task), null, planText.trackerForPlan(task, state)),
            "Running it opens an issue in [acme/tasks](https://github.com/acme/tasks/issues), with a sub-issue per step."
            + " Each step's result is commented on its issue (one that may hold Microsoft 365 content stays off GitHub). The repository is private."],
          ["a bug plan keeps the public repository", planText.trackerForPlan("kind: bug", state).repo, "acme/shop"],
          ["a task with no tasks tracker falls back to the main one", planText.trackerForPlan(task, { tracker: repo }).repo, "acme/shop"],
        ];
      })(),
    ];
  })(),
  // What kind of work the plan is and what it is about (src/plan.rs): its kind: line and
  // its about: line with the lines indented under it, kept as written. The Kind choice
  // beside Track on GitHub reads and writes the kind: line.
  ...(() => {
    const described = [
      "// Issue 354",
      "track: #12",
      "model: gpt-5.5",
      "kind: Feature",
      "about: Plans say their kind",
      "  **Why**",
      "",
      "  - asked by the owner",
      "    - twice",
      "",
      "claim: C-1 x",
      "",
      "a @x Do it",
    ].join("\n");
    const note = (plan) => planText.kindNote(plan).map((p) => (typeof p === "string" ? p : `\`${p.code}\``)).join("");
    return [
      ["a plan with kind: and a multi-line about: comes out of the Builder unchanged", text(planText.parsePlan(described)), described],
      ["an about's indented lines are its text, not steps", planText.lineKinds(described).map((l) => l.kind).join(","),
        "comment,track,model,kind,about,text,text,text,text,empty,claim,empty,step"],
      ["the Builder writes kind: and about: after track: and the model settings",
        text(planText.parsePlan("about: Why\n  more\nkind: bug\na @x Do it\ntrack: off\nmodel: m")),
        "track: off\nmodel: m\nkind: bug\nabout: Why\n  more\n\na @x Do it"],
      ["a part clicked in the about's text starts a step after it", part("about: Why\n  mo|re", "verify=test"),
        "about: Why\n  more\nstep1 @worker:repo verify=test [What to do]"],
      ["the Kind choice reads the kind: line in lower case, not a step's text",
        JSON.stringify([planText.planKind(described), planText.planKind("a @x Do it\n  kind: bug")]), JSON.stringify(["feature", null])],
      ["the Kind choice adds the line after track: and the model settings",
        planText.setKind("// c\ntrack: #4\nmodel: m\n\nabout: Why\n  more\na @x Do it", "bug"),
        "// c\ntrack: #4\nmodel: m\nkind: bug\n\nabout: Why\n  more\na @x Do it"],
      ["first in a plan without settings", planText.setKind("a @x Do it", "docs"), "kind: docs\na @x Do it"],
      ["another kind replaces the line", planText.setKind(described, "bug"), described.replace("kind: Feature", "kind: bug")],
      ["None takes the line out, and a second one", planText.setKind("kind: bug\nkind: task\na @x Do it", null), "a @x Do it"],
      ["a tracked run's issue gets the kind's label and type", note("kind: Enhancement\na @x Do it"),
        "The run's issue is labelled `enhancement` (and typed Feature where the repository has issue types)."],
      ["docs are labelled documentation", note("kind: docs\ntrack: Write it\na @x Do it"),
        "The run's issue is labelled `documentation` (and typed Task where the repository has issue types)."],
      ["an issue the plan names keeps its labels and type", note("kind: bug\ntrack: #12\na @x Do it"),
        "The issues the run makes for its steps are labelled `bug` (and typed Task where the repository has issue types);"
        + " #12 keeps its labels and type."],
      ["no note when untracked, without a kind or with one the plan check refuses",
        [note("kind: bug\ntrack: off\na @x Do it"), note("a @x Do it"), note("kind: chore\na @x Do it")].join("|"), "||"],
    ];
  })(),
);

const failed = cases.filter(([, got, want]) => got !== want);
for (const [name, got, want] of failed) console.error(`${name}\n  want: ${JSON.stringify(want)}\n  got:  ${JSON.stringify(got)}`);
if (failed.length) {
  console.error(`${failed.length} of ${cases.length} plan editor cases failed`);
  process.exit(1);
}

// Run the Tracker card's real renderer against an API response on a minimal page.
class Node {
  constructor(text = "") {
    this.text = text;
    this.value = "";
    this.children = [];
    this.listeners = new Map();
    this.classList = { toggle() {} };
  }
  append(node) { this.children.push(node); }
  replaceChildren(...children) {
    this.text = "";
    this.children = children.map((child) => child instanceof Node ? child : new Node(String(child)));
  }
  get textContent() { return this.text + this.children.map((node) => node.textContent).join(""); }
  set textContent(text) { this.text = text; this.children = []; }
  setAttribute(name, value) { this[name] = value; }
  addEventListener(name, listener) { this.listeners.set(name, listener); }
}
const assert = require("node:assert/strict");
const { loadApp, slice } = require("./app-loader.cjs");
const card = new Node();
const document = {
  querySelector: (id) => id === "#tracker" ? card : new Node(),
  createElement: () => new Node(),
  createTextNode: (text) => new Node(text),
};
const externalLink = (url, text) => new Node(text);
const render = vm.runInContext(
  slice("let tracker = null;", "const boardAdd = {") + "loadTracker()",
  Object.assign(loadApp({}), {
    Node, document,
    api: async () => ({ linked: true, signed_in: true, tracker: { repo: "acme/app" }, tasks: {
      repo: "acme/tasks", visibility: "private", board: { title: "Tasks board", url: "board", statuses: [] },
    }, other: [{ repo: "acme/docs", waiting: [{ number: 30, title: "Publish docs", url: "issue", sub_issues: [] }] }] }),
    planTrack: { sync() {} }, editorTrack: { sync() {} }, syncPlanKind() {}, syncEditorKind() {}, renderGithubScopes() {}, redrawChats() {},
    externalLink, openTrackerItems() {}, trackRepoLookups: new Map(), nOf: (count, label) => `${count} ${label}s`,
  }),
);

// Run the actual tracking controls without a linked tracker. Use the same change
// callback as the editor: writes to the Editor also refresh its choices.
async function trackingControls() {
  const box = new Node();
  box.id = "tracking";
  const input = new Node();
  input.value = "a @x Do it";
  const looked = [];
  const pending = new Map();
  let timeout = 0;
  const controls = vm.runInContext(
    "const tracker = { signed_in: true, linked: false };"
      + slice("const trackLookups", "let planTrack")
      + "const choice = trackChoice(box, input, () => choice.sync(), () => true); choice",
    Object.assign(loadApp({}), {
      Node, document, box, input, planText, externalLink, clearTimeout: (id) => pending.delete(id),
      setTimeout: (callback) => { pending.set(++timeout, callback); return timeout; },
      api: async (url) => {
        looked.push(url);
        if (url.startsWith("/api/tracker/repo")) return { repo: "acme/docs", visibility: "public", board: { title: "Work", url: "board" } };
        return { issue: { title: "Document the API", open: true, url: "issue" } };
      },
    }),
  );
  controls.sync();
  assert.equal(box.hidden, false);
  assert.match(box.textContent, /Repository.*run isn't tracked until you give a repository/);
  const repo = box.children[1].children.at(-1);
  assert.equal(repo.value, "");
  repo.value = "acme/docs";
  repo.listeners.get("input")();
  assert.equal(planText.trackerOf(input.value), "acme/docs");
  input.value = planText.setTrack(input.value, "acme/docs#42");
  controls.sync();
  while (pending.size) {
    const [id, callback] = pending.entries().next().value;
    pending.delete(id);
    await callback();
  }
  assert.deepEqual(looked.sort(), ["/api/tracker/issues/42?repo=acme%2Fdocs", "/api/tracker/repo?name=acme%2Fdocs"]);
  assert.match(box.textContent, /#42 Document the API in acme[/]docs.*Work board.*anyone can read/);
  // The agent places an issue that names its host, and one of a project's plan (#4430): the page
  // looks up no issue of that number in the tracker, and doesn't hold Run back.
  looked.length = 0;
  for (const [lines, shown, note] of [
    ["project: shop\ntrack: #497", "", /on #497, in the repository project shop has it in/],
    ["project: shop\ntrack: acme/app#497", "acme/app", /on acme[/]app#497, in the repository project shop has it in/],
    ["track: corp.ghe.com/acme/app#497", "corp.ghe.com/acme/app", /on corp[.]ghe[.]com[/]acme[/]app#497, on the host it names/],
  ]) {
    input.value = `${lines}\na @x Do it`;
    controls.sync();
    assert.equal(repo.value, shown, lines);
    assert.equal(repo["aria-invalid"], "false", lines);
    assert.match(box.textContent, note);
    assert.equal(controls.ready(), true, lines);
  }
  assert.deepEqual([pending.size, looked], [0, []]);
}

function peerFolderChoices() {
  const fields = { "#target": new Node(), "#share": new Node(), "#share-field": new Node() };
  fields["#target"].value = "worker";
  const shares = [
    { name: "docs", access: "full", repo: "acme/docs", worktrees: true, checks: ["lint"], mcp: ["files"] },
    { name: "intranet", access: "read-only", repo: "code.example.com/acme/intranet" },
    { name: "notes", access: "full" },
  ];
  vm.runInContext(
    slice("function folderChoiceLabel", "function renderCheckOptions(")
      + "renderShareOptions();",
    Object.assign(loadApp({}), {
      Node, document: { ...document, querySelector: (id) => fields[id] },
      state: { peers: [{ id: "worker", shares }] },
      ACCESS_SHORT: { full: "Full", "read-only": "Read only" },
      targetSquad: () => null, renderMcpOptions() {}, renderCheckOptions() {},
    }),
  );
  assert.deepEqual(fields["#share"].children.map((option) => [option.value, option.textContent]), [
    ["docs", "docs (full, acme/docs)"],
    ["intranet", "intranet (read only, code.example.com/acme/intranet)"],
    ["notes", "notes (full)"],
  ]);
}

async function planItNamesTheIssueOrItsOpenSubIssues() {
  const planTree = vm.runInNewContext(`${fs.readFileSync(path.join(__dirname, "..", "ui", "plan-tree.js"), "utf8")}\n;planTree`, {});
  // What the agent was asked to apply the folder's plan conventions to, and what Plan it said.
  const sent = [];
  const toasts = [];
  // An agent whose folders keep no plan conventions gives the plan back as it is.
  const plan = async (item, all = [], peers = [], applied = (text) => ({ text, notes: [] })) => {
    const composer = { value: "", dispatchEvent() {}, focus() {} };
    await vm.runInContext(slice("function kindOfLabels(", "/** The issue Draft with a model… was opened on")
      + "planFromItem(item, all, 'acme/app');", Object.assign(loadApp({}), {
      planText, planTree, item, all, state: { peers, playbook: "release" },
      $: (id) => id === "#composer-input" ? composer : { close() {} },
      document: { querySelector: () => null }, Event: class {}, toast: (message) => toasts.push(message),
      api: async (to, options) => {
        const { text } = JSON.parse(options.body);
        sent.push([options.method, to, text]);
        return applied(text);
      },
    }));
    return composer.value;
  };
  const item = { number: 7, title: "Crash on start", labels: ["P1", "Bug"] };
  assert.equal(await plan(item), "// 1 wave: #7\nkind: bug\ndo #any issue=#7 Crash on start");
  assert.deepEqual(sent, [["POST", "/api/plans/conventions", "// 1 wave: #7\nkind: bug\ndo #any issue=#7 Crash on start"]]);
  assert.equal(toasts.at(-1), "A plan for #7: check who does each step and how it is checked, then run it");
  assert.equal(await plan({ ...item, labels: ["documentation"] }),
    "// 1 wave: #7\nkind: docs\ndo #any issue=#7 Crash on start");
  assert.equal(await plan({ ...item, labels: ["question"] }), "// 1 wave: #7\ndo #any issue=#7 Crash on start");
  assert.equal(await plan({ ...item, labels: ["task"], parent: 3 }),
    "// 1 wave: #7\ntracker: acme/app\ntrack: #3\nkind: task\ndo #any issue=#7 Crash on start");

  // Its open sub-issues, on #any in the first folder a worker shares.
  const worker = { name: "w1", capabilities: ["copilot"], shares: [{ name: "data" }, { name: "app" }] };
  const closed = { number: 8, title: "Record the crash", state: "closed", children: [] };
  const open = { number: 9, title: "Fix the crash", state: "open", children: [] };
  assert.equal(await plan({ ...item, parent: 3, children: [closed] }, [], [worker]),
    "// 1 wave: #7\ntrack: #3\nkind: bug\ndo #any:app issue=#7 Crash on start");
  assert.equal(await plan({ ...item, parent: 3, children: [closed, open] }, [], [worker]),
    "// 1 wave: #9\ntrack: #7\nkind: bug\ni9 #any:app issue=#9 Fix the crash");

  // Where the folder keeps plan conventions, the composer gets the plan the agent made of
  // them, and the toast adds what it couldn't apply.
  const conventions = "// 1 wave: #7\nkind: bug\nchecks: ci\ndo #devs:app issue=#7 verify=fmt Crash on start\n"
    + "ship after do pr #devs:app labels=windows Crash on start";
  assert.equal(await plan(item, [], [worker], () => ({ text: conventions, notes: ["Squad #web isn't in this profile"] })),
    conventions);
  assert.equal(sent.at(-1)[2], "// 1 wave: #7\nkind: bug\ndo #any:app issue=#7 Crash on start");
  assert.equal(toasts.at(-1),
    "A plan for #7: check who does each step and how it is checked, then run it. Squad #web isn't in this profile.");
}

peerFolderChoices();
Promise.all([render, trackingControls(), planItNamesTheIssueOrItsOpenSubIssues()]).then(() => {
  assert.match(card.textContent, /Issues in acme[/]app.*Tasks: issues in acme[/]tasks [(]private[)].*On the board Tasks board.*Stop tracking tasks/);
  assert.match(card.textContent, /Left open until their sub-issues close.*acme[/]docs#30 Publish docs/);
  console.log(`ok: ${cases.length} plan editor cases, peer folder choices, tracking controls and the Tracker card`);
}).catch((error) => { console.error(error); process.exitCode = 1; });
