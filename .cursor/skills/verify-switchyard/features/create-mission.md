# Create a mission

Create lets an operator open a draft mission from a local Git repository, freeze an objective and acceptance string, and read that draft back without taking the owner lock.

## Sub-features

- `create-draft` records a draft mission and prints `missionId`.
- `create-status` shows the same draft from `mission status`.
- `create-acceptance-required` refuses empty or whitespace-only `--acceptance` before writing a mission.
- `create-one-active` refuses a second create while a nonterminal mission exists.
- `create-head-stable` leaves the source repository `HEAD` unchanged.

## How to get to it (user POV)

- Run `switchyard mission create --db <ledger> --repo <repo> --issue <n> --objective <text> --acceptance <text>`.
- Run `switchyard mission status --db <ledger> --mission <missionId>`.

## Driving it with control-switchyard

Preconditions:

- `control-switchyard launch` and `doctor=healthy`.
- `$DB` does not exist yet.
- `$REPO` is the scratch Git repo from launch.

- **Create draft.** Run `CLI_LABEL=create control-switchyard cli -- mission create --db "$DB" --repo "$REPO" --issue 1 --objective "Describe the change" --acceptance "Checks pass"`. Exit code `0`, stdout JSON has `"ok":true`, `mission.phase` is `draft`, `mission.revision` is `1`, and `mission.missionId` starts with `m-`.
- **Confirm status.** Run `CLI_LABEL=status control-switchyard cli -- mission status --db "$DB" --mission "<missionId>"`. Exit code `0`, top-level `readOnly` is `true`, and `missions[0].phase` is `draft`.
- **Source HEAD.** Compare `git -C "$REPO" rev-parse HEAD` with `mission.baseSha` from create. They match.
- **Refuse blank acceptance.** On a second launch, or after this mission is cancelled, run create with `--acceptance "   "`. Exit code `2`, stderr `error.category` is `guard_failed`.
- **Refuse second active mission.** While the draft is still active, run create again with `--issue 2`. Exit code `2`, stderr `error.category` is `active_mission_exists`.
- **Proof.** Keep the create stdout, the status stdout, and both refusal stderr files under the evidence directory. Status still shows one draft mission.

## Gotchas

- Omitting `--acceptance` is a clap error, not the `guard_failed` JSON path. Pass a whitespace value to prove the host refusal.
- `mission create` reads Git and does not call GitHub.
- `--runtime confined-pi` is a different runtime. This recipe stays on the default FakeRuntime.
- A successful create writes `<db>.owner.lock` beside the ledger. Later mutating commands reuse that lock file.
