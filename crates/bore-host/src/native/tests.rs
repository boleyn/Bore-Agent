use super::*;

#[test]
fn exact_origin_and_absolute_executable_are_required() {
    let host = env::current_exe().unwrap();
    let id = "abcdefghijklmnopabcdefghijklmnop";
    let origin = format!("chrome-extension://{id}/");
    assert!(valid_origin(&origin));
    let config = manifest(&host, id).unwrap();
    assert_eq!(config["name"], NAME);
    assert_eq!(config["type"], "stdio");
    assert_eq!(config["path"], host.to_str().unwrap());
    assert_eq!(config["allowed_origins"], json!([origin]));
    for id in [
        "",
        "*",
        "abcdefghijklmnopabcdefghijklmnop/",
        "qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
    ] {
        assert!(manifest(&host, id).is_err());
    }
    assert!(manifest(Path::new("host"), id).is_err());
    assert!(run(&["chrome-extension://*/"]).is_err());
    assert!(run(&["chrome-extension://abcdefghijklmnopabcdefghijklmnop/other"]).is_err());
    assert!(run(&["register", "../edge", id]).is_err());
    assert!(run(&["unregister", "other"]).is_err());
}

fn frame(body: &[u8]) -> Vec<u8> {
    [(body.len() as u32).to_ne_bytes().as_slice(), body].concat()
}

#[tokio::test]
async fn validates_each_native_endian_frame_before_forwarding_it_unchanged() {
    let first = frame(br#"{ "type" : "offer" }"#);
    let next = frame(br#"{"type":"ready"}"#);
    let data = [&first[..], &next].concat();
    let mut output = Vec::new();
    forward(data.as_slice(), &mut output).await.unwrap();
    assert_eq!(output, data);
    for invalid in [
        vec![0; 4],
        vec![1; 3],
        8u32.to_ne_bytes().to_vec(),
        ((MAX_FRAME + 1) as u32).to_ne_bytes().to_vec(),
        frame(b"{broken"),
    ] {
        let input = [&first[..], &invalid].concat();
        output.clear();
        assert!(forward(input.as_slice(), &mut output).await.is_err());
        assert_eq!(output, first);
    }
}
