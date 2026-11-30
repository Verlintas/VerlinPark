# Prompt ablation: plan-worker-chain (2026-11-30)

Status: **descriptive 3+3 live comparison; not a statistical or model-quality
claim**. This measures one task, one model, one host, and one fixture family.

> Postscript: a further engineering/audit contract (read before planning,
> reviewable micro-versions, self-contained acceptance, delivery gate) was
> added after this ablation. These numbers do **not** evaluate that contract;
> a new ablation is required.

## Setup

| Variant | Prompt source | Fixture | Runtime |
|---|---|---|---|
| Baseline | `4f42740` (before the evidence/review prompt hardening) | `plan-worker-chain` with the exact-content fixture fix | `vp-bench` 32 MiB stack fix |
| Current | `3ba8316` (hardened evidence/review prompt) | same fixture and acceptance | same stack fix |

- Provider: DeepSeek `deepseek-flash`, endpoint `https://api.deepseek.com`.
- Scenario: `plan-worker-chain` (Leader → Manager → Worker → Verifier → Integrator),
  one exact 32-byte file.
- Trials: 3 per variant, sequential, real provider. No fake provider.
- Prices: benchmark illustrative USD/M (input 3, output 15, cache-read 0.3,
  cache-write 3.75). These are **not** DeepSeek billing.
- The baseline was built in a temporary worktree with only the fixture and
  32 MiB-stack fixes applied, so the prompt is the only intended variable.

## Results

| Metric | Baseline (`4f42740` + fixes) | Current (`3ba8316`) | Delta |
|---|---:|---:|---:|
| Solved | 3/3 | 3/3 | 0 |
| Verifier approved | 3/3 | 3/3 | 0 |
| Merged | 3/3 | 3/3 | 0 |
| Retries | 0 | 0 | 0 |
| Mean tokens | 212,716.7 | 293,525.0 | **+38.0%** |
| Mean illustrative cost | $0.176613 | $0.188617 | **+6.8%** |
| Mean cache read | 91.7% | 97.2% | +5.5 pp |
| Mean wall clock | 43.1 s | 47.5 s | +10.2% |
| Mean provider calls | 16.3 | 22.0 | +34.7% |
| Mean tool calls | 19.7 | 25.3 | +28.8% |

Per-trial spread was large in both arms (baseline tokens 151k–278k; current
221k–406k), so these means are descriptive only.

## Interpretation

- On this **single-file, no-test** task, the evidence/review prompt did not
  improve solved, Verifier, or merge outcomes; both variants passed 3/3.
- The current prompt used more tokens, more provider calls, more tools, more
  wall time, and slightly more illustrative cost. Cache read was higher, but
  did not offset the extra tokens.
- This task does not exercise the clauses that matter: failing tests, stale
  evidence, contradictory Worker claims, or missing acceptance evidence. It
  mostly measures whether the model performs extra verification ceremony on a
  32-byte file.
- Do not conclude that the hardened prompt is worse in general, and do not
  conclude that it is better. The next useful ablation is a bug-fix task with
  a failing test and a plausible shortcut, where the evidence contract can
  change behavior.
- If this overhead is considered too high for small tasks, the next prompt
  iteration should add proportional verification ("smallest sufficient checked
  evidence") rather than removing the evidence/verifier-independence rules.

## Follow-up: bugfix-failing-test 3+3

The scenario `bugfix-failing-test` adds a real failing `unittest` suite. The
fixture test file must remain byte-identical, the harness runs
`python3 -m unittest -q` in the worktree, and the normal Verifier/Integrator
gates still apply. Same baseline/current setup, same DeepSeek model and
pricing profile, 3 trials per arm.

| Metric | Baseline | Current | Delta |
|---|---:|---:|---:|
| Solved | 3/3 | 3/3 | 0 |
| Verifier approved | 3/3 | 3/3 | 0 |
| Merged | 3/3 | 3/3 | 0 |
| Retries | 0 | 0 | 0 |
| Mean tokens | 388,082.3 | 368,416.0 | **−5.1%** |
| Mean illustrative cost | $0.291443 | $0.276871 | **−5.0%** |
| Median cache read | 96.8% | 97.0% | ~0 |
| Mean wall clock | 68.5 s | 57.8 s | **−15.5%** |
| Mean provider calls | 26.7 | 25.7 | −3.7% |
| Mean tool calls | 36.3 | 33.7 | −7.1% |

Both arms protected `test_calc.py` and passed the harness-run test suite.
Current was slightly cheaper and faster on average, but per-trial spread is
large (baseline 319k–504k tokens; current 274k–481k), so this is descriptive,
not a significance claim. The task is still easy for both variants; a harder
bug or a fault-injected misleading shortcut is needed to separate them.

## Harness findings

- The first live plan attempt failed because the fixture acceptance did not
  state the exact target content and `max_turns` was 8. Both are fixed in
  `ad86794` with a regression test.
- A 3-trial run initially overflowed `vp-bench`'s default 2 MiB tokio worker
  stack before writing a report. `3ba8316` gives `vp-bench` the same explicit
  32 MiB stack budget as `vp-cli`; the rerun completed 3/3.

## Limits

- 3 trials per arm cannot establish significance or a general ranking.
- One scenario, one model, one host, one pricing profile.
- The baseline is a synthetic worktree build, not a released binary.
- Report prices are illustrative and may differ from the actual provider bill.
- Raw reports remain local benchmark artifacts; no API key or prompt text is
  stored in them.

## Reproduction

```bash
# Current variant
vp bench run --provider real --allow-real-provider \
  --scenario plan-worker-chain --repetitions 3 --output ./current

# Baseline: build 4f42740 + the fixture/stack fixes in a worktree, then
./vp-bench run --provider real --allow-real-provider \
  --scenario plan-worker-chain --repetitions 3 --output ./baseline

vp bench compare ./baseline/<stem>.json ./current/<stem>.json
```

Real-provider mode requires the documented `VERLINPARK_BENCH_*` environment
gate. Never commit provider keys.
