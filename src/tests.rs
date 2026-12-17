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
