use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// A Jira on this machine: answers each request line from `replies`, empty as
/// Jira does for edits, and keeps what it was sent.
fn jira(replies: &[(&str, Value)]) -> (JiraConfig, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let site = format!("http://{}", listener.local_addr().unwrap());
    let replies: Vec<(String, Value)> = replies
        .iter()
        .map(|(line, reply)| (line.to_string(), reply.clone()))
        .collect();
    let seen = Seen::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                let header = header.to_lowercase();
                if let Some(value) = header.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let line = line.trim().trim_end_matches(" HTTP/1.1").to_owned();
            let reply = replies.iter().find(|(l, _)| line.starts_with(l.as_str()));
            let (status, text) = match reply {
                Some((_, Value::Null)) => ("204 No Content", String::new()),
                Some((_, reply)) => ("200 OK", reply.to_string()),
                None => ("404 Not Found", String::new()),
            };
            log.lock()
                .unwrap()
                .push((line, serde_json::from_slice(&body).unwrap_or(Value::Null)));
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    let config = JiraConfig {
        site,
        email: "someone@example.com".into(),
        token: "not-a-token".into(),
    };
    (config, seen)
}

fn act(config: &JiraConfig, action: &str, input: Value) -> Result<Value, String> {
    crate::app_access::validate_operator(action, &input)?;
    run_with(config, Path::new("/nonexistent"), action, &input)
}

fn moves() -> Value {
    json!({"transitions":[
        {"id":"11","name":"Start","to":{"name":"In Progress"}},
        {"id":"31","name":"Finish","to":{"name":"Done"}}
    ]})
}

#[test]
fn an_issue_can_be_created_edited_and_commented() {
    let (config, seen) = jira(&[
        ("GET /rest/api/3/myself", json!({"accountId":"me-1"})),
        ("POST /rest/api/3/issue/KAN-1/comment", json!({"id":"70"})),
        ("POST /rest/api/3/issue", json!({"id":"1","key":"KAN-7"})),
        ("PUT /rest/api/3/issue/KAN-7", Value::Null),
    ]);
    let made = act(
        &config,
        "jira.create",
        json!({"projectKey":"KAN","summary":"Booking","description":"Pick **seats**","labels":["web"],"assignee":"me"}),
    )
    .unwrap();
    assert_eq!(made["key"], "KAN-7");
    act(
        &config,
        "jira.update",
        json!({"key":"KAN-7","priority":"High","assignee":"none","dueDate":""}),
    )
    .unwrap();
    let said = act(
        &config,
        "jira.comment",
        json!({"key":"KAN-1","body":"Done"}),
    )
    .unwrap();
    assert!(said["url"]
        .as_str()
        .unwrap()
        .ends_with("focusedCommentId=70"));

    let seen = seen.lock().unwrap();
    let fields = &seen[1].1["fields"];
    assert_eq!(fields["project"]["key"], "KAN");
    assert_eq!(fields["issuetype"]["name"], "Task");
    assert_eq!(fields["assignee"]["accountId"], "me-1");
    assert_eq!(rich_text(fields.get("description")), "Pick **seats**");
    // Only what was given changes, and an empty field is cleared.
    assert_eq!(
        seen[2].1,
        json!({"fields":{"priority":{"name":"High"},"assignee":null,"duedate":null}})
    );
}

#[test]
fn a_status_change_uses_the_step_that_leads_there_or_says_which_exist() {
    let (config, seen) = jira(&[
        ("GET /rest/api/3/issue/KAN-1/transitions", moves()),
        ("POST /rest/api/3/issue/KAN-1/transitions", Value::Null),
    ]);
    let moved = act(
        &config,
        "jira.move",
        json!({"key":"KAN-1","status":"in progress"}),
    )
    .unwrap();
    assert_eq!(moved["status"], "In Progress");
    assert_eq!(seen.lock().unwrap()[1].1["transition"]["id"], "11");
    let error = act(
        &config,
        "jira.move",
        json!({"key":"KAN-1","status":"Review"}),
    )
    .unwrap_err();
    assert!(error.contains("In Progress, Done"), "{error}");
    assert_eq!(seen.lock().unwrap().len(), 3, "nothing was sent");
}

#[test]
fn an_unclear_person_is_never_guessed() {
    let (config, seen) = jira(&[
        (
            "GET /rest/api/3/user/assignable/search",
            json!([{"accountId":"a","displayName":"Ana Ruiz"},{"accountId":"b","displayName":"Ana Paz"}]),
        ),
        ("PUT /rest/api/3/issue/KAN-1", Value::Null),
    ]);
    let error = act(
        &config,
        "jira.update",
        json!({"key":"KAN-1","assignee":"Ana"}),
    )
    .unwrap_err();
    assert!(error.contains("Ana Ruiz, Ana Paz"), "{error}");
    act(
        &config,
        "jira.update",
        json!({"key":"KAN-1","assignee":"ana paz"}),
    )
    .unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen[2].1["fields"]["assignee"]["accountId"], "b");
}

#[test]
fn reading_an_issue_brings_its_comments_links_and_next_statuses() {
    let (config, _) = jira(&[
        (
            "GET /rest/api/3/issue/KAN-1?",
            json!({"key":"KAN-1","fields":{"summary":"First","status":{"name":"To Do"},"assignee":null,
                "description":{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Body"}]}]}}}),
        ),
        (
            "GET /rest/api/3/issue/KAN-1/comment",
            json!({"total":1,"comments":[{"id":"1","author":{"displayName":"Ana"},"created":"2026-12-20T10:00:00.000+0000","body":"Hi"}]}),
        ),
        ("GET /rest/api/3/issue/KAN-1/transitions", moves()),
    ]);
    let issue = act(&config, "jira.issue", json!({"key":"KAN-1"})).unwrap();
    assert_eq!(issue["status"], "To Do");
    assert_eq!(issue["description"], "Body");
    assert_eq!(issue["comments"][0]["body"], "Hi");
    assert_eq!(issue["canMoveTo"], json!(["In Progress", "Done"]));
}

#[test]
fn links_follow_the_direction_of_the_words_used() {
    let (config, seen) = jira(&[
        (
            "GET /rest/api/3/issueLinkType",
            json!({"issueLinkTypes":[{"name":"Blocks","inward":"is blocked by","outward":"blocks"}]}),
        ),
        ("POST /rest/api/3/issueLink", Value::Null),
    ]);
    for (relation, from) in [("blocks", "KAN-1"), ("is blocked by", "KAN-2")] {
        act(
            &config,
            "jira.link",
            json!({"key":"KAN-1","relation":relation,"other":"KAN-2"}),
        )
        .unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.last().unwrap().1["inwardIssue"]["key"], from);
    }
}

#[test]
fn bad_input_and_a_missing_connection_stop_before_jira() {
    let (config, seen) = jira(&[]);
    for (action, input) in [
        ("jira.update", json!({"key":"KAN-1"})),
        ("jira.update", json!({"key":"KAN-1","labels":"web"})),
        ("jira.update", json!({"key":"../myself","summary":"x"})),
        ("jira.create", json!({"projectKey":"KAN"})),
        ("jira.delete", json!({"key":"KAN-1"})),
    ] {
        assert!(act(&config, action, input).is_err(), "{action}");
    }
    assert!(seen.lock().unwrap().is_empty());
    let error = run(
        Path::new("/nonexistent"),
        "jira.search",
        &json!({"jql":"x"}),
    )
    .unwrap_err();
    assert_eq!(error, "Connect Jira in Settings");
}

#[test]
fn markdown_survives_the_trip_to_jira_and_back() {
    let text = "## Plan\n\nUse `cargo` and [docs](https://example.com).\n\n- one\n- **two**\n\n1. first\n2. second\n\n```sh\nls -a\n\npwd\n```";
    assert_eq!(rich_text(Some(&markdown_to_adf(text))), text);
    assert_eq!(
        rich_text(Some(&markdown_to_adf("a * b ** c [x]"))),
        "a * b ** c [x]"
    );
}

#[test]
fn a_read_only_chat_is_only_let_through_to_the_commands_that_read() {
    let rules = claude_read_rules(Path::new("/opt/traziel desktop/app"));
    assert_eq!(rules.len(), 8);
    assert!(rules.contains(&"Bash(\"/opt/traziel desktop/app\" app jira.issue *)".into()));
    for rule in &rules {
        let action = rule.split(" app ").nth(1).unwrap();
        assert!(reads(action.trim_end_matches(" *)")), "{rule}");
    }
    assert!(claude_read_rules(Path::new("/opt/app (deleted)")).is_empty());
}
