use super::*;

fn tool(name: &str, group: &str) -> Value {
    json!({"name":name,"toolset":group,"description":"Description",
           "parameters":{"type":"object","properties":{"ticketNumber":{"type":"integer"}}}})
}
fn answer(value: Value) -> Value {
    serde_json::from_str(value["content"].as_str().unwrap()).unwrap()
}

#[test]
fn only_the_authenticated_snapshot_is_callable() {
    assert!(Catalog::from_value(&Value::Null).is_none());
    let catalog = Catalog::from_value(
        &json!({"tools":[tool("Read","file")],"sources":[{"id":"books","label":"Library"}]}),
    )
    .unwrap();
    for name in ["Read", "mcp__books__find", "search_tools"] {
        assert!(catalog.allows(name));
    }
    for name in [
        "",
        "read",
        "Write",
        "call_dynamic_tool",
        "mcp__other__find",
        "mcp__books__",
        "mcp__books2__find",
    ] {
        assert!(!catalog.allows(name));
    }
    for args in [
        json!({}),
        json!({"query":false}),
        json!({"query":"","toolset":null}),
        json!({"query":"","limit":-1}),
        json!({"query":"","limit":6}),
        json!({"query":"","limit":2.5}),
    ] {
        assert_eq!(catalog.local(&args).unwrap()["isError"], true);
    }
}

#[test]
fn browse_offline_then_load_only_the_requested_source() {
    let mut catalog=Catalog::from_value(&json!({"tools":[tool("Read","file"),tool("Write","file"),tool("Edit","file"),tool("WebFetch","web")],"sources":[{"id":"books","label":"Library"}],"semantic":true})).unwrap();
    let overview = answer(catalog.local(&json!({"query":""})).unwrap());
    assert_eq!(
        overview,
        json!({"sources":[{"id":"books","label":"Library"}],"capabilities":[{"name":"file","count":2},{"name":"web","count":1}]})
    );
    assert_eq!(
        answer(
            catalog
                .local(&json!({"query":"","toolset":"file","limit":1}))
                .unwrap()
        )["total"],
        2
    );
    catalog
        .tools
        .push(serde_json::from_value(tool("mcp__books__find", "mcp")).unwrap());
    for args in [
        json!({"query":"","toolset":"books"}),
        json!({"query":"","toolset":"library"}),
        json!({"query":"mcp__books__find"}),
    ] {
        assert!(catalog.local(&args).is_none());
        assert!(matches!(
            catalog.search(&args, false),
            Search::Remote("books")
        ));
        let Search::Ranked(ranking) = catalog.search(&args, true) else {
            panic!()
        };
        assert!(!ranking.requires_embeddings());
        assert_eq!(
            answer(ranking.finish(&[])),
            json!({"matches":[tool("mcp__books__find","mcp")],"total":1})
        );
    }
}

#[test]
fn fixed_schemas_and_exact_match_in_large_catalog() {
    let mut tools: Vec<_> = (0..1000)
        .map(|i| tool(&format!("invoice_{i}"), "finance"))
        .collect();
    tools.push(tool("Read", "file"));
    for index in [999, 1000] {
        tools[index]["instructionSkills"] = json!(["fixture:instructions-1"]);
    }
    for cloud in [true, false] {
        let cat =
            Catalog::from_value(&json!({"tools":tools,"cloud":cloud,"semantic":true})).unwrap();
        let schemas = cat.schemas();
        assert_eq!(schemas.as_array().unwrap().len(), 3);
        let load = if cloud { "skill_view" } else { "Skill" };
        assert_eq!(
            schemas[0]["function"]["description"],
            format!(
                "Description Before use, load these instruction skills with {load}: fixture:instructions-1."
            )
        );
        assert_eq!(schemas[1]["function"]["name"], "search_tools");
        assert_eq!(schemas[2]["function"]["name"], "call_dynamic_tool");
        let found = answer(cat.local(&json!({"query":"INVOICE_999"})).unwrap());
        assert_eq!(found["matches"][0], tools[999]);
        assert_eq!(found["matches"].as_array().unwrap().len(), 5);
        assert_eq!(schemas, cat.schemas());
    }
}

#[test]
fn bilingual_search_and_semantic_fallback() {
    let mut catalog = Catalog::from_value(
        &json!({"tools":[tool("invoice","finance"),tool("WebFetch","web"),tool("Write","file")]}),
    )
    .unwrap();
    for (term, name) in [
        ("查询发票", "invoice"),
        ("网站", "WebFetch"),
        ("fetch", "WebFetch"),
        ("写入文件", "Write"),
    ] {
        assert_eq!(
            answer(catalog.local(&json!({"query":term})).unwrap())["matches"][0]["name"],
            name
        );
    }
    assert_eq!(
        answer(catalog.local(&json!({"query":"ticket"})).unwrap())["total"],
        3
    );
    assert_eq!(
        answer(catalog.local(&json!({"query":"Read"})).unwrap())["total"],
        0
    );
    assert_eq!(
        answer(catalog.local(&json!({"query":"unknown"})).unwrap())["total"],
        0
    );
    catalog.semantic = true;
    let q = json!({"query":"web write"});
    assert!(catalog.local(&q).is_none());
    let Search::Ranked(ranking) = catalog.search(&q, true) else {
        panic!()
    };
    assert_eq!(
        ranking.documents()[0],
        "invoice finance Description ticketNumber"
    );
    assert_eq!(
        answer(ranking.finish(&[1]))["matches"][0]["name"],
        "WebFetch"
    );
}

#[test]
fn stdio_source_lookup_never_returns_foreign_schemas() {
    let catalog = Catalog::from_value(
        &json!({"tools":[],"sources":[{"id":"host-docs","label":"Documents"}],"semantic":true}),
    )
    .unwrap();
    let name = "mcp__host-docs__find";
    for args in [
        json!({"toolset":"host-docs","query":"find"}),
        json!({"toolset":"documents","query":""}),
        json!({"query":name}),
        json!({"query":format!(" {name} ")}),
    ] {
        assert_eq!(catalog.source_id(&args), Some("host-docs"));
        let reply = catalog.source_result(
            &args,
            "host-docs",
            vec![
                tool(name, "mcp"),
                tool("mcp__host-other__find", "mcp"),
                tool("invoice", "finance"),
            ],
        );
        assert_eq!(
            answer(reply),
            json!({"total":1,"matches":[tool(name,"mcp")]})
        );
        assert_eq!(
            catalog.source_result(&args, "host-other", vec![])["isError"],
            true
        );
    }
    assert_eq!(
        catalog.source_id(&json!({"toolset":"host-docs","query":"","limit":0})),
        None
    );
}

#[test]
fn explicit_source_ids_take_priority_over_display_labels() {
    let catalog = Catalog::from_value(&json!({
        "tools":[tool("mcp__disabled__read","mcp")],
        "sources":[{"id":"first","label":"books"},{"id":"books","label":"My library"}]
    }))
    .unwrap();
    assert_eq!(
        catalog.source_id(&json!({"toolset":"books","query":""})),
        Some("books")
    );
    assert_eq!(
        catalog.source_id(&json!({"toolset":" My LIBRARY ","query":""})),
        Some("books")
    );
    assert!(!catalog.allows("mcp__disabled__read"));
}
