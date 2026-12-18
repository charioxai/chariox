use super::*;
use serde_json::json;

fn github_graphql_route() -> GraphqlRoute {
    GraphqlRoute {
        queries: BTreeMap::from([
            ("repository".into(), RouteSafety::Read),
            ("node".into(), RouteSafety::Read),
            ("viewer".into(), RouteSafety::Read),
        ]),
        mutations: BTreeMap::from([
            ("removeLabelsFromLabelable".into(), RouteSafety::Write),
            ("markPullRequestReadyForReview".into(), RouteSafety::Write),
            ("enablePullRequestAutoMerge".into(), RouteSafety::Write),
            ("updateRefs".into(), RouteSafety::Destructive),
        ]),
    }
}

fn body(value: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&value).unwrap()
}

#[test]
fn plain_queries_and_shorthand_queries_stay_read() {
    let route = github_graphql_route();
    let explicit = body(json!({
        "query": "query GetRef($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { ref(qualifiedName: \"refs/heads/feat\") { target { oid } } } }",
        "variables": { "owner": "charioxai", "name": "chariox" }
    }));
    assert_eq!(required_safety(&explicit, &route), Ok(RouteSafety::Read));

    let shorthand = body(json!({
        "query": "{ viewer { login } node(id: \"PR_1\") { ... on PullRequest { title } } }"
    }));
    assert_eq!(required_safety(&shorthand, &route), Ok(RouteSafety::Read));
}

#[test]
fn ordinary_mutations_stay_write_while_update_refs_requires_destructive() {
    let route = github_graphql_route();
    for field in [
        "removeLabelsFromLabelable",
        "markPullRequestReadyForReview",
        "enablePullRequestAutoMerge",
    ] {
        let req = body(json!({
            "query": format!("mutation($id: ID!) {{ {field}(input: {{ pullRequestId: $id }}) {{ clientMutationId }} }}"),
            "variables": { "id": "PR_1" }
        }));
        assert_eq!(required_safety(&req, &route), Ok(RouteSafety::Write));
    }

    let delete = body(json!({
        "query": "mutation DeleteBranch($input: UpdateRefsInput!) { updateRefs(input: $input) { clientMutationId } }",
        "variables": { "input": { "repositoryId": "R_1" } }
    }));
    assert_eq!(
        required_safety(&delete, &route),
        Ok(RouteSafety::Destructive)
    );
}

#[test]
fn alias_hiding_update_refs_requires_destructive() {
    let route = github_graphql_route();
    let aliased = body(json!({
        "query": "mutation { removeLabelsFromLabelable: updateRefs(input: { repositoryId: \"R_1\" }) { clientMutationId } }"
    }));
    assert_eq!(
        required_safety(&aliased, &route),
        Ok(RouteSafety::Destructive)
    );

    // JSON unicode escape inside query string still resolves to updateRefs.
    let raw =
        br#"{"query":"mutation { innocent: \u0075pdateRefs(input: {}) { clientMutationId } }"}"#;
    assert_eq!(required_safety(raw, &route), Ok(RouteSafety::Destructive));
}

#[test]
fn root_named_and_inline_fragments_resolve_to_highest_safety() {
    let route = github_graphql_route();
    let named_fragment = body(json!({
        "query": r#"
            mutation DoWork($input: UpdateRefsInput!) {
                ...Outer
            }
            fragment Outer on Mutation {
                ...Inner
            }
            fragment Inner on Mutation {
                harmlessAlias: updateRefs(input: $input) @include(if: false) { clientMutationId }
            }
        "#
    }));
    assert_eq!(
        required_safety(&named_fragment, &route),
        Ok(RouteSafety::Destructive)
    );

    let inline_fragment = body(json!({
        "query": "mutation { ... on Mutation { updateRefs(input: {}) { clientMutationId } } }"
    }));
    assert_eq!(
        required_safety(&inline_fragment, &route),
        Ok(RouteSafety::Destructive)
    );

    let untyped_inline = body(json!({
        "query": "mutation { ... @skip(if: true) { updateRefs(input: {}) { clientMutationId } } }"
    }));
    assert_eq!(
        required_safety(&untyped_inline, &route),
        Ok(RouteSafety::Destructive)
    );
}

#[test]
fn mixed_write_and_destructive_mutations_require_destructive() {
    let route = github_graphql_route();
    let mixed = body(json!({
        "query": r#"
            mutation Mixed($a: RemoveLabelsFromLabelableInput!, $b: UpdateRefsInput!) {
                removeLabelsFromLabelable(input: $a) { clientMutationId }
                updateRefs(input: $b) { clientMutationId }
            }
        "#
    }));
    assert_eq!(
        required_safety(&mixed, &route),
        Ok(RouteSafety::Destructive)
    );
}

#[test]
fn multiple_operations_require_operation_name_and_evaluate_only_the_selected_one() {
    let route = github_graphql_route();
    let doc = r#"
        query ReadPr { viewer { login } }
        mutation DeleteBranch { updateRefs(input: {}) { clientMutationId } }
    "#;
    // Two operations without operationName -> refused.
    assert_eq!(
        required_safety(&body(json!({ "query": doc })), &route),
        Err(HttpError::Invalid)
    );
    assert_eq!(
        required_safety(
            &body(json!({ "query": doc, "operationName": null })),
            &route
        ),
        Err(HttpError::Invalid)
    );
    // Selecting unknown operationName -> refused.
    assert_eq!(
        required_safety(
            &body(json!({ "query": doc, "operationName": "Other" })),
            &route
        ),
        Err(HttpError::Invalid)
    );
    // Selecting ReadPr -> Read.
    assert_eq!(
        required_safety(
            &body(json!({ "query": doc, "operationName": "ReadPr" })),
            &route
        ),
        Ok(RouteSafety::Read)
    );
    // Selecting DeleteBranch -> Destructive.
    assert_eq!(
        required_safety(
            &body(json!({ "query": doc, "operationName": "DeleteBranch" })),
            &route
        ),
        Ok(RouteSafety::Destructive)
    );
}

#[test]
fn subscriptions_unlisted_fields_cycles_and_malformed_requests_fail_closed() {
    let route = github_graphql_route();

    // Unlisted root fields (including cross-operation type mismatch and introspection) -> RouteNotDeclared.
    for query in [
        "mutation { deleteRepository(input: {}) { clientMutationId } }",
        "query { updateRefs(input: {}) { clientMutationId } }",
        "mutation { viewer { login } }",
        "query { __schema { types { name } } }",
    ] {
        assert_eq!(
            required_safety(&body(json!({ "query": query })), &route),
            Err(HttpError::RouteNotDeclared),
            "{query}"
        );
    }

    // Subscriptions, fragment cycles, undefined fragments, syntax errors, and envelope tricks -> Invalid.
    for raw in [
        body(json!({ "query": "subscription { viewer { login } }" })),
        body(json!({ "query": "query Ok { viewer { login } } subscription Bad { viewer { login } }", "operationName": "Ok" })),
        body(json!({ "query": "mutation { ...A } fragment A on Mutation { ...B } fragment B on Mutation { ...A }" })),
        body(json!({ "query": "mutation { ...Missing }" })),
        body(json!({ "query": "mutation { updateRefs(" })),
        body(json!({ "query": "type Query { viewer: String }" })),
        body(json!({ "query": "query { viewer { login } } mutation { updateRefs(input: {}) { clientMutationId } }", "operationName": "x" })),
        body(json!({ "query": "{ viewer { login } } query Named { viewer { login } }", "operationName": "Named" })),
        body(json!({ "query": "" })),
        body(json!([{ "query": "{ viewer { login } }" }])),
        body(json!({ "query": "{ viewer { login } }", "extensions": { "persistedQuery": { "version": 1 } } })),
        body(json!({ "query": "{ viewer { login } }", "variables": "not-an-object" })),
        br#"{"query":"{ viewer { login } }","query":"mutation { updateRefs(input: {}) { clientMutationId } }"}"#.to_vec(),
        b"not json at all".to_vec(),
        Vec::new(),
    ] {
        assert_eq!(
            required_safety(&raw, &route),
            Err(HttpError::Invalid),
            "{}",
            String::from_utf8_lossy(&raw)
        );
    }

    // Comments and triple-quoted block strings containing braces/keywords parse cleanly.
    let tricky_strings = body(json!({
        "query": r#"
            # mutation { updateRefs(input: {}) { clientMutationId } }
            query ReadWithComment {
                repository(owner: "o", name: """} mutation { updateRefs \""" """) {
                    id
                }
            }
        "#
    }));
    assert_eq!(
        required_safety(&tricky_strings, &route),
        Ok(RouteSafety::Read)
    );
}

#[test]
fn content_type_requires_single_utf8_application_json() {
    assert!(is_json_content_type(&[(
        "Content-Type".into(),
        "application/json".into()
    )]));
    assert!(is_json_content_type(&[(
        "content-type".into(),
        "application/json; charset=utf-8".into()
    )]));
    assert!(is_json_content_type(&[(
        "content-type".into(),
        "application/json; charset=\"UTF-8\"".into()
    )]));

    for bad in [
        vec![],
        vec![("content-type".into(), "application/graphql".into())],
        vec![("content-type".into(), "text/plain".into())],
        vec![(
            "content-type".into(),
            "application/json; charset=utf-16".into(),
        )],
        vec![
            ("content-type".into(), "application/json".into()),
            ("content-type".into(), "application/json".into()),
        ],
    ] {
        assert!(!is_json_content_type(&bad), "{bad:?}");
    }
}
