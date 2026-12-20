use super::*;
fn reply(body: Value) -> Result<HttpResponse, String> {
    Ok(HttpResponse {
        status: 200,
        headers: vec![],
        body: body.to_string().into_bytes(),
    })
}
#[test]
fn create_preserves_replay_key_and_utc_instant() {
    let key = "4bc39abd-e9c7-4b6a-9c2c-7ce87b048900";
    let temp = "4bc39abd-e9c7-4b6a-9c2c-7ce87b048901";
    let fields = json!({"content":"café & tea","commandId":key,"due":"2026-03-01T00:12:00+02:00","projectId":"p"});
    let result=Operation::Create.item(|s|Ok(fields[s].as_str().unwrap().into()),||panic!(),|req|{
        assert_eq!(req.url,"https://api.todoist.com/api/v1/sync");
        let body=req.body.unwrap();
        let (_,commands)=form_urlencoded::parse(&body).next().unwrap();
        assert_eq!(serde_json::from_str::<Value>(&commands).unwrap(),json!([{"type":"item_add","uuid":key,"temp_id":temp,
            "args":{"content":"café & tea","project_id":"p","due":{"date":"2026-02-28T22:12:00Z"}}}]));
        reply(json!({"sync_status":{(key):"ok"},"temp_id_mapping":{(temp):"task_A"}}))
    }).unwrap();
    assert_eq!(result, json!({"id":"task_A","commandId":key}));
    assert_eq!(due_date("2028-02-29").unwrap(), "2028-02-29");
    assert!(due_date("2027-02-29").is_err());
}
#[test]
fn no_request_for_invalid_fields() {
    for (name, value) in [
        ("content", " "),
        ("content", &"é".repeat(4097)),
        ("commandId", "abc"),
        ("projectId", "tmp-2"),
        ("due", "2027-01-01T12:00"),
    ] {
        let fields = json!({"content":"Hello",(name):value});
        assert!(
            Operation::Create
                .item(
                    |s| Ok(fields[s].as_str().unwrap_or_default().into()),
                    || panic!(),
                    |_| panic!()
                )
                .is_err()
        )
    }
    assert!(
        Operation::Get
            .item(|_| Ok("../tasks".into()), || panic!(), |_| panic!())
            .is_err()
    );
}
#[test]
fn cursor_cycle_and_oversized_batches_stop_early() {
    let cfg = json!({"operation":"list","maxPages":10});
    assert!(Operation::parse(&cfg, 103).is_err());
    let mut calls = 0;
    let result = Operation::parse(&cfg, 2).unwrap().item(
        |s| Ok(if s == "projectId" { "p" } else { "a+/=" }.into()),
        || panic!(),
        |req| {
            calls += 1;
            assert!(req.url.ends_with("project_id=p&limit=50&cursor=a%2B%2F%3D"));
            reply(json!({"results":[],"next_cursor":"a+/="}))
        },
    );
    assert!(result.unwrap_err().contains("repeated"));
    assert_eq!(calls, 1);
}
#[test]
fn ambiguous_write_never_retries() {
    let mut calls = 0;
    let result = Operation::Create.item(
        |name| Ok(if name == "content" { "a" } else { "" }.into()),
        || Ok(Uuid::nil()),
        |_| {
            calls += 1;
            Err("private response".into())
        },
    );
    assert_eq!(result.unwrap_err(), UNCERTAIN);
    assert_eq!(calls, 1);
}

fn window(config: Value, offset: u32, total: u32) -> Context {
    Context {
        node_id: "tasks".into(),
        run_id: "run".into(),
        batch: Some(BatchWindow { offset, total }),
        config: config.to_string(),
        inputs: vec![PortItems {
            port: "main".into(),
            items: json!(vec![json!({}); (total - offset).min(15) as usize]).to_string(),
        }],
        resumed: false,
        collect_item_errors: false,
    }
}

fn output(result: Result<NodeResult, NodeError>) -> Vec<Outcome> {
    let NodeResult::Output(rows) = result.unwrap() else {
        panic!("unexpected suspension")
    };
    rows
}

fn item(row: &Outcome, index: u32) -> Value {
    let Outcome::Item(row) = row else {
        panic!("expected successful item {index}")
    };
    let origin = row.origin.as_ref().unwrap();
    assert_eq!(row.port, "main");
    assert_eq!((&*origin.port, origin.index), ("main", index));
    serde_json::from_str(&row.item).unwrap()
}

#[test]
fn list_continues_from_next_cursor_and_keeps_an_empty_project_item() {
    let task = json!({"id":"t","content":"tea","labels":["a","b"],"due":{"date":"2028-02-29"}});
    let mut calls = 0;
    let mut read = |input: Value| {
        let rows = output(Todoist::execute_window(
            window(
                json!({"operation":"list","cursor":"{{ $json.nextCursor }}"}),
                0,
                1,
            ),
            |name, _| {
                Ok(match name {
                    "projectId" => json!("p"),
                    "cursor" => input["nextCursor"].clone(),
                    _ => panic!(),
                }
                .to_string())
            },
            || panic!(),
            |req| {
                calls += 1;
                let base = format!("{BASE}/tasks?project_id=p&limit=50");
                if calls == 1 {
                    assert_eq!(req.url, base);
                    reply(json!({"results":[task,task],"next_cursor":"a+/="}))
                } else {
                    assert_eq!(req.url, format!("{base}&cursor=a%2B%2F%3D"));
                    reply(json!({"results":[]}))
                }
            },
        ));
        assert_eq!(rows.len(), 1);
        item(&rows[0], 0)
    };
    let page = read(json!({}));
    assert_eq!(page, json!({"tasks":[task,task],"nextCursor":"a+/="}));
    assert_eq!(read(page), json!({"tasks":[],"nextCursor":null}));
    assert_eq!(calls, 2);
}

#[test]
fn get_preserves_task_ids_and_error_origins_across_windows() {
    let mut calls = 0;
    for offset in [0, 15] {
        let mut ctx = window(
            json!({"operation":"get","taskId":"{{ $json.id }}"}),
            offset,
            17,
        );
        ctx.collect_item_errors = true;
        let rows = output(Todoist::execute_window(
            ctx,
            |name, source| {
                assert_eq!(name, "taskId");
                Ok(json!(format!("task{}", source.index)).to_string())
            },
            || panic!(),
            |req| {
                let id = format!("task{calls}");
                assert_eq!(req.url, format!("{BASE}/tasks/{id}"));
                calls += 1;
                if id == "task15" {
                    return Err("sensitive".into());
                }
                reply(
                    json!({"id":id,"content":"tea","body":"note","labels":["x"],"due":{"date":"2028-02-29"}}),
                )
            },
        ));
        assert_eq!(rows.len(), if offset == 0 { 15 } else { 2 });
        for (i, row) in rows.iter().enumerate() {
            let index = offset + i as u32;
            if index == 15 {
                let Outcome::Failure(error) = row else {
                    panic!()
                };
                assert_eq!((&*error.origin.port, error.origin.index), ("main", 15));
                assert_eq!(error.message, "Todoist request failed");
            } else {
                let task = item(row, index);
                assert_eq!(
                    task,
                    json!({"id":format!("task{index}"),"content":"tea","body":"note",
                    "labels":["x"],"due":{"date":"2028-02-29"}})
                );
            }
        }
    }
    assert_eq!(calls, 17);
}

#[test]
fn reject_page_and_request_overflows_before_render_or_dispatch() {
    for (config, total) in [
        (json!({"operation":"list","pageSize":0}), 1),
        (json!({"operation":"list","pageSize":51}), 1),
        (json!({"operation":"list","maxPages":0}), 1),
        (json!({"operation":"list","maxPages":11}), 1),
        (json!({"operation":"list","maxPages":10}), 103),
        (json!({"operation":"get"}), 1025),
        (json!({"operation":"create"}), 1025),
    ] {
        let result = Todoist::execute_window(
            window(config, 0, total),
            |_, _| panic!(),
            || panic!(),
            |_| panic!(),
        );
        assert!(matches!(result, Err(NodeError::Config(_))));
    }
    assert!(Operation::parse(&json!({"operation":"list","maxPages":8}), 128).is_ok());
}

#[test]
fn rejected_or_unconfirmed_sync_stops_before_the_next_write() {
    let key = "4bc39abd-e9c7-4b6a-9c2c-7ce87b048900";
    for (response, expected) in [
        (
            reply(json!({"sync_status":{(key):{"error":"private"}}})),
            "Todoist rejected task creation",
        ),
        (
            reply(json!({"sync_status":{(key):"ok"}})),
            "Todoist did not return the task ID",
        ),
        (reply(json!({})), UNCERTAIN),
        (Err("private".into()), UNCERTAIN),
    ] {
        let mut response = Some(response);
        let rows = output(Todoist::execute_window(
            window(json!({}), 15, 17),
            |name, _| {
                Ok(json!(match name {
                    "content" => "task",
                    "commandId" => key,
                    _ => "",
                })
                .to_string())
            },
            || panic!("supplied command UUID must not need the clock"),
            |req| {
                assert_eq!(req.method, "POST");
                response.take().expect("unexpected second write")
            },
        ));
        assert!(response.is_none());
        let [Outcome::Failure(error)] = rows.as_slice() else {
            panic!()
        };
        assert_eq!((&*error.origin.port, error.origin.index), ("main", 15));
        assert!(error.message.starts_with(expected));
        assert!(!error.message.contains("private"));
    }
}
