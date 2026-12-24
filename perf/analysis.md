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
