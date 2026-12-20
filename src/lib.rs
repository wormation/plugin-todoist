use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use host::{HttpRequest, HttpResponse};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use url::{Url, form_urlencoded};
use uuid::Uuid;
use wormation_plugin_sdk::guest_v3::{self as api, *};

const KIND: &str = "todoist.tasks";
const BASE: &str = "https://api.todoist.com/api/v1";
const UNCERTAIN: &str =
    "Todoist did not acknowledge task creation; check the project before repeating the write";
struct Todoist;

impl api::exports::wormation::node::node::Guest for Todoist {
    fn descriptors() -> Vec<Descriptor> {
        vec![Descriptor {
            kind: KIND.into(),
            display_name: "Todoist".into(),
            category: "Integrations".into(),
            description: "Create tasks, get a task, or list active tasks in a project.".into(),
            icon: "list-todo".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            automatic_retry: false,
            requires: vec![
                Capability::Batch,
                Capability::Clock,
                Capability::Expressions,
                Capability::Http,
            ],
            config_schema: include_str!("schema.json").into(),
        }]
    }
    fn output_ports(_: String, _: String) -> Vec<String> {
        vec!["main".into()]
    }
    fn execute(kind: String, ctx: Context) -> Result<NodeResult, NodeError> {
        if kind != KIND || ctx.resumed {
            return Err(NodeError::Config(
                "Expected a fresh Todoist invocation".into(),
            ));
        }
        Self::execute_window(ctx, host::render, host::now_ms, host::http_fetch)
    }
}
api::export_v3!(Todoist with_types_in api);

impl Todoist {
    fn execute_window(
        ctx: Context,
        render_field: impl Fn(&str, &Source) -> Result<String, String>,
        now_ms: impl Fn() -> Result<i64, String>,
        mut fetch: impl FnMut(&HttpRequest) -> Result<HttpResponse, String>,
    ) -> Result<NodeResult, NodeError> {
        let batch = ctx
            .batch
            .ok_or_else(|| NodeError::Config("Expected batch window".into()))?;
        let cfg: Value = serde_json::from_str(&ctx.config)
            .map_err(|_| NodeError::Config("invalid Todoist configuration".into()))?;
        let operation = Operation::parse(&cfg, batch.total).map_err(NodeError::Config)?;
        let mut rows = Vec::new();
        let end = batch.offset
            + ctx
                .inputs
                .iter()
                .find(|p| p.port == "main")
                .map(|p| serde_json::from_str::<Vec<Value>>(&p.items).map(|a| a.len() as u32))
                .transpose()
                .map_err(|_| NodeError::Config("Invalid items".into()))?
                .unwrap_or(0);
        for index in batch.offset..end {
            let origin = Source {
                port: "main".into(),
                index,
            };
            let render = |name: &str| -> Result<String, String> {
                let raw = render_field(name, &origin)?;
                Ok(
                    match serde_json::from_str(&raw).map_err(|_| "invalid expression result")? {
                        Value::Null => String::new(),
                        Value::String(s) => s,
                        other => other.to_string(),
                    },
                )
            };
            let generate = || {
                let seed = json!([ctx.run_id, ctx.node_id, index, now_ms()?]);
                Ok(Uuid::new_v5(
                    &Uuid::NAMESPACE_OID,
                    seed.to_string().as_bytes(),
                ))
            };
            match operation.item(render, generate, |req| fetch(&req)) {
                Ok(value) => rows.push(Outcome::Item(OutputItem {
                    port: "main".into(),
                    item: value.to_string(),
                    origin: Some(origin),
                })),
                Err(message) => {
                    rows.push(Outcome::Failure(ItemError { origin, message }));
                    if !ctx.collect_item_errors {
                        break;
                    }
                }
            }
        }
        Ok(NodeResult::Output(rows))
    }
}

enum Operation {
    Create,
    Get,
    List { limit: u32, pages: u32 },
}

fn stable_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with("tmp-")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
fn due_date(s: &str) -> Result<String, String> {
    if let Ok(date) = s.parse::<NaiveDate>()
        && date.to_string() == s
    {
        return Ok(s.into());
    }
    Ok(DateTime::parse_from_rfc3339(s)
        .map_err(|_| "use YYYY-MM-DD or an RFC 3339 due time with a UTC offset")?
        .with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::AutoSi, true))
}
fn task(value: &Value) -> Result<(), String> {
    if !value["id"].as_str().is_some_and(stable_id) || !value["content"].is_string() {
        return Err("Todoist returned an invalid task".into());
    }
    Ok(())
}
// Account for strings, keys and scalar overhead as in the native expression engine.
fn size(value: &Value, depth: usize) -> Result<usize, String> {
    if depth > 64 {
        return Err("Todoist task is too large".into());
    }
    let bytes = match value {
        Value::String(s) => s.len() + 2,
        Value::Array(a) if a.len() <= 10_000 => a
            .iter()
            .try_fold(a.len() + 2, |n, v| size(v, depth + 1).map(|s| n + s))?,
        Value::Object(o) if o.len() <= 10_000 => o.iter().try_fold(o.len() + 2, |n, (k, v)| {
            size(v, depth + 1).map(|s| n + k.len() + 3 + s)
        })?,
        Value::Array(_) | Value::Object(_) => return Err("Todoist task is too large".into()),
        _ => 24,
    };
    if bytes > 1024 * 1024 {
        return Err("Todoist task is too large".into());
    }
    Ok(bytes)
}

impl Operation {
    fn parse(cfg: &Value, total: u32) -> Result<Self, String> {
        if cfg
            .get("baseUrl")
            .is_some_and(|v| v.as_str().is_none_or(|s| s.trim_end_matches('/') != BASE))
        {
            return Err("Use the Todoist v1 API base URL".into());
        }
        let operation = match cfg.get("operation").map_or(Some("create"), Value::as_str) {
            Some("create") => Self::Create,
            Some("get") => Self::Get,
            Some("list") => {
                let number = |key: &str, default: u64| {
                    cfg.get(key)
                        .filter(|v| !v.is_null())
                        .map_or(default, |v| v.as_u64().unwrap_or(0))
                };
                let (limit, pages) = (number("pageSize", 50), number("maxPages", 1));
                if !(1..=50).contains(&limit) || !(1..=10).contains(&pages) {
                    return Err("select 1–50 tasks per page and 1–10 pages".into());
                }
                Self::List {
                    limit: limit as u32,
                    pages: pages as u32,
                }
            }
            _ => return Err("invalid Todoist configuration".into()),
        };
        let requests = match operation {
            Self::List { pages, .. } => pages,
            _ => 1,
        };
        if u64::from(total) * u64::from(requests) > 1024 {
            return Err("More than 1024 possible Todoist requests; keep this operation native or split the input".into());
        }
        Ok(operation)
    }
    fn item(
        &self,
        render: impl Fn(&str) -> Result<String, String>,
        generate: impl FnOnce() -> Result<Uuid, String>,
        mut send: impl FnMut(HttpRequest) -> Result<HttpResponse, String>,
    ) -> Result<Value, String> {
        let mut request = |url: String, body: Option<Vec<u8>>| -> Result<Value, String> {
            let create = body.is_some();
            let failure = if create {
                UNCERTAIN
            } else {
                "Todoist request failed"
            };
            let reply = send(HttpRequest {
                method: if create { "POST" } else { "GET" }.into(),
                url,
                headers: if create {
                    vec![(
                        "Content-Type".into(),
                        "application/x-www-form-urlencoded".into(),
                    )]
                } else {
                    vec![]
                },
                body,
                timeout_ms: 30000,
                max_response_bytes: 524288,
            })
            .map_err(|_| failure)?;
            match reply.status {
                200..=299 => serde_json::from_slice(&reply.body).map_err(|_| failure.into()),
                s @ (401 | 403) => Err(format!(
                    "Todoist rejected the credential or its permissions (HTTP {s})"
                )),
                404 => Err("the Todoist task or project was not found (HTTP 404)".into()),
                429 => Err("Todoist rate limit reached (HTTP 429); wait before retrying".into()),
                s => Err(format!("Todoist returned HTTP {s}")),
            }
        };
        match *self {
            Self::Create => {
                let content = render("content")?;
                if content.trim().is_empty() || content.len() > 8192 {
                    return Err("enter non-empty Todoist task content of at most 8 KiB".into());
                }
                let mut args = json!({"content":content});
                let project = render("projectId")?;
                if !project.trim().is_empty() {
                    if !stable_id(project.trim()) {
                        return Err("enter a valid Todoist project ID".into());
                    }
                    args["project_id"] = json!(project.trim());
                }
                let due = render("due")?;
                if !due.trim().is_empty() {
                    args["due"] = json!({"date":due_date(due.trim())?})
                }
                let key = render("commandId")?;
                let command = if key.trim().is_empty() {
                    generate()?
                } else {
                    Uuid::parse_str(key.trim())
                        .map_err(|_| "the Todoist command ID must be a UUID")?
                };
                let temporary = Uuid::from_u128(command.as_u128() ^ 1).to_string();
                let command = command.to_string();
                let commands =
                    json!([{"type":"item_add","uuid":command,"temp_id":temporary,"args":args}]);
                let body = form_urlencoded::Serializer::new(String::new())
                    .append_pair("commands", &commands.to_string())
                    .finish();
                let result = request(format!("{BASE}/sync"), Some(body.into_bytes()))?;
                let status = &result["sync_status"][&command];
                if status.is_object() {
                    return Err("Todoist rejected task creation; check the task content, due date, and project permissions".into());
                }
                if status != "ok" {
                    return Err(UNCERTAIN.into());
                }
                let id=result["temp_id_mapping"][&temporary].as_str().filter(|s|stable_id(s)).ok_or("Todoist did not return the task ID; check the project before repeating the write")?;
                Ok(json!({"id":id,"commandId":command}))
            }
            Self::Get => {
                let id = render("taskId")?;
                if !stable_id(id.trim()) {
                    return Err("enter a valid Todoist task ID".into());
                }
                let result = request(format!("{BASE}/tasks/{}", id.trim()), None)?;
                task(&result)?;
                Ok(result)
            }
            Self::List { limit, pages } => {
                let project = render("projectId")?;
                if !stable_id(project.trim()) {
                    return Err("enter a valid project ID to list Todoist tasks".into());
                }
                let mut base = Url::parse(&format!("{BASE}/tasks")).unwrap();
                base.query_pairs_mut()
                    .append_pair("project_id", project.trim())
                    .append_pair("limit", &limit.to_string());
                let mut cursor = render("cursor")?;
                let valid = |s: &str| s.len() <= 2048 && s.bytes().all(|c| c.is_ascii_graphic());
                if !valid(&cursor) {
                    return Err("invalid Todoist starting cursor".into());
                }
                let mut seen = BTreeSet::new();
                let mut tasks = Vec::new();
                let mut budget = 2usize * 1024 * 1024;
                for _ in 0..pages {
                    let mut url = base.clone();
                    if !cursor.is_empty() {
                        url.query_pairs_mut().append_pair("cursor", &cursor);
                        seen.insert(cursor);
                    }
                    let page = request(url.into(), None)?;
                    let values = page["results"]
                        .as_array()
                        .ok_or("invalid Todoist task page")?;
                    if values.len() > limit as usize {
                        return Err("Todoist exceeded the requested page size".into());
                    }
                    for row in values {
                        task(row)?;
                        budget = budget
                            .checked_sub(size(row, 0)?)
                            .ok_or("Todoist tasks exceeded the output byte limit")?;
                        tasks.push(row.clone());
                    }
                    cursor = match &page["next_cursor"] {
                        Value::Null => String::new(),
                        Value::String(s) => s.clone(),
                        _ => return Err("invalid Todoist task page".into()),
                    };
                    if cursor.is_empty() {
                        break;
                    }
                    if !valid(&cursor) || seen.contains(&cursor) {
                        return Err("Todoist returned an invalid or repeated cursor".into());
                    }
                }
                Ok(json!({"tasks":tasks,"nextCursor":(!cursor.is_empty()).then_some(cursor)}))
            }
        }
    }
}

#[cfg(test)]
mod tests;
