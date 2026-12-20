use super::*;

fn rules() -> Rules {
    Rules {
        destinations: BTreeMap::from([
            (
                "https://api.example.com".into(),
                BTreeSet::from([HttpMethod::Get, HttpMethod::Post]),
            ),
            (
                "https://pay.example.com".into(),
                BTreeSet::from([HttpMethod::Get, HttpMethod::Post]),
            ),
        ]),
        protected_origins: BTreeSet::from(["https://pay.example.com".into()]),
        protected_routes: BTreeMap::from([
            (
                (
                    "https://pay.example.com".into(),
                    HttpMethod::Post,
                    "/payments".into(),
                ),
                "send_payment".into(),
            ),
            // Declared, but a GET cannot carry the approved parameters.
            (
                (
                    "https://pay.example.com".into(),
                    HttpMethod::Get,
                    "/payments".into(),
                ),
                "list_payments".into(),
            ),
        ]),
        credentialed: BTreeMap::new(),
    }
}

#[test]
fn a_protected_effect_matches_only_its_exact_declared_route() {
    let rules = rules();
    let (_, action) = rules
        .protected(
            "https://pay.example.com/payments",
            "POST",
            &[("Accept".into(), "application/json".into())],
        )
        .unwrap();
    assert_eq!(action, "send_payment");
    for (url, method, headers) in [
        ("https://pay.example.com/payments", "GET", vec![]),
        ("https://pay.example.com/payments/", "POST", vec![]),
        ("https://pay.example.com/payments?to=x", "POST", vec![]),
        ("https://pay.example.com/pay%6dents", "POST", vec![]),
        ("https://pay.example.com/refunds", "POST", vec![]),
        ("https://api.example.com/payments", "POST", vec![]),
        (
            "https://pay.example.com/payments",
            "POST",
            vec![("X-HTTP-Method-Override".to_owned(), "DELETE".to_owned())],
        ),
        // App headers cannot change the approved effect.
        (
            "https://pay.example.com/payments",
            "POST",
            vec![("Content-Type".to_owned(), "text/plain".to_owned())],
        ),
        (
            "https://pay.example.com/payments",
            "POST",
            vec![("Idempotency-Key".to_owned(), "k".to_owned())],
        ),
    ] {
        assert!(
            rules.protected(url, method, &headers).is_err(),
            "{method} {url} {headers:?}"
        );
    }
    // Without an operation, the protected origin stays fenced entirely.
    assert!(matches!(
        rules.target("https://pay.example.com/payments", "POST", &[]),
        Err(HttpError::ProtectedEffect)
    ));
}

#[test]
fn exact_signed_origin_and_method_are_required() {
    let rules = rules();
    assert!(rules
        .target("https://api.example.com/v1?q=hello", "POST", &[])
        .is_ok());
    for url in [
        "https://api.example.com.evil.test/",
        "http://api.example.com/",
        "https://api.example.com:444/",
        "https://elsewhere.example/",
    ] {
        assert!(matches!(
            rules.target(url, "GET", &[]),
            Err(HttpError::Destination)
        ));
    }
    assert!(matches!(
        rules.target("https://api.example.com/", "DELETE", &[]),
        Err(HttpError::Destination)
    ));
    for method in ["get", "CONNECT", "TRACE", "GET\r\n"] {
        assert!(matches!(
            rules.target("https://api.example.com/", method, &[]),
            Err(HttpError::Invalid)
        ));
    }
}

#[test]
fn credentials_fragments_and_control_bytes_are_rejected() {
    for url in [
        "https://user:secret@api.example.com/",
        "https://api.example.com/#private",
        "https://api.example.com/a\nb",
        // A label may not start with a hyphen (RFC 1123); no resolver query
        // or stream exists for it.
        "https://--1.sslip.io/",
        "file:///etc/passwd",
        "data:text/plain,hello",
    ] {
        assert!(matches!(
            rules().target(url, "GET", &[]),
            Err(HttpError::Invalid)
        ));
    }
}

#[test]
fn anonymous_transport_cannot_alias_a_declared_critical_service() {
    for path in [
        "/",
        "/harmless",
        "/%70ay",
        "/pay?method=POST",
        "/other/../pay",
    ] {
        assert!(matches!(
            rules().target(&format!("https://pay.example.com{path}"), "GET", &[]),
            Err(HttpError::ProtectedEffect)
        ));
    }
}

#[test]
fn transport_headers_cannot_override_routing_framing_or_credentials() {
    for name in [
        "HOST",
        "Authorization",
        "Cookie",
        "Proxy-Authorization",
        "Connection",
        "Content-Length",
        "Transfer-Encoding",
        "Expect",
        "Accept-Encoding",
        "Sec-WebSocket-Key",
        "X-HTTP-Method-Override",
    ] {
        assert!(matches!(
            request_headers(&[(name.into(), "value".into())]),
            Err(HttpError::Invalid)
        ));
    }
    assert!(matches!(
        request_headers(&[("x-safe".into(), "a\r\nb: c".into())]),
        Err(HttpError::Invalid)
    ));
    let headers = request_headers(&[
        (
            "Content-Type".into(),
            "multipart/form-data; boundary=fixture".into(),
        ),
        ("x-tag".into(), "one".into()),
        ("x-tag".into(), "two".into()),
    ])
    .unwrap();
    assert_eq!(headers.get_all("x-tag").iter().count(), 2);
    assert!(matches!(
        request_headers(&vec![("x".into(), "".into()); MAX_HEADERS + 1]),
        Err(HttpError::Limit)
    ));
    assert!(matches!(
        request_headers(&[("x".into(), "a".repeat(MAX_HEADER_BYTES))]),
        Err(HttpError::Limit)
    ));
}

#[test]
fn mixed_dns_private_ipv6_mapped_and_excess_answers_are_denied() {
    let target = rules()
        .target("https://api.example.com/", "GET", &[])
        .unwrap();
    let public: SocketAddr = "8.8.8.8:443".parse().unwrap();
    for denied in [
        "127.0.0.1:443",
        "169.254.169.254:443",
        "10.0.0.1:443",
        "[::1]:443",
        "[::ffff:8.8.8.8]:443",
        "[fc00::1]:443",
        "8.8.8.8:80",
    ] {
        assert!(matches!(
            target.validate_addresses([public, denied.parse().unwrap()]),
            Err(HttpError::Destination)
        ));
    }
    assert!(matches!(
        target.validate_addresses(vec![public; MAX_RESOLVED_ADDRESSES + 1]),
        Err(HttpError::Limit)
    ));
    assert_eq!(
        target.validate_addresses([public, public]).unwrap(),
        vec![public]
    );
}

#[test]
fn connected_socket_must_match_the_checked_numeric_endpoint() {
    let target = rules()
        .target("https://api.example.com/", "GET", &[])
        .unwrap();
    let selected = "8.8.8.8:443".parse().unwrap();
    target.require_connected(selected, selected).unwrap();
    for actual in ["127.0.0.1:443", "1.1.1.1:443", "8.8.8.8:80"] {
        assert!(matches!(
            target.require_connected(selected, actual.parse().unwrap()),
            Err(HttpError::Destination)
        ));
    }
}

mod wasi;

pub(super) fn github_rules() -> Rules {
    let route = |method, path: &str, safety| Route {
        redirect_hosts: Vec::new(),
        method,
        path: path[1..]
            .split('/')
            .map(|segment| {
                if segment.starts_with('{') {
                    Segment::Param
                } else {
                    Segment::Literal(segment.into())
                }
            })
            .collect(),
        safety,
        graphql: None,
    };
    Rules {
        destinations: BTreeMap::from([(
            "https://api.github.com".into(),
            BTreeSet::from([HttpMethod::Get, HttpMethod::Put]),
        )]),
        protected_origins: BTreeSet::new(),
        protected_routes: BTreeMap::new(),
        credentialed: BTreeMap::from([(
            "https://api.github.com".into(),
            Credentialed {
                label: "github".into(),
                routes: vec![
                    route(
                        HttpMethod::Get,
                        "/repos/{owner}/{repo}/pulls/{number}",
                        RouteSafety::Read,
                    ),
                    route(
                        HttpMethod::Put,
                        "/repos/{owner}/{repo}/pulls/{number}/merge",
                        RouteSafety::Destructive,
                    ),
                    Route {
                        redirect_hosts: vec!["*.blob.core.windows.net".into()],
                        ..route(
                            HttpMethod::Get,
                            "/repos/{owner}/{repo}/actions/jobs/{job_id}/logs",
                            RouteSafety::Read,
                        )
                    },
                ],
            },
        )]),
    }
}

#[test]
fn an_account_reaches_only_the_routes_of_the_signed_table() {
    let rules = github_rules();
    let call = rules
        .account_call(
            "https://api.github.com/repos/charioxai/drill/pulls/7?per_page=50",
            "GET",
            &[
                ("If-None-Match".into(), "\"abc\"".into()),
                ("Accept".into(), "application/json".into()),
            ],
        )
        .unwrap();
    assert_eq!(
        (call.credential.as_str(), call.safety),
        ("github", RouteSafety::Read)
    );
    let merge = rules
        .account_call("https://api.github.com/repos/o/r/pulls/7/merge", "PUT", &[])
        .unwrap();
    assert_eq!(merge.safety, RouteSafety::Destructive);

    for (url, method, expected) in [
        // Not in the table: another path, another method, a longer or shorter path.
        (
            "https://api.github.com/user",
            "GET",
            HttpError::RouteNotDeclared,
        ),
        (
            "https://api.github.com/repos/o/r/pulls/7",
            "PUT",
            HttpError::RouteNotDeclared,
        ),
        (
            "https://api.github.com/repos/o/r/pulls/7/merge",
            "GET",
            HttpError::RouteNotDeclared,
        ),
        (
            "https://api.github.com/repos/o/r/pulls/7/",
            "GET",
            HttpError::RouteNotDeclared,
        ),
        (
            "https://api.github.com/repos/o/r/pulls",
            "GET",
            HttpError::RouteNotDeclared,
        ),
        // A dot segment cannot reach another route.
        (
            "https://api.github.com/repos/o/r/pulls/7/../../issues",
            "GET",
            HttpError::RouteNotDeclared,
        ),
        (
            "https://api.github.com/repos/o/r/pulls/7/%2e%2e/%2e%2e/issues",
            "GET",
            HttpError::RouteNotDeclared,
        ),
        // A route parameter cannot smuggle a path separator past the table.
        (
            "https://api.github.com/repos/o/r/pulls/7%2F..%2Fmerge",
            "GET",
            HttpError::RouteNotDeclared,
        ),
        // Another origin or scheme is not the destination.
        (
            "https://evil.example.com/repos/o/r/pulls/7",
            "GET",
            HttpError::Destination,
        ),
        (
            "http://api.github.com/repos/o/r/pulls/7",
            "GET",
            HttpError::Destination,
        ),
    ] {
        assert_eq!(
            rules.account_call(url, method, &[]).err(),
            Some(expected),
            "{method} {url}"
        );
    }
    // The App sets no header the kernel owns or does not list.
    for name in [
        "Authorization",
        "authorization",
        "Cookie",
        "User-Agent",
        "X-HTTP-Method-Override",
        "Host",
        "X-Anything",
    ] {
        assert_eq!(
            rules
                .account_call(
                    "https://api.github.com/repos/o/r/pulls/7",
                    "GET",
                    &[(name.into(), "x".into())]
                )
                .err(),
            Some(HttpError::Invalid),
            "{name}"
        );
    }
}

#[test]
fn a_credentialed_destination_is_never_reached_anonymously_and_accounts_only_reach_it() {
    let rules = github_rules();
    assert_eq!(
        rules
            .target("https://api.github.com/repos/o/r/pulls/7", "GET", &[])
            .err(),
        Some(HttpError::AccountRequired)
    );
    // An account on an origin without credentials.
    let mut rules = rules;
    rules.destinations.insert(
        "https://api.example.com".into(),
        BTreeSet::from([HttpMethod::Get]),
    );
    assert_eq!(
        rules
            .account_call("https://api.example.com/x", "GET", &[])
            .err(),
        Some(HttpError::AccountUnknown)
    );
}

#[test]
fn only_the_redirect_hosts_of_the_matched_route_are_followed() {
    let rules = github_rules();
    let logs = rules
        .account_call(
            "https://api.github.com/repos/o/r/actions/jobs/9/logs",
            "GET",
            &[],
        )
        .unwrap()
        .target
        .with_authorization(Zeroizing::new("Bearer ghp_secret".into()));
    let next = logs
        .redirected("https://pipelines.blob.core.windows.net/logs/9.txt?sig=a%2Fb")
        .unwrap();
    assert_eq!(
        next.url().host_str(),
        Some("pipelines.blob.core.windows.net")
    );
    assert_eq!(next.url().query(), Some("sig=a%2Fb"));
    assert_eq!(next.method(), hyper::Method::GET);
    assert!(next.headers().is_empty());
    assert_eq!(next.sent_authorization(), None);
    assert!(next.authorization().is_some());
    assert!(
        next.redirected("https://other.blob.core.windows.net/x")
            .is_none(),
        "one hop"
    );
    for refused in [
        "https://blob.core.windows.net/logs",
        "https://x.core.windows.net/logs",
        "https://pipelines.blob.core.windows.net.evil.com/logs",
        "https://api.github.com/user",
        "https://203.0.113.9/logs",
        "http://pipelines.blob.core.windows.net/logs",
        "https://pipelines.blob.core.windows.net:444/logs",
        "https://u:p@pipelines.blob.core.windows.net/logs",
        "https://pipelines.blob.core.windows.net/logs#frag",
        "/logs",
    ] {
        assert!(logs.redirected(refused).is_none(), "{refused}");
    }
    // Another route of the same destination declares none, so it follows none.
    let pull = rules
        .account_call("https://api.github.com/repos/o/r/pulls/7", "GET", &[])
        .unwrap()
        .target;
    assert!(pull
        .redirected("https://pipelines.blob.core.windows.net/logs")
        .is_none());
}
