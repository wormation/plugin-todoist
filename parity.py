"""Verify the installed Todoist guest without contacting Todoist."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs, urlsplit
from uuid import UUID

ORIGIN = "https://api.todoist.com"
TOKEN = "todoist-fixture-sentinel"
COMMAND = "4bc39abd-e9c7-4b6a-9c2c-7ce87b048900"
ITEM = dict(id="taskA", content="Café & tea", project="projA", command=COMMAND)
PREVIOUS_SHA = "1fb3eaf516ae1e170c9331df8bcd9cec8d623002f02dabea61ee5d0540dd1190"
TASK = dict(id="taskA", content="Café & tea", labels=["tea", "shop"], due={"date": "2028-02-29"})


def smoke(kind, recipe):
    return {"format": 1, "variables": {}, "flows": [{
        "key": "59ee5507-0c09-4425-aed2-218a90b744ab", "name": "Todoist · list project tasks",
        "credentials": [{"type": recipe, "name": "Todoist smoke account"}],
        "settings": {"tags": ["node-smoke-test"]},
        "definition": {"edges": [{"from": "start", "to": "tasks"}], "nodes": [
            {"id": "start", "type": "trigger.start", "position": {"x": 0, "y": 0}, "config": {}},
            {"id": "tasks", "type": kind, "position": {"x": 270, "y": 0},
             "config": {"operation": "list", "credential": "rustmation:credential:0",
                        "projectId": "{{ $json.project }}", "pageSize": 50}},
        ]},
    }]}


def deny_retry(call, node, config):
    flow = call("FlowService/CreateFlow", name="Retry rejection")["flow"]
    start, = flow["nodes"]
    flow.update(nodes=[start, dict(id="step", type=node, configJson=json.dumps(config),
        settings={"retry": {"maxAttempts": 2}})], edges=[{"from": start["id"], "to": "step"}])
    for method, params in [
        ("FlowService/SaveFlow", dict(flow=flow, expectedDraftVersion=flow["draftVersion"])),
        ("RunService/StartRun", dict(flowId=flow["id"], draft=flow, inputJson=json.dumps([ITEM]))),
    ]:
        try:
            call(method, **params)
        except RuntimeError as err:
            assert "retry" in str(err).lower(), err
        else:
            raise AssertionError(f"{method} accepted automatic retries")


def activate(api, call, bundle, marketplace=False):
    component = base64.b64decode(json.loads(bundle.read_bytes())["component"], validate=True)
    if bundle == Path("target/todoist.wormation-plugin"):
        assert component == Path("plugin.wasm").read_bytes()
    plugin = api.install(call, bundle, "wormation/plugin-todoist" if marketplace else None)
    kind, = plugin["kinds"]
    assert kind == f"tenantpkg.todoist.todoist.tasks@{plugin['version']}:{hashlib.sha256(component).hexdigest()}"
    request, = plugin["credentialRequests"]
    activation = dict(package="todoist", version=plugin["version"], enabled=True,
                      hosts=["api.todoist.com"], approvedTypes=[request["id"]],
                      installation=plugin["installation"], acknowledgeUnsigned=True)
    call("PluginService/SetPluginActivation", **activation)
    return kind, request["id"], activation


def execute(call, flow):
    run = call("RunService/StartRun", flowId=flow["id"], draft=flow, inputJson=json.dumps([ITEM]))["runId"]
    call("RunService/WatchRun", runId=run)
    state = call("RunService/GetRun", runId=run)["state"]["run"]
    assert state["status"] == "succeeded", state.get("error")

    def output(node):
        data = call("RunService/GetNodeData", runId=run, nodeId=node, side="DATA_SIDE_OUTPUT")
        assert TOKEN not in json.dumps(data)
        return json.loads(data["itemsJson"])
    return output


def check_smoke(call, flow_id, kind, account, calls):
    flow = call("FlowService/GetFlow", id=flow_id)["flow"]
    step = next(n for n in flow["nodes"] if n["id"] == "tasks")
    assert step["type"] == kind and json.loads(step["configJson"])["credential"] == account
    expected = [{"tasks": [TASK], "nextCursor": "next+/1="}]
    calls.clear()
    assert execute(call, flow)("tasks") == expected and len(calls) == 1
    flow["nodes"].extend([
        dict(id="next", type=kind, configJson=json.dumps(dict(operation="list", credential=account,
             projectId="projA", cursor="{{ $json.nextCursor }}"))),
        dict(id="get", type=kind, configJson=json.dumps(dict(operation="get", credential=account,
             taskId="{{ $json.tasks[0].id }}"))),
        dict(id="out", type="core.set", configJson=json.dumps(dict(keepOnlySet=True,
             assignments=[dict(name="task", value="{{ $json.id }}")]))),
    ])
    flow["edges"].extend([{"from": "tasks", "to": "next"}, {"from": "next", "to": "get"},
                          {"from": "get", "to": "out"}])
    call("FlowService/SaveFlow", flow=flow, expectedDraftVersion=flow["draftVersion"])
    calls.clear()
    output = execute(call, call("FlowService/GetFlow", id=flow_id)["flow"])
    assert output("tasks") == expected and output("next") == [{"tasks": [TASK], "nextCursor": None}]
    assert output("get") == [TASK] and output("out") == [{"task": "taskA"}]
    assert [c[0] for c in calls] == ["GET"] * 3
    print("Imported smoke and reopened List → List → Get → Edit Fields passed")


def pin_previous(api, call, previous):
    assert hashlib.sha256(previous.read_bytes()).hexdigest() == PREVIOUS_SHA
    kind, recipe, _ = activate(api, call, previous)
    account = call("CredentialService/CreateCredential", name="Previous account", type=recipe,
                   fields={"token": TOKEN})["credential"]["id"]
    flow = call("FlowService/CreateFlow", name="Todoist upgrade")["flow"]
    start, = flow["nodes"]
    flow.update(nodes=[start, dict(id="tasks", type=kind, configJson=json.dumps(
        dict(operation="get", credential=account)))], edges=[{"from": start["id"], "to": "tasks"}])
    saved = call("FlowService/SaveFlow", flow=flow, expectedDraftVersion=flow["draftVersion"])["flow"]
    call("VersionService/PublishFlow", flowId=flow["id"], expectedDraftVersion=saved["draftVersion"],
         expectedPublishedVersion=saved.get("publishedVersion", "0"))
    return call("FlowService/GetFlow", id=flow["id"])["flow"]


def check_upgrade(call, pinned, kind, account, calls):
    flow = call("FlowService/GetFlow", id=pinned["id"])["flow"]
    assert flow["nodes"] == pinned["nodes"] and flow["draftVersion"] == pinned["draftVersion"]
    calls.clear()
    assert execute(call, flow)("tasks") == [TASK]
    step = next(n for n in flow["nodes"] if n["id"] == "tasks")
    config = dict(operation="get", credential=account)
    selection = dict(nodeId="tasks", source=step["type"], target=kind, configJson=json.dumps(config))
    review = call("FlowService/ReviewPluginUpgrade", flow=flow, selection=[selection])
    assert review["diagnostics"][0]["status"] == "Ready", review["diagnostics"]
    patch, = review["patch"]
    step.update(type=patch["target"], configJson=patch.get("configJson") or selection["configJson"])
    call("FlowService/SaveFlow", flow=flow, expectedDraftVersion=flow["draftVersion"])
    saved = call("FlowService/GetFlow", id=flow["id"])["flow"]
    step = next(n for n in saved["nodes"] if n["id"] == "tasks")
    assert step["type"] == kind and json.loads(step["configJson"]) == config
    assert saved["publishedVersion"] == pinned["publishedVersion"]
    assert execute(call, saved)("tasks") == [TASK]
    restored = call("VersionService/RestoreVersion", flowId=flow["id"], version=pinned["publishedVersion"],
                    expectedDraftVersion=saved["draftVersion"])["flow"]
    assert restored["nodes"] == pinned["nodes"] and [c[0] for c in calls] == ["GET", "GET"]
    print("Published 0.1.0 pin, reviewed upgrade and rollback passed")


def compare(api, bundle, args):
    legacy = json.loads(bundle.read_bytes())["manifest"]["version"] == "0.1.0"
    if args.migration and not legacy:
        raise ValueError("--migration requires the catalog's pinned 0.1.0 --bundle")
    if legacy:
        assert not args.previous and not args.export_smoke
        assert hashlib.sha256(bundle.read_bytes()).hexdigest() == PREVIOUS_SHA
    calls = []
    mode = "get"
    commands = {}

    def respond(method, path, headers, raw):
        assert headers["x-fixture-origin"] == ORIGIN and headers["Authorization"] == "Bearer " + TOKEN
        url = urlsplit(path)
        if method == "POST":
            assert path == "/api/v1/sync" and headers["Content-Type"] == "application/x-www-form-urlencoded"
            command, = json.loads(parse_qs(raw.decode())["commands"][0])
            key = command["uuid"]
            temporary = str(UUID(int=UUID(key).int ^ 1))
            assert command["temp_id"] == temporary and command["type"] == "item_add"
            calls.append((method, path, command))
            if mode == "lost":
                return None, None
            if mode == "unconfirmed":
                return 200, {}
            if mode == "rejected":
                return 200, {"sync_status": {key: {"error": TOKEN}}}
            task = commands.setdefault(key, f"task{len(commands)}")
            return 200, {"sync_status": {key: "ok"}, "temp_id_mapping": {temporary: task}}
        assert method == "GET"
        calls.append((method, path, None))
        if mode == "mixed" and len(calls) == 16:
            return 404, {"message": TOKEN}
        if mode in ("missing", "revoked", "rate"):
            return {"missing": 404, "revoked": 401, "rate": 429}[mode], {"message": TOKEN}
        if url.path == "/api/v1/tasks/taskA":
            return 200, TASK
        assert url.path == "/api/v1/tasks"
        query = parse_qs(url.query)
        assert query["project_id"] == ["projA"] and query["limit"] == ["50"]
        if mode == "empty":
            return 200, {"results": []}
        page = len(calls)
        if page > 1:
            assert query["cursor"] == [f"next+/{page-1}="]
        if mode == "smoke":
            assert page in [1, 2] and ("cursor" in query) == (page == 2)
            return 200, {"results": [TASK], "next_cursor": "next+/1=" if page == 1 else None}
        content = "x" * 490000 if mode == "large" else "task"
        count = {"full": 50, "too many": 51}.get(mode, 1)
        rows = [dict(id=f"task{page}_{i}", content=content) for i in range(count)]
        return 200, {"results": rows, "next_cursor": "next+/1=" if mode == "cycle" else f"next+/{page}="}

    fields = {"origin": ORIGIN, "token": TOKEN}
    if args.migration:
        with api.tenant(respond) as call:
            old = call("CredentialService/CreateCredential", name="Native", type="httpBearer", fields=fields)["credential"]
            rows = api.native_resume(call, "integration.todoist", dict(operation="get", credential=old["id"]), [ITEM])
            assert rows[0]["id"] == "taskA" and len(calls) == 1
            calls.clear()
    with api.tenant(respond) as call:
        pinned = pin_previous(api, call, args.previous) if args.previous else None
        kind, recipe, activation = activate(api, call, bundle, args.marketplace)
        draft = smoke(kind, recipe)
        if not legacy and not args.export_smoke:
            fixture = json.loads(Path("smoke.json").read_text())
            assert fixture == draft
            draft = fixture
        accounts = []
        create = dict(projectId="{{ $json.project }}", commandId="{{ $json.command }}",
                      due="2026-03-01T00:12:00+02:00")
        listing = dict(operation="list", projectId="{{ $json.project }}", maxPages=10)
        get = dict(operation="get")
        for node, credential in [("integration.todoist", "httpBearer"), (kind, recipe)]:
            name = "Todoist smoke account" if node == kind else "Native"
            saved = call("CredentialService/CreateCredential", name=name,
                         type=credential, fields=fields if credential == "httpBearer" else {"token": TOKEN})["credential"]
            assert TOKEN not in json.dumps(saved)
            accounts.append((node, saved["id"]))
            deny_retry(call, node, dict(create, credential=saved["id"]))
        flow_id, = call("VersionService/ImportBundle", bundleJson=json.dumps(draft))["flowIds"]
        if args.migration:
            blocked = call("FlowService/CreateFlow", name="Unsupported Todoist endpoint")["flow"]
            start, = blocked["nodes"]
            blocked.update(nodes=[start, dict(id="step", type=accounts[0][0],
                configJson=json.dumps(dict(create, baseUrl="https://other.invalid", credential=accounts[0][1])))],
                edges=[{"from": start["id"], "to": "step"}])
            saved = call("FlowService/SaveFlow", flow=blocked, expectedDraftVersion=blocked["draftVersion"])["flow"]
            preview = call("FlowService/ReviewPluginReplacement", flowId=saved["id"], nodeId="step",
                           draftVersion=saved["draftVersion"], credentialId=accounts[1][1])
            assert preview["blockers"] and not preview.get("review")
            for config in [create, dict(listing, cursor="a+/=", pageSize=25)]:
                api.migration(call, accounts, config, activation)
        assert not calls
        mode = "smoke"
        check_smoke(call, flow_id, kind, accounts[1][1], calls)
        if pinned:
            check_upgrade(call, pinned, kind, accounts[1][1], calls)
        for mode, config, items, count, ok in [
            ("get", get, [ITEM], 1, True), ("missing", get, [ITEM], 1, False),
            ("revoked", get, [ITEM], 1, False), ("rate", get, [ITEM], 1, False),
            ("bad id", get, [{"id": "tmp-a"}], 0, False),
            ("empty", listing, [ITEM], 1, True), ("full", listing, [ITEM], 10, True),
            ("too many", listing, [ITEM], 1, False), ("cycle", listing, [ITEM], 2, False),
            ("large", listing, [ITEM], 5, False),
            ("replay", create, [ITEM, ITEM], 2, True),
            ("calendar", dict(create, due="2028-02-29"), [ITEM], 1, True),
            ("blank", create, [dict(ITEM, content=" ")], 0, False),
            ("oversize", create, [dict(ITEM, content="é"*4097)], 0, False),
            ("rejected", create, [ITEM], 1, False), ("unconfirmed", create, [ITEM], 1, False),
            ("lost", create, [ITEM], 1, False), ("generated", {}, [ITEM]*16, 16, True),
        ]:
            observations = []
            for node, account in accounts:
                calls.clear()
                commands.clear()
                result = api.run(call, node, dict(config, credential=account), items)
                assert TOKEN not in json.dumps(result)
                assert len(calls) == count and result.get("status") == ("succeeded" if ok else "failed"), (
                    mode, node, len(calls), result.get("error"))
                rows = json.loads(result.get("itemsJson") or "[]")
                if mode == "get":
                    assert rows == [TASK]
                if mode == "empty":
                    assert rows == [{"tasks": [], "nextCursor": None}]
                if mode == "generated":
                    assert len(commands) == len(rows) == 16
                    for row, (_, _, command) in zip(rows, calls):
                        assert row["commandId"] == command["uuid"] and commands[row["commandId"]] == row["id"]
                        del row["commandId"], command["uuid"], command["temp_id"]
                if mode == "replay":
                    assert len(commands) == 1 and rows == [{"id": "task0", "commandId": COMMAND}]*2
                observations.append((list(calls), rows))
            assert observations[0] == observations[1], mode
            print(mode, count, "requests per implementation")
        mode = "mixed"
        for collect in [False, True]:
            calls.clear()
            result = api.run(call, kind, dict(get, credential=accounts[1][1]), [ITEM]*17, collect=collect)
            assert TOKEN not in json.dumps(result)
            if collect:
                failure, = result["failures"]
                assert failure["error"].startswith("item 15:") and "404" in failure["error"]
                assert len(calls) == 17 and json.loads(result["itemsJson"]) == [TASK]*16
            else:
                assert len(calls) == 16 and result["status"] == "failed"
        calls.clear()
        mode = "lost"
        result = api.run(call, kind, dict(create, credential=accounts[1][1]), [ITEM, ITEM])
        assert result["status"] == "failed" and len(calls) == 1 and TOKEN not in json.dumps(result)
        calls.clear()
        for config, items in [(listing, [ITEM]*103), (dict(listing, pageSize=51), [ITEM]),
                              (dict(listing, maxPages=11), [ITEM]),
                              (dict(create, baseUrl="https://other.invalid"), [ITEM])]:
            result = api.run(call, kind, dict(config, credential=accounts[1][1]), items)
            assert result["status"] == "failed" and not calls and TOKEN not in json.dumps(result)
        def withdraw():
            call("PluginService/SetPluginActivation", **dict(activation, approvedTypes=[]))
        result = api.resume_snapshot(call, kind, dict(create, credential=accounts[1][1]), [ITEM], before_resume=withdraw)
        assert result["status"] == "failed" and not calls and TOKEN not in json.dumps(result)
        call("PluginService/SetPluginActivation", **activation)
        api.check_second_version(call, bundle, activation, flow_id)
        other = call("TeamService/CreateTenant", name="Second", slug="second")["tenantId"]
        call("TeamService/SwitchTenant", tenantId=other)
        assert not call("PluginService/ListPlugins").get("plugins")
        try:
            api.run(call, kind, dict(create, credential=accounts[1][1]), [ITEM])
        except RuntimeError as err:
            assert TOKEN not in str(err)
        else:
            raise AssertionError("foreign plugin admitted without installation")
        assert not calls
        if args.export_smoke:
            args.export_smoke.write_text(json.dumps(draft, indent=2, ensure_ascii=False) + "\n")
        print(kind, recipe, "sha256:", hashlib.sha256(bundle.read_bytes()).hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wormation", type=Path, default=Path("../../wormation"))
    parser.add_argument("--bundle", type=Path, default=Path("target/todoist.wormation-plugin"))
    parser.add_argument("--previous", type=Path, help="published 0.1.0 bundle to verify upgrade and rollback")
    parser.add_argument("--export-smoke", type=Path)
    parser.add_argument("--migration", action="store_true")
    parser.add_argument("--marketplace", action="store_true")
    args = parser.parse_args()
    sys.path.insert(0, str(args.wormation.resolve() / "crates/plugin-host/fixtures"))
    import integration
    compare(integration, args.bundle, args)
