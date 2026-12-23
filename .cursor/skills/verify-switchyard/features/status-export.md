# Status and export

Status and export let an operator read mission state and a ledger snapshot without taking the owner lock, including while another process holds `mission lock`.

## Sub-features

- `status-readonly` returns `readOnly: true` and does not require the owner lock.
- `export-stdout` writes `switchyard` ledger export JSON to stdout.
- `export-out` writes a new file and prints a receipt.
- `status-during-lock` still reads while `mission lock` holds the owner lock.
- `create-during-lock` refuses a mutating create with `second_active_owner`.

## How to get to it (user POV)

- Run `switchyard mission status --db <ledger>` or with `--mission <id>`.
- Run `switchyard mission export --db <ledger> --mission <id>`.
- Run `switchyard mission export --db <ledger> --mission <id> --out <new file>`.
- Run `switchyard mission lock --db <ledger>` and hold stdin open.

## Driving it with control-switchyard

Preconditions:

- A mission exists on `$DB`.
- `control-switchyard doctor` reports `doctor=healthy`.

- **Status.** Run `mission status --db "$DB" --mission "<missionId>"`. Exit code `0`, `readOnly` is `true`, `missions[0].missionId` matches.
- **Export stdout.** Run `mission export --db "$DB" --mission "<missionId>"`. Exit code `0`, JSON includes `ledgerSchemaVersion` `12` and the same `missionId`.
- **Export file.** Run `mission export --out "$SCRATCH/export.json"`. Exit code `0`, stdout is a receipt with `ok`, `out`, `bytes`, and `sha256`. `$SCRATCH/export.json` exists.
- **Hold lock.** Run `control-switchyard hold-lock`. Evidence `lock-hold.json` contains `"holding":true`.
- **Status while held.** Run `mission status --db "$DB"`. Exit code `0`.
- **Create while held.** Run `mission create` against the same `$DB`. Exit code `2`, stderr `error.category` is `second_active_owner`.
- **Release.** Run `control-switchyard release-lock`.
- **Proof.** Keep status stdout, export stdout, export receipt, lock JSON, and the `second_active_owner` stderr.

## Gotchas

- `mission status` does not migrate, dispatch, or prove workspace quiescence.
- `--out` must be a new path. An existing file is `export_target_exists`.
- `mission lock` holds until stdin closes. Use `hold-lock` / `release-lock`; do not leave the holder running after the recipe.
- Export of a missing ledger under a missing parent creates nothing and returns `not_found`.
