//! MP-08/MP-10: account-local OpenCode model selection.

use super::{OpenCodeClient, OpenCodeProviderCatalog};
use crate::error::DaemonError;

impl OpenCodeClient {
    /// Validate against this run's native account server, never a merged home catalog.
    pub fn validated_model(&self, requested: Option<&str>) -> Result<Option<String>, DaemonError> {
        let Some(requested) = requested
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != "default")
        else {
            // With no selection, OpenCode owns its native default choice.
            *self
                .model_selection_cache
                .lock()
                .expect("OpenCode model selection cache poisoned") = None;
            return Ok(None);
        };
        let cached = self
            .model_selection_cache
            .lock()
            .expect("OpenCode model selection cache poisoned")
            .as_ref()
            .filter(|(selection, resolved)| selection == requested || resolved == requested)
            .map(|(_, resolved)| resolved.clone());
        if let Some(resolved) = cached {
            return Ok(Some(resolved));
        }
        let catalog = self.v2_provider_catalog(Some(requested))?;
        let resolved = resolve_model(&catalog, requested)
            .map_err(|message| self.protocol_error("opencode_prompt_model", message))?;
        *self
            .model_selection_cache
            .lock()
            .expect("OpenCode model selection cache poisoned") =
            Some((requested.to_string(), resolved.clone()));
        Ok(Some(resolved))
    }
}

fn matches_requested(qualified: &str, requested: &str) -> bool {
    if requested.contains('/') {
        qualified == requested
    } else {
        qualified
            .split_once('/')
            .is_some_and(|(_, model)| model == requested)
    }
}

fn resolve_model(catalog: &OpenCodeProviderCatalog, requested: &str) -> Result<String, String> {
    let available = catalog
        .all
        .iter()
        .filter(|provider| catalog.connected.contains(&provider.id))
        .flat_map(|provider| {
            provider
                .models
                .keys()
                .map(move |model| format!("{}/{model}", provider.id))
        })
        .collect::<Vec<_>>();
    let matches = available
        .iter()
        .filter(|qualified| matches_requested(qualified, requested))
        .collect::<Vec<_>>();
    let listed = if available.is_empty() {
        "none".to_string()
    } else {
        available
            .iter()
            .take(12)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    };
    let truncated = if available.len() > 12 {
        " (list truncated)"
    } else {
        ""
    };
    match matches.as_slice() {
        [selected] => Ok((*selected).clone()),
        [] => {
            let in_disconnected_provider = catalog
                .all
                .iter()
                .filter(|provider| !catalog.connected.contains(&provider.id))
                .flat_map(|provider| {
                    provider
                        .models
                        .keys()
                        .map(move |model| format!("{}/{model}", provider.id))
                })
                .any(|qualified| matches_requested(&qualified, requested));
            if in_disconnected_provider {
                Err(format!(
                    "OpenCode model `{requested}` needs an OpenCode account that is not connected. Add the model's provider in Provider Accounts, or select one of the models that run without an account. Available models: {listed}{truncated}",
                ))
            } else {
                Err(format!(
                    "OpenCode model `{requested}` was not found in this account's connected catalog. To use a custom or workspace-defined model, define it in `opencode.json` (in the workspace root or OpenCode config directory) and restart the agent, or select an available catalog model: {listed}{truncated}",
                ))
            }
        }
        _ => Err(format!(
            "OpenCode model `{requested}` is ambiguous. Select a provider-qualified catalog model: {}",
            matches.iter().map(|value| value.as_str()).collect::<Vec<_>>().join(", "),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Duration;

    use serde_json::{json, Value};

    use crate::provider::opencode_client::wire_fixture;
    use crate::provider::{AgentExecutionMode, OpenCodeClient};

    /// Answers until the wished prompts have arrived; with none, until the model list was read.
    fn server(prompt_count: usize) -> (String, thread::JoinHandle<Vec<Value>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            let mut prompts = 0;
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0; 2048];
                loop {
                    let n = stream.read(&mut buffer).unwrap();
                    assert_ne!(n, 0);
                    bytes.extend_from_slice(&buffer[..n]);
                    let text = String::from_utf8_lossy(&bytes);
                    if let Some((headers, body)) = text.split_once("\r\n\r\n") {
                        let length = headers
                            .lines()
                            .find_map(|line| {
                                line.strip_prefix("Content-Length: ")?.parse::<usize>().ok()
                            })
                            .unwrap_or(0);
                        if body.len() >= length {
                            break;
                        }
                    }
                }
                let text = String::from_utf8(bytes).unwrap();
                let (headers, body) = text.split_once("\r\n\r\n").unwrap();
                let line = headers.lines().next().unwrap();
                let post = line.starts_with("POST /api/session/") && line.contains("/prompt ");
                requests.push(json!({"line": line, "post": post,
                    "body": serde_json::from_str::<Value>(body).unwrap_or(Value::Null)}));
                let payload = wire_fixture::models(line, &[("linked", &["available", "second"])])
                    .unwrap_or_default();
                let status = if payload.is_empty() {
                    "204 No Content"
                } else {
                    "200 OK"
                };
                write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len()).unwrap();
                if post {
                    prompts += 1;
                }
                if prompts >= prompt_count.max(1)
                    || (prompt_count == 0 && line.starts_with("GET /api/model/default "))
                {
                    break;
                }
            }
            requests
        });
        (endpoint, handle)
    }

    // MP-08 / MP-10 / PANE-11: keep validation local to a native client.
    #[test]
    fn panes_stream_model_cache_reuses_only_the_current_client_selection() {
        let (endpoint, captured) = server(4);
        let client = OpenCodeClient::new("run-one", &endpoint).unwrap();
        for model in ["available", "linked/available", "second"] {
            client
                .submit_prompt(
                    "session",
                    "message",
                    "hello",
                    &[],
                    None,
                    Some(model),
                    None,
                    AgentExecutionMode::Build,
                    false,
                    None,
                )
                .unwrap();
        }
        OpenCodeClient::new("run-two", &endpoint)
            .unwrap()
            .submit_prompt(
                "session-two",
                "message-two",
                "hello",
                &[],
                None,
                Some("available"),
                None,
                AgentExecutionMode::Build,
                false,
                None,
            )
            .unwrap();
        let requests = captured.join().unwrap();
        assert_eq!(requests.iter().filter(|r| r["line"] == "GET /api/provider HTTP/1.1").count(), 3,
            "same selection/qualified alias must reuse validation; changed model and another client must validate");
        assert_eq!(requests.iter().filter(|r| r["post"] == true).count(), 4);
    }

    fn submit(endpoint: &str, model: &str) -> Result<(), crate::error::DaemonError> {
        OpenCodeClient::new("test", endpoint)
            .unwrap()
            .submit_prompt(
                "session",
                "message",
                "hello",
                &[],
                None,
                Some(model),
                None,
                AgentExecutionMode::Build,
                false,
                None,
            )
    }

    #[test]
    fn unavailable_explicit_model_fails_before_prompt_post() {
        let (endpoint, captured) = server(0);
        let result = submit(&endpoint, "linked/missing");
        let requests = captured.join().unwrap();
        assert!(
            result.is_err(),
            "unavailable selection must fail before a provider turn"
        );
        let error = result.unwrap_err().to_string();
        assert!(error.contains("linked/missing"));
        assert!(error.contains("linked/available"));
        assert!(requests.iter().all(|r| r["post"] == false));
    }

    #[test]
    fn unqualified_model_uses_unique_connected_catalog_provider() {
        let (endpoint, captured) = server(1);
        submit(&endpoint, "available").unwrap();
        let requests = captured.join().unwrap();
        let chosen = requests
            .iter()
            .find(|r| r["line"] == "POST /api/session/session/model HTTP/1.1")
            .unwrap();
        assert_eq!(
            chosen["body"]["model"],
            json!({"providerID": "linked", "id": "available"})
        );
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::resolve_model;
    use crate::provider::OpenCodeProviderCatalog;
    use serde_json::json;

    fn catalog(connected: &[&str]) -> OpenCodeProviderCatalog {
        serde_json::from_value(json!({"all": [
            {"id": "first", "name": "First", "models": {"same": {"id": "same", "name": "Same"}}},
            {"id": "second", "name": "Second", "models": {"same": {"id": "same", "name": "Same"},
                "nested/model": {"id": "nested/model", "name": "Nested"}}}
        ], "default": {}, "connected": connected}))
        .unwrap()
    }

    #[test]
    fn explicit_provider_qualifier_is_preserved() {
        assert_eq!(
            resolve_model(&catalog(&["first", "second"]), "second/same").unwrap(),
            "second/same"
        );
        assert_eq!(
            resolve_model(&catalog(&["second"]), "second/nested/model").unwrap(),
            "second/nested/model"
        );
    }

    #[test]
    fn unqualified_ambiguity_requires_user_selection() {
        let error = resolve_model(&catalog(&["first", "second"]), "same").unwrap_err();
        assert!(error.contains("ambiguous"));
        assert!(error.contains("first/same"));
        assert!(error.contains("second/same"));
    }

    #[test]
    fn models_of_disconnected_accounts_are_not_available() {
        let catalog = catalog(&["first"]);
        let error = resolve_model(&catalog, "second/same").unwrap_err();
        assert!(error.contains("not connected"), "{error}");
        assert!(error.contains("Provider Accounts"), "{error}");
        assert_eq!(resolve_model(&catalog, "same").unwrap(), "first/same");
    }

    #[test]
    fn unrecognized_model_explains_how_to_register_a_workspace_defined_model() {
        let catalog = catalog(&["first"]);
        for requested in ["custom/local-llm", "first/not-in-catalog"] {
            let error = resolve_model(&catalog, requested).unwrap_err();
            assert!(error.contains(requested), "{error}");
            assert!(error.contains("opencode.json"), "{error}");
            assert!(error.contains("workspace-defined"), "{error}");
            assert!(
                !error.contains("needs an OpenCode account that is not connected"),
                "unrecognized custom model should not blame a disconnected account: {error}"
            );
        }
    }
}
