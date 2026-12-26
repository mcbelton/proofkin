# Performance analysis

Slowest: GET /api/runs/{id} (14 steps: 174.2 ms median in the review rerun)

For #3691 the target was under 300 ms with 901 saved runs. The Windows test worker
made five sequential HTTP requests per run against a temporary profile after loading
the first list page. Every step had signed evidence. Times include the loopback request
and response, not profile creation or index startup. These are not live boss timings.

| Steps | Server before | Server after | Review before | Review after | Review after range |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 3 | 446.9 ms | 35.4 ms | 410.0 ms | 52.3 ms | 44.5-63.6 ms |
| 14 | 680.8 ms | 152.3 ms | 648.4 ms | 174.2 ms | 167.7-180.2 ms |

Before and after are medians. The review repeated the test in isolation, first with
the original handler, full scan and separate preview verification, then with the
shared blocking read. Both runs met the target on all five requests after the change.
Five samples per run
are too few for a tail-latency estimate. To repeat the measurement:

```text
cargo test --locked --test ui opening_short_and_long_evidence_runs_among_901_saved_runs -- --exact --nocapture
```

## F1: Read resume links from the runs index

Cause: A full scan parsed every saved record to find the runs resuming one run.

Where: `src/ui/runs.rs` `run_details`, `src/runs/index.rs` `RunIndex::snapshot`.

Fix: Use the in-memory list snapshot for `resumed_by`, without refreshing other
records. Run the detail read on a blocking worker.

## F2: Verify each signed step once per request

Cause: The resume preview loaded and verified the run a second time. With only F1,
the 14-step median was still 471.9 ms on the worker.

Where: `src/ui/runs.rs` `run_resume_json`, `src/resume.rs` `prepare_preview`.

Fix: Share the report's fresh verification results with its preview. Never cache them
across requests or use them to start a resume.

## Cold loads (#3688)

The four live-boss loads in #3688 are a baseline, not measurements of either
fixture. `GET /api/state` had the highest reported maximum (163 ms; three misses
in four loads). `GET /api/skills` reached 112 ms and `GET /api/workers` 101 ms.
The longest tasks took 215, 189, 233 and 198 ms: two misses. These are maximum
budgets, not percentiles.

The report rejected synthetic 100.001 ms answers and 200.001 ms tasks separately
on both fixture paths, and accepted 100 and 200 ms. This checks the gate, not the
page's speed. Browser measurements are still needed: compare `live_shaped.cold`
and `cold` in `e2e/perf-report/results.json` from `npm run perf` in `e2e`.

## F3: Keep snapshot work off the cold request path

Cause: The original state handler waited for a serialized snapshot including
peer and task locks. The live maxima alone do not isolate lock time.

Where: `src/ui/live.rs` `state`, `StateChanges::read` and `snapshot`.

Fix: Publish the state and delta history together. Serve the published state
and skills without waiting for the refresh slot and serialize the shared rows
directly. Only a state read after a change the snapshot doesn't show yet waits,
for the refresh that shows it; each state read checks the shared folders' few
files for one. Session authentication still reads the authoritative device list.
Check the slowest request per endpoint, including repeats, against 100 ms.

## F4: Check which first-draw work can wait

Cause: The original state draw flushed peers and tasks alongside the feed.
Whether that explains the tasks over 200 ms is unconfirmed.

Where: `ui/app/70-live.js` `loadState` and its `flushRedraws` call.

Fix: Yield after the feed and after the peer cards. Verify the longest task
against 200 ms on both fixtures and inspect the cold trace's named stacks
and script/layout breakdown if it still exceeds the limit.

## Resume preview (#3965)

Slowest: GET /api/runs/{id}/resume-preview/placements (47.0 ms after the split)

One Windows worker sample per version, not percentiles or live boss measurements.
The #3887 profile had 930 indexed runs, 927 unrelated pull request receipts, 11 peers,
two squads and repository conventions. The four-step `unstarted` run was cancelled
with no steps done. The 300 ms budget applies to the first HTTP answer, including the
loopback round trip, not to preparing the profile or listing alternatives.

| GET | Load and checks | Ledger | Base preflight | 52 candidate preflights, each | HTTP total |
| --- | ---: | ---: | ---: | ---: | ---: |
| Original preview | 4.40 ms | 0.16 ms | 2.40 ms | 1.59–2.08 ms | 104.78 ms |
| Split preview | 3.54 ms | 0.21 ms | none | none | 9.58 ms |
| Placements | 1.01 ms | none | 2.71 ms | 4.98–12.49 ms | 46.98 ms |

## F5: Keep placement checks out of the first answer

Cause: The unchanged plan and 13 moves per step took 92.86 ms in serial preflights,
89% of the original request. This fixture did not reproduce the live 15.4 s delay.

Where: `src/ui/runs.rs` `resume_preview` and `resume_placements`, `src/resume.rs`
`Resumed::placements`, `ui/resume.js` `openResumeDialog`.

Fix: Return reuse and rerun choices first. Check moves separately with up to 16 workers,
keeping the original ordering. Individual checks took longer concurrently, but overlapped:
their summed durations (549.21 ms including the base) are not wall time. Neither read
supplies the start checks. Repeat with:

```text
cargo test --locked --lib ui::runs::timing::a_cancelled_four_step_preview_among_930_runs_takes_under_300_ms_without_preflight -- --exact --nocapture
```
