# Pause, cancel, and successor

Pause, cancel, and successor let an operator stop a live mission, settle cancellation, and open a new draft that points at the closed source. Resume requires explicit authorization.

## Sub-features

- `pause-draft` moves `draft` to `pausing` with `resumeTarget` `draft`.
- `pause-confirm` moves `pausing` to `paused` with `confirm_stopped`.
- `resume-unauthorized` refuses `resume` without `"authorized":true`.
- `resume-authorized` returns to the saved `resumeTarget`.
- `cancel-settle` moves a nonterminal mission through `cancelling` to `cancelled`.
- `successor-draft` creates a new `draft` whose `successorOfMissionId` is the cancelled source.

## How to get to it (user POV)

- Run `switchyard mission command --kind pause`.
- Run `switchyard mission command --kind confirm_stopped`.
- Run `switchyard mission command --kind resume --payload '{"authorized":true}'`.
- Run `switchyard mission command --kind cancel`, then `--kind confirm_cancelled`.
- Run `switchyard mission successor --mission <terminalMissionId>`.

## Driving it with control-switchyard

Preconditions:

- A draft mission exists from [Create a mission](./create-mission.md).
- `control-switchyard doctor` reports `doctor=healthy`.

- **Pause.** Run `mission command --kind pause --expected-revision 1`. Exit code `0`, `mission.phase` is `pausing`, `mission.resumeTarget` is `draft`.
- **Confirm stopped.** Run `mission command --kind confirm_stopped --expected-revision <revision>`. Exit code `0`, `mission.phase` is `paused`.
- **Refuse resume.** Run `mission command --kind resume --expected-revision <revision>`. Exit code `2`, stderr message contains `resume requires explicit authorization`.
- **Resume.** Run `mission command --kind resume --expected-revision <revision> --payload '{"authorized":true}'`. Exit code `0`, `mission.phase` is `draft`.
- **Cancel.** Run `mission command --kind cancel --expected-revision <revision>`. Exit code `0`, `mission.phase` is `cancelling`.
- **Confirm cancelled.** Run `mission command --kind confirm_cancelled --expected-revision <revision>`. Exit code `0`, `mission.phase` is `cancelled`.
- **Successor.** Run `mission successor --db "$DB" --mission "<cancelledMissionId>"`. Exit code `0`, new `mission.phase` is `draft`, `mission.successorOfMissionId` is the cancelled id, objective matches the source when no override is passed.
- **Proof.** `mission status` lists the cancelled source and the successor draft.

## Gotchas

- FakeRuntime pause often lands in `pausing` with empty `pendingCommands`. Still run `confirm_stopped`; do not assume pause itself reaches `paused`.
- `resume` without payload uses default `{}` and fails the authorization guard.
- A paused mission is still active. `mission create` stays `active_mission_exists` until cancel settles.
- Successor refuses a live source with `successor_source_not_terminal`.
- Terminal missions reject later transition commands with `terminal_immutable`.
- `pause` during `publishing` is not an allowed edge.
