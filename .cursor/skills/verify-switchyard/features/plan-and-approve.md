# Plan and approve

Plan and approve lets an operator freeze planning, admit a plan from a file, approve that plan digest, and on FakeRuntime carry the same mission through verification observations to review approval.

## Sub-features

- `plan-start` moves `draft` to `planning`.
- `plan-file` admits `mission plan --file` and stores `planDigest`.
- `plan-approve` moves `awaiting_plan_approval` to `implementing`.
- `plan-review` records FakeRuntime `implementation_settled` and `verification_pass`, then `approve_review` to `approved`.
- `plan-skip-refused` refuses `approve_plan` from `draft`.

## How to get to it (user POV)

- Run `switchyard mission command --kind start_planning --expected-revision <n>`.
- Run `switchyard mission plan --file <path> --quiescent true`.
- Run `switchyard mission command --kind approve_plan --payload '{"planDigest":"<digest>"}'`.
- Run `switchyard mission notify` with `implementation_settled` and `verification_pass` on FakeRuntime.
- Run `switchyard mission command --kind approve_review --payload '{"digest":"<contentDigest>","rationale":"<text>"}'`.

## Driving it with control-switchyard

Preconditions:

- A draft mission exists from [Create a mission](./create-mission.md).
- `control-switchyard doctor` reports `doctor=healthy`.
- `control-switchyard seed-plan-file` has printed the plan path.

- **Refuse skip.** From `draft` revision `1`, run `mission command --kind approve_plan --expected-revision 1 --payload '{"planDigest":"sha256:00"}'`. Exit code `2`, stderr `error.category` is `illegal_transition`.
- **Start planning.** Run `mission command --db "$DB" --mission "<missionId>" --kind start_planning --expected-revision 1`. Exit code `0`, `mission.phase` is `planning`, `mission.inputsFrozen` is `true`.
- **Admit plan file.** Run `mission plan --db "$DB" --mission "<missionId>" --file "<planPath>" --quiescent true`. Exit code `0`, `mission.phase` is `awaiting_plan_approval`, `mission.planDigest` starts with `sha256:`.
- **Approve plan.** Run `mission command --kind approve_plan --expected-revision <revision> --payload '{"planDigest":"<planDigest>"}'`. Exit code `0`, `mission.phase` is `implementing`.
- **Settle implementation.** Run `mission notify --json-body '{"kind":"implementation_settled","quiescent":true}'`. Exit code `0`, `mission.phase` is `verifying`.
- **Record pass.** Run `mission notify` with `kind` `verification_pass`, `contentDigest` equal to status `contentDigest`, `evidence` `ok`, `requirements` `["Checks pass"]`, and `completeness` `complete`. Exit code `0`, `mission.phase` is `awaiting_review`.
- **Approve review.** Run `mission command --kind approve_review --payload '{"digest":"<contentDigest>","rationale":"looks good"}'`. Exit code `0`, `mission.phase` is `approved`, `mission.reviewedDigest` equals `contentDigest`.
- **Proof.** `mission status` shows `approved`. `mission export` shows `attempt.planBody` equal to the plan file bytes, including the trailing newline.

## Gotchas

- `mission plan --file` keeps file bytes verbatim. Do not trim the plan text before comparing export `planBody`.
- `--quiescent` is required and accepts only `true` or `false`.
- Default verifier `switchyard.verifier.v1` has `"executes":false`. `mission verify` then returns `verifier_gate_unavailable`. The FakeRuntime review path uses `verification_pass` notify instead.
- `mission verify` is the host gate only for `switchyard.verifier.rust-verify.v1`, which needs Linux confinement. An unmet confinement precondition is a skip, not a pass.
- `publish` from `approved` still requires `"authorized":true` and currently fails closed with `publication requires explicit authorization` unless that flag is set. This host does not write to GitHub.
- `approve_plan` payload uses `planDigest`. `approve_review` payload uses `digest` and `rationale`.
