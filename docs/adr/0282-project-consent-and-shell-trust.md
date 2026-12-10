# ADR-0282: Project consent for native execution and shell trust

- Status: Accepted
- Date: 2026-12-10

## Context

Two V1 S1 items were still open after the 2026-12-10 reassessment:

- `computer` and Code Mode `run_script` were capability-gated only: an
  installed Accessibility/CGEvent helper or a configured MCP server was enough
  to advertise them. V1 §6.1 requires an explicit experimental opt-in, not a
  probe, because both surfaces execute outside the workspace sandbox.
- Non-GUI `project.add` created a project with the permissive
  `ShellPolicy::default()` and did not record a first-use trust decision. The
  GUI wizard recorded one; the RPC/CLI path did not.

## Decision

### Native execution consent

- Add `ProjectRunPolicy.experimental_tools` (default `false`). It is the
  project-level consent for unsandboxed native execution.
- Add `ToolCapability::ExperimentalTools`. `computer` requires both
  `ComputerHelper` and `ExperimentalTools`; `run_script` requires
  `ExperimentalTools`.
- Runtime tool surfaces resolve the project policy for every budget mode
  (fixed, unlimited, Auto with or without the adaptive bundle). A capability
  probe alone never enables these tools.
- `project-run-policy-set --experimental-tools` / `--no-experimental-tools`
  and the Manage Dash Project RunPolicy sheet expose the decision. Default off.
- This is advertisement/consent only. Approvals, task contracts, effect
  receipts, GUI lease, audit, Verifier, and Integrator gates are unchanged;
  neither surface becomes an OS sandbox.

### Recorded shell trust on project add

- `AddProjectParams.shell_trust` accepts `hardened` or `standard`.
- Omitted trust defaults to **hardened**: shell `network=deny`,
  `restrict_home=true`, `read_jail=true`. `standard` records the permissive
  policy explicitly.
- The daemon writes the policy row immediately after adding the project and
  removes the project if the policy write fails. An unknown value fails closed
  with `SHELL_TRUST_INVALID` before insertion.
- `vp project-add` defaults to hardened; `--standard-shell` is the explicit
  permissive opt-in, and `--hardened-shell` remains for clarity. The GUI wizard
  keeps its existing choice and policy write; a project created without an
  explicit trust value is hardened until changed.
- This records the first-use decision; it does not claim a full read/network
  sandbox. CLI commands still run under the existing Seatbelt write policy and
  `ShellPolicy` narrowing rules.

## Limits

- `run_script` is still in-process QuickJS with capability-minimal bindings,
  not a separate OS sandbox. `computer` still runs with the logged-in user's
  TCC/CGEvent authority.
- `shell_trust` records the policy decision; it does not make arbitrary reads,
  network allow, or daemon-mediated writes confined.
- Auto-budget fallbacks on a failed budget probe keep the historical
  permissive surface except for the project consent flag where a policy read is
  available; no approval, contract, or sandbox gate is bypassed.
- The GUI RunPolicy sheet is the operator surface; an out-of-date client that
  omits `experimental_tools` decodes as off.

## Verification

- Tool bundle tests pin the new capability, gate membership, permissive
  default vs conservative `none()`, and the `computer` helper+consent pair.
- Bundle-surface tests pin default-off behavior and explicit project opt-in
  for both fixed and Auto surfaces.
- Daemon tests pin default hardened policy, explicit standard policy, and
  `SHELL_TRUST_INVALID` with no project row.
- CLI tests pin `--standard-shell` parsing and `project-run-policy-set`
  experimental flags; Swift tests pin decode/default/encode of
  `experimental_tools`.
- Full-workspace and Swift suites are recorded in the next preflight.
