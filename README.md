# Todoist for Wormation

Use `todoist.tasks` on Wormation v0.29.0 or later with protocol 0.3 activated
across the fleet. Check the release asset against its GitHub SHA-256 digest.
Approve only `api.todoist.com` and the Todoist credential type. Save the API
token in a Todoist credential and select it on the node. The host supplies
the bearer header. The API base is `https://api.todoist.com/api/v1`.

Import `smoke.json`, bind a test credential and supply one item with a
`project` ID to list active tasks. List returns `tasks` and `nextCursor`.
Use the cursor with the same project and page size. Each input can read
up to ten pages of 50 tasks and return up to 2 MiB. Keep workloads over
1,024 possible requests (items × maximum pages) native or split them first.
Get returns the task for `{{ $json.id }}`.

Create uses `{{ $json.content }}` and an optional project and due date.
Use `YYYY-MM-DD` or an RFC 3339 instant with offset. The Sync API returns
the task `id` and `commandId`. Supply a stable, unique command UUID per
logical write for manual replay with the same arguments. Otherwise the
plugin derives a UUID from run, node, input index and execution time.
There is no automatic retry. Check the project before repeating a write
if its acknowledgement was lost.

## Verification

Run `cargo test --locked`, `sh build.sh`, then `wormation-server plugin pack
--manifest manifest.toml --component plugin.wasm --output target/todoist.wormation-plugin`.
Build `python3 crates/plugin-host/fixtures/mock_worker.py` from the compatible
core checkout alongside its debug server. Run `python3 -B parity.py` here.
The isolated transport compares both implementations without a live account.
For a published bundle use `--bundle PATH --marketplace --migration` with
the corresponding core replacement catalog.

Releases use the [Wormation release action](https://github.com/wormation/plugin-release-action) on version tags matching the package manifest.
