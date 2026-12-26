use super::*;
use axum::body::Body;

#[test]
fn reject_overrides_unknown_commands_and_invalid_dimensions() {
    let id = Uuid::new_v4().to_string();
    for input in [
        json!({"op":"exec"}),
        json!({"op":"open","cols":80,"rows":24,"cwd":"/tmp"}),
        json!({"op":"open","cols":80,"rows":24,"kind":"local"}),
        json!({"op":"open","cols":1,"rows":24}),
        json!({"op":"open","cols":80,"rows":501}),
        json!({"op":"resume","sessionId":id,"cols":80,"rows":0}),
        json!({"op":"resize","sessionId":id,"cols":1001,"rows":1}),
        json!({"op":"read","sessionId":"invalid"}),
        json!({"op":"read","sessionId":id,"cursor":-1}),
        json!({"op":"read","sessionId":id,"cursor":null}),
        json!({"op":"read","sessionId":Uuid::nil().to_string()}),
    ] {
        assert!(
            Action::parse(input.to_string().as_bytes()).is_err(),
            "{input}"
        );
    }
    for (op, cols, rows) in [("resume", 1000, 1), ("resize", 2, 500)] {
        let input = json!({"op":op,"sessionId":id,"cols":cols,"rows":rows});
        assert!(Action::parse(input.to_string().as_bytes()).is_ok());
    }
}

#[test]
fn writes_are_byte_bounded_and_canonical_base64() {
    let parse = |data: &str| {
        Action::parse(
            json!({"op":"write","sessionId":Uuid::new_v4().to_string(),"data":data})
                .to_string()
                .as_bytes(),
        )
    };
    assert!(parse("").is_err());
    assert!(parse("bad!").is_err());
    assert!(parse(&B64.encode(vec![0; 65537])).is_err());
    assert!(parse(&B64.encode(vec![0; 65536])).is_ok());
}

#[test]
fn require_same_origin_and_an_unambiguous_project() {
    let make = |query: &str, mime: &str, site: &str| {
        Request::builder()
            .uri(format!("/api/core/sandbox/terminal?{query}"))
            .header("x-project-token", "project")
            .header("content-type", mime)
            .header("sec-fetch-site", site)
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        project_token(&make(
            "token=project",
            "application/json; charset=utf-8",
            "same-origin"
        ))
        .unwrap(),
        "project"
    );
    for site in ["cross-site", "same-site"] {
        assert_eq!(
            project_token(&make("", "application/json", site))
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );
    }
    assert!(project_token(&make("", "text/plain", "same-origin")).is_err());
    assert!(
        project_token(&make(
            "token=project&token=other",
            "application/json",
            "same-origin"
        ))
        .is_err()
    );
}

#[test]
fn account_slots_include_pending_open_and_release_on_failure() {
    let registry = Arc::new(Registry::default());
    let mut slots = (0..8)
        .map(|_| registry.reserve("owner").unwrap())
        .collect::<Vec<_>>();
    assert!(matches!(
        registry.reserve("owner"),
        Err(Error(StatusCode::CONFLICT, _))
    ));
    assert!(registry.reserve("other").is_ok());
    slots.pop();
    assert!(registry.reserve("owner").is_ok());
    drop(slots);
    assert!(registry.counts.lock().unwrap().is_empty());
}

#[test]
fn replay_cursor_survives_split_utf8_and_exit() {
    let mut output = Output::default();
    let bytes = "云电脑\r\n".as_bytes();
    output.replay.append(&bytes[..2]);
    assert_eq!(
        output.reply(0, true),
        json!({"data":B64.encode(&bytes[..2]),"cursor":2,"exited":false})
    );
    output.replay.append(&bytes[2..]);
    output.exited = true;
    assert_eq!(
        output.reply(2, true),
        json!({"data":B64.encode(&bytes[2..]),"cursor":bytes.len(),"exited":true})
    );
    assert_eq!(
        output.reply(0, false),
        json!({"data":B64.encode(bytes),"exited":true})
    );
    assert_eq!(output.reply(bytes.len() as u64, true)["data"], "");
}

#[test]
fn bounded_replay_discards_partial_first_line_on_overflow() {
    let mut replay = replay::Replay::default();
    let mut all = vec![b'a'; 512 * 1024];
    all[8] = b'\n';
    for block in all.chunks(65536) {
        replay.append(block);
    }
    let tail = [0, 255, 3, 10];
    replay.append(&tail);
    all.extend(tail);
    assert_eq!(replay.since(0), B64.encode(&all[9..]));
    assert_eq!(replay.since(524288), B64.encode(tail));
}

#[test]
fn replay_handles_wrapped_chunks_and_recovers_utf8_boundary() {
    let mut replay = replay::Replay::default();
    let chunk = "界".repeat(21845);
    for _ in 0..9 {
        let cursor = replay.cursor;
        replay.append(chunk.as_bytes());
        assert_eq!(replay.since(cursor), B64.encode(chunk.as_bytes()));
    }
    assert_eq!(replay.since(0), B64.encode("界".repeat(524288 / 3)));
}
