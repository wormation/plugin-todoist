# Todoist for Wormation

Use `todoist.tasks` on Wormation v0.29.0 or later with protocol 0.3 activated
across the fleet. Check the release asset against its GitHub SHA-256 digest.
Approve only `api.todoist.com` and the Todoist credential type. Save the API
token in a Todoist credential and select it on the node. The host supplies
the bearer header. The API base is `https://api.todoist.com/api/v1`.

Import `smoke.json`, bind a test credential and supply an input such as
`[{"project":"projA"}]` with your project ID. **List Project Tasks** emits
one item per input, even for an empty project: `{"tasks":[],"nextCursor":null}`.
Tasks retain their labels and due dates. When `nextCursor` is non-null, use
`{{ $json.nextCursor }}` as the starting cursor of another List with the
same project ID and page size. Stop at `null`. The default is one page of
up to 50 tasks. Each input can read up to ten pages and return up to 2 MiB.
Split workloads over 1,024 possible requests (items × maximum pages) before
dispatch, or keep those workloads native.

**Get Task** reads `{{ $json.id }}` by default. For the first task from a
nonempty List, set Task ID to `{{ $json.tasks[0].id }}`. Get returns the
task directly, so the next node can use `{{ $json.id }}`.

**Create Task** uses `{{ $json.content }}` and an optional project and due
date. Use `YYYY-MM-DD` or an RFC 3339 instant with offset. Only the receipt
`{"id":"taskA","commandId":"4bc39abd-e9c7-4b6a-9c2c-7ce87b048900"}` reaches
the next node. Supply a stable, unique command UUID per
logical write for manual replay with the same arguments. Otherwise the
plugin derives a UUID from run, node, input index and execution time.
There is no automatic retry. Check the project before repeating a write
if its acknowledgement was lost.

## Upgrading from 0.1.0 to 0.1.1

This compatible rebuild uses SDK 0.3.0 with `guest-v3`. Task fields, output
counts, execution grants and host requirements are unchanged. Keep 0.1.0,
its credential and its approvals enabled for published flows and queued runs.
Install and approve 0.1.1 separately. Review the upgrade in a draft, select
an approved credential and check the read-only smoke flow, empty projects,
pagination and downstream write counts before publishing. To roll back,
restore the prior revision and verify its original pin without replaying Create.

## Verification

Build the debug server and run `python3 crates/plugin-host/fixtures/mock_worker.py`
in the compatible core checkout. With Docker available, run here using a
fresh bundle path:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
sh build.sh
wasm-tools component wit plugin.wasm  # export wormation:node/node@0.3.0
../../wormation/target/debug/wormation-server plugin pack \
  --manifest manifest.toml --component plugin.wasm --output target/todoist.wormation-plugin
python3 -B parity.py
```

Parity uses a disposable database and loopback transport. It compares native
and installed requests and outputs, runs the imported smoke flow and checks
cursor and ID expressions in a saved and reopened draft.

- Add `--previous PATH` with the published 0.1.0 bundle to test a reviewed
  upgrade and rollback.
- Use `--export-smoke smoke.json` when updating the package pin, then rerun
  without that flag to verify the checked-in file.
- Use `--bundle PATH --marketplace` for a published bundle. The native
  replacement catalog still targets 0.1.0; run `--migration` only with that
  original `--bundle`.

Releases use the [Wormation release action](https://github.com/wormation/plugin-release-action) on version tags matching the package manifest.
