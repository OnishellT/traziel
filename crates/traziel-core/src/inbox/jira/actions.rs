//! The Jira actions of the app CLI (`jira.*`), for the agents in a chat.
//!
//! They use the connection saved in Settings. The token stays in the app: an
//! agent sends an action and gets its result.
use super::*;

const DETAIL_FIELDS: &str = "summary,status,updated,created,labels,assignee,reporter,project,\
priority,duedate,issuetype,parent,subtasks,description,issuelinks";

/// Whether an action only reads: these are open to read-only chats too.
pub fn reads(action: &str) -> bool {
    matches!(
        action,
        "jira.status" | "jira.projects" | "jira.search" | "jira.issue"
    )
}

pub fn connected(app: &Path) -> bool {
    matches!(read_config(app), Ok(Some(_)))
}

/// The Claude permission rules that let a read-only chat run the commands that
/// only read, with the program's path quoted or not. Other requests are denied.
pub fn claude_read_rules(cli: &Path) -> Vec<String> {
    let cli = cli.to_string_lossy();
    // These would end a rule early, or make it match another program.
    if cli.contains(['(', ')', ',', '*', '"', '\\']) {
        return Vec::new();
    }
    ["jira.status", "jira.projects", "jira.search", "jira.issue"]
        .iter()
        .flat_map(|action| {
            [
                format!("Bash({cli} app {action} *)"),
                format!("Bash(\"{cli}\" app {action} *)"),
            ]
        })
        .collect()
}

/// What a chat is told once Jira is connected. `cli` is already quoted. It is
/// part of every turn, so the exact fields stay in `app help`.
pub fn instructions(cli: &str, read_only: bool) -> String {
    let writes = if read_only {
        "This chat is read-only, so it cannot change Jira."
    } else {
        "Changes: jira.create, jira.update, jira.move, jira.comment, jira.link; read `app help` for their fields first, and change Jira only when the user asked for it."
    };
    format!(
        "Jira is connected in Traziel. Use it from the shell: {cli} app ACTION --json JSON. Reads: jira.projects {{}}, jira.search {{jql,limit?}}, jira.issue {{key}}. {writes} If a sandbox blocks the command, ask to run it outside. Never read or print credentials."
    )
}

pub fn run(app: &Path, action: &str, input: &Value) -> Result<Value, String> {
    if action == "jira.status" {
        let status = status_for(read_config(app)?.as_ref());
        return serde_json::to_value(status).map_err(|error| error.to_string());
    }
    run_with(&require_config(app)?, app, action, input)
}

fn run_with(config: &JiraConfig, app: &Path, action: &str, input: &Value) -> Result<Value, String> {
    match action {
        "jira.projects" => Ok(json!({ "projects": jira_list_projects(app.to_owned())? })),
        "jira.search" => {
            let jql = required(input, "jql")?;
            let limit = input["limit"].as_u64().unwrap_or(DEFAULT_LIMIT.into());
            let data = jira_post(
                config,
                "/rest/api/3/search/jql",
                &json!({
                    "jql": jql,
                    "maxResults": limit.clamp(1, 100),
                    "fields": ["summary", "status", "updated", "labels", "assignee", "priority", "duedate", "issuetype", "parent"],
                }),
            )?;
            let issues = data["issues"]
                .as_array()
                .ok_or("Jira did not return issues")?;
            Ok(json!({
                "issues": issues.iter().map(|issue| summary(issue, &config.site)).collect::<Vec<_>>(),
                "more": data["nextPageToken"].is_string(),
            }))
        }
        "jira.issue" => issue(config, require_issue_key(&required(input, "key")?)?),
        "jira.create" => {
            let project = required(input, "projectKey")?;
            required(input, "summary")?;
            let mut fields = fields(config, input, Scope::Project(&project))?;
            fields["project"] = json!({ "key": project });
            let kind = optional(input, "type").unwrap_or_else(|| "Task".into());
            fields["issuetype"] = json!({ "name": kind });
            let made = jira_post(config, "/rest/api/3/issue", &json!({ "fields": fields }))?;
            let key = string_field(&made, "key")
                .filter(|key| !key.is_empty())
                .ok_or("Jira did not return the new issue")?;
            Ok(changed(config, &key))
        }
        "jira.update" => {
            let key = required(input, "key")?;
            let key = require_issue_key(&key)?;
            let fields = fields(config, input, Scope::Issue(key))?;
            if fields.as_object().is_none_or(|fields| fields.is_empty()) {
                return Err("Provide at least one field to change".into());
            }
            jira_send(
                config,
                "PUT",
                &format!("/rest/api/3/issue/{key}"),
                &json!({ "fields": fields }),
            )?;
            Ok(changed(config, key))
        }
        "jira.move" => {
            let key = required(input, "key")?;
            let key = require_issue_key(&key)?;
            let status = required(input, "status")?;
            let moves = transitions(config, key)?;
            let same = |name: &str| name.trim().to_lowercase() == status.to_lowercase();
            // The status it ends in, or the name Jira gives the step.
            let chosen = moves
                .iter()
                .find(|(_, to, _)| same(to))
                .or_else(|| moves.iter().find(|(_, _, name)| same(name)));
            let Some((id, to, _)) = chosen else {
                let open: Vec<&str> = moves.iter().map(|(_, to, _)| to.as_str()).collect();
                return Err(format!(
                    "{key} cannot move to \"{status}\" from its current status. It can move to: {}",
                    if open.is_empty() {
                        "nothing (check the account's permissions)".into()
                    } else {
                        open.join(", ")
                    }
                ));
            };
            jira_post(
                config,
                &format!("/rest/api/3/issue/{key}/transitions"),
                &json!({ "transition": { "id": id } }),
            )?;
            let mut result = changed(config, key);
            result["status"] = json!(to);
            Ok(result)
        }
        "jira.comment" => {
            let key = required(input, "key")?;
            let key = require_issue_key(&key)?;
            let made = jira_post(
                config,
                &format!("/rest/api/3/issue/{key}/comment"),
                &json!({ "body": markdown_to_adf(&required(input, "body")?) }),
            )?;
            let id = string_field(&made, "id")
                .filter(|id| !id.is_empty())
                .ok_or("Could not post Jira comment")?;
            Ok(json!({ "key": key, "url": comment_url(&config.site, key, &id) }))
        }
        "jira.link" => link(config, input),
        _ => Err("Unknown Jira action. Run app help".into()),
    }
}

/// Who can be assigned depends on where the issue is.
enum Scope<'a> {
    Project(&'a str),
    Issue(&'a str),
}

fn required(input: &Value, key: &str) -> Result<String, String> {
    optional(input, key).ok_or_else(|| format!("Provide {key}"))
}

fn optional(input: &Value, key: &str) -> Option<String> {
    string_field(input, key).filter(|text| !text.is_empty())
}

fn changed(config: &JiraConfig, key: &str) -> Value {
    json!({ "key": key, "url": format!("{}/browse/{key}", config.site) })
}

fn name(node: &Value) -> Value {
    node.get("name")
        .or_else(|| node.get("displayName"))
        .cloned()
        .unwrap_or(Value::Null)
}

fn summary(issue: &Value, site: &str) -> Value {
    let fields = &issue["fields"];
    let key = issue["key"].as_str().unwrap_or_default();
    json!({
        "key": key,
        "url": format!("{site}/browse/{key}"),
        "summary": fields["summary"],
        "type": name(&fields["issuetype"]),
        "status": name(&fields["status"]),
        "priority": name(&fields["priority"]),
        "assignee": name(&fields["assignee"]),
        "labels": fields["labels"],
        "dueDate": fields["duedate"],
        "parent": fields["parent"]["key"],
        "updated": fields["updated"],
    })
}

fn issue(config: &JiraConfig, key: &str) -> Result<Value, String> {
    let data = jira_get(
        config,
        &format!("/rest/api/3/issue/{key}?fields={DETAIL_FIELDS}"),
    )?;
    let thread = jira_get(
        config,
        &format!("/rest/api/3/issue/{key}/comment?maxResults={COMMENT_LIMIT}&orderBy=-created"),
    )?;
    let thread = parse_jira_issue_thread(&thread, &config.site, key)?;
    let fields = &data["fields"];
    let mut result = summary(&data, &config.site);
    result["reporter"] = name(&fields["reporter"]);
    result["created"] = fields["created"].clone();
    result["description"] = json!(rich_text(fields.get("description")));
    result["links"] = json!(parse_jira_links(fields));
    result["subtasks"] = fields["subtasks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|task| {
            json!({
                "key": task["key"],
                "summary": task["fields"]["summary"],
                "status": name(&task["fields"]["status"]),
            })
        })
        .collect();
    result["comments"] = thread
        .comments
        .iter()
        .map(|c| json!({ "author": c.author, "at": c.created_at, "body": c.body }))
        .collect();
    result["olderComments"] = json!(thread.truncated);
    result["canMoveTo"] = transitions(config, key)?
        .into_iter()
        .map(|(_, to, _)| to)
        .collect();
    Ok(result)
}

/// The steps open from the current status: id, the status each ends in, name.
fn transitions(config: &JiraConfig, key: &str) -> Result<Vec<(String, String, String)>, String> {
    let data = jira_get(config, &format!("/rest/api/3/issue/{key}/transitions"))?;
    Ok(data["transitions"]
        .as_array()
        .ok_or("Jira did not return the available statuses")?
        .iter()
        .filter_map(|step| {
            let name = string_field(step, "name").unwrap_or_default();
            let to = string_field(&step["to"], "name").unwrap_or_else(|| name.clone());
            Some((string_field(step, "id")?, to, name))
        })
        .collect())
}

/// The fields given in `input`, as Jira takes them. One not given is not
/// touched; an empty one is cleared where Jira allows it.
fn fields(config: &JiraConfig, input: &Value, scope: Scope) -> Result<Value, String> {
    let mut fields = json!({});
    if input.get("summary").is_some() {
        fields["summary"] = json!(required(input, "summary")?);
    }
    if input.get("description").is_some() {
        fields["description"] =
            optional(input, "description").map_or(Value::Null, |text| markdown_to_adf(&text));
    }
    if input.get("priority").is_some() {
        fields["priority"] = json!({ "name": required(input, "priority")? });
    }
    if let Some(labels) = input.get("labels") {
        fields["labels"] = labels.clone();
    }
    if input.get("dueDate").is_some() {
        fields["duedate"] = json!(optional(input, "dueDate"));
    }
    if input.get("parent").is_some() {
        fields["parent"] = optional(input, "parent").map_or(Value::Null, |key| json!({"key": key}));
    }
    if input.get("assignee").is_some() {
        let who = required(input, "assignee")?;
        fields["assignee"] = match who.to_lowercase().as_str() {
            "none" => Value::Null,
            "me" => json!({ "accountId": jira_get(config, "/rest/api/3/myself")?["accountId"] }),
            _ => json!({ "accountId": person(config, &who, scope)? }),
        };
    }
    Ok(fields)
}

fn person(config: &JiraConfig, who: &str, scope: Scope) -> Result<String, String> {
    let (field, place) = match scope {
        Scope::Project(key) => ("project", key),
        Scope::Issue(key) => ("issueKey", key),
    };
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("query", who)
        .append_pair(field, place)
        .finish();
    let found = jira_get(
        config,
        &format!("/rest/api/3/user/assignable/search?{query}"),
    )?;
    let found = found.as_array().ok_or("Jira did not return people")?;
    let exact = found.iter().filter(|person| {
        ["displayName", "emailAddress"].iter().any(|key| {
            string_field(person, key).is_some_and(|v| v.to_lowercase() == who.to_lowercase())
        })
    });
    // Guessing between two people would assign the wrong one.
    let chosen = match (exact.collect::<Vec<_>>().as_slice(), found.as_slice()) {
        ([one], _) => *one,
        (_, [one]) => one,
        (_, []) => return Err(format!("Nobody assignable here matches \"{who}\"")),
        (_, many) => {
            let names: Vec<String> = many
                .iter()
                .filter_map(|person| string_field(person, "displayName"))
                .collect();
            return Err(format!(
                "Several people match \"{who}\": {}. Use the full name or the email",
                names.join(", ")
            ));
        }
    };
    string_field(chosen, "accountId").ok_or_else(|| "Jira did not return that person".into())
}

fn link(config: &JiraConfig, input: &Value) -> Result<Value, String> {
    let (key, other) = (required(input, "key")?, required(input, "other")?);
    let (key, other) = (require_issue_key(&key)?, require_issue_key(&other)?);
    let relation = required(input, "relation")?;
    let data = jira_get(config, "/rest/api/3/issueLinkType")?;
    let kinds = data["issueLinkTypes"]
        .as_array()
        .ok_or("Jira did not return its link types")?;
    let same = |kind: &Value, field: &str| {
        string_field(kind, field).is_some_and(|v| v.to_lowercase() == relation.to_lowercase())
    };
    // "A blocks B": A is the inward issue of the link and B its outward one.
    let (kind, inward, outward) = kinds
        .iter()
        .find_map(|kind| {
            if same(kind, "outward") || same(kind, "name") {
                Some((kind, key, other))
            } else if same(kind, "inward") {
                Some((kind, other, key))
            } else {
                None
            }
        })
        .ok_or_else(|| {
            let known: Vec<&str> = kinds
                .iter()
                .flat_map(|kind| [kind["outward"].as_str(), kind["inward"].as_str()])
                .flatten()
                .collect();
            format!("Unknown relation. Jira has: {}", known.join(", "))
        })?;
    jira_post(
        config,
        "/rest/api/3/issueLink",
        &json!({
            "type": { "name": kind["name"] },
            "inwardIssue": { "key": inward },
            "outwardIssue": { "key": outward },
        }),
    )?;
    Ok(changed(config, key))
}

/// The Markdown agents write, as Jira's document format: headings, lists, code
/// blocks and paragraphs, with bold, code and links inside them. Anything else
/// stays as the text it is.
fn markdown_to_adf(text: &str) -> Value {
    let mut blocks: Vec<Value> = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let text = text.replace("\r\n", "\n");
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if let Some(language) = trimmed.strip_prefix("```") {
            flush(&mut paragraph, &mut blocks);
            let code: Vec<&str> = lines
                .by_ref()
                .take_while(|line| line.trim() != "```")
                .collect();
            let mut block = json!({ "type": "codeBlock", "content": [] });
            if !language.is_empty() {
                block["attrs"] = json!({ "language": language });
            }
            if code.iter().any(|line| !line.is_empty()) {
                block["content"] = json!([{ "type": "text", "text": code.join("\n") }]);
            }
            blocks.push(block);
        } else if let Some((level, title)) = heading(trimmed) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(json!({
                "type": "heading", "attrs": { "level": level }, "content": inline(title),
            }));
        } else if let Some((kind, item)) = list_item(trimmed) {
            flush(&mut paragraph, &mut blocks);
            let item = json!({
                "type": "listItem",
                "content": [{ "type": "paragraph", "content": inline(item) }],
            });
            match blocks.last_mut().filter(|last| last["type"] == kind) {
                Some(list) => list["content"].as_array_mut().unwrap().push(item),
                None => blocks.push(json!({ "type": kind, "content": [item] })),
            }
        } else if trimmed.is_empty() {
            flush(&mut paragraph, &mut blocks);
        } else {
            paragraph.push(trimmed);
        }
    }
    flush(&mut paragraph, &mut blocks);
    json!({ "type": "doc", "version": 1, "content": blocks })
}

fn flush(paragraph: &mut Vec<&str>, blocks: &mut Vec<Value>) {
    if paragraph.is_empty() {
        return;
    }
    let mut content = Vec::new();
    for (index, line) in paragraph.drain(..).enumerate() {
        if index > 0 {
            content.push(json!({ "type": "hardBreak" }));
        }
        content.extend(inline(line));
    }
    blocks.push(json!({ "type": "paragraph", "content": content }));
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let title = line.trim_start_matches('#');
    let level = line.len() - title.len();
    let title = title.strip_prefix(' ')?.trim();
    ((1..=6).contains(&level) && !title.is_empty()).then_some((level, title))
}

fn list_item(line: &str) -> Option<(&'static str, &str)> {
    if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        return Some(("bulletList", item.trim())).filter(|(_, item)| !item.is_empty());
    }
    let (number, item) = line.split_once(". ")?;
    (!number.is_empty()
        && number.len() < 4
        && number.bytes().all(|b| b.is_ascii_digit())
        && !item.trim().is_empty())
    .then_some(("orderedList", item.trim()))
}

fn inline(mut text: &str) -> Vec<Value> {
    let mut nodes = Vec::new();
    let mut plain = String::new();
    let push_plain = |plain: &mut String, nodes: &mut Vec<Value>| {
        if !plain.is_empty() {
            nodes.push(json!({ "type": "text", "text": std::mem::take(plain) }));
        }
    };
    while let Some(first) = text.chars().next() {
        let marked = between(text, "**", "**")
            .map(|(inner, rest)| (inner, json!({ "type": "strong" }), rest))
            .or_else(|| {
                between(text, "`", "`").map(|(inner, rest)| (inner, json!({"type": "code"}), rest))
            })
            .or_else(|| {
                let (label, rest) = between(text, "[", "](")?;
                let (href, rest) = rest.split_once(')')?;
                (href.starts_with("http://") || href.starts_with("https://")).then(|| {
                    let mark = json!({ "type": "link", "attrs": { "href": href } });
                    (label, mark, rest)
                })
            });
        match marked {
            Some((inner, mark, rest)) => {
                push_plain(&mut plain, &mut nodes);
                nodes.push(json!({ "type": "text", "text": inner, "marks": [mark] }));
                text = rest;
            }
            None => {
                plain.push(first);
                text = &text[first.len_utf8()..];
            }
        }
    }
    push_plain(&mut plain, &mut nodes);
    nodes
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<(&'a str, &'a str)> {
    let (inner, rest) = text.strip_prefix(open)?.split_once(close)?;
    (!inner.trim().is_empty()).then_some((inner, rest))
}

#[cfg(test)]
mod tests;
