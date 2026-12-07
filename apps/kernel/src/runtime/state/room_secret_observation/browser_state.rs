//! MP-08 / MP-09 / MP-10 / MP-11: page text in fixed browser inventory replies.
use super::*;

impl RoomSecretObservations {
    pub(in crate::runtime::state) fn scrub_kernel_browser_state(
        &self,
        room: &str,
        mut result: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        // The controller owns keys, enums and identities. These are the only
        // inventory fields populated from a page or its suggested filename.
        let mut paths = Vec::new();
        let mut page_values = Vec::new();
        for (collection, fields) in [
            ("tabs", &["title", "url", "back_url", "forward_url"][..]),
            ("dialogs", &["message", "default_prompt", "origin"][..]),
            ("downloads", &["name", "path"][..]),
        ] {
            if let Some(items) = result.get(collection).and_then(serde_json::Value::as_array) {
                for (index, item) in items.iter().enumerate() {
                    for field in fields {
                        if collection == "dialogs"
                            && *field == "message"
                            && item["kind"] == "permission"
                        {
                            continue;
                        }
                        if let Some(value) = item.get(*field) {
                            paths.push(format!("/{collection}/{index}/{field}"));
                            page_values.push(value.clone());
                        }
                    }
                }
            }
        }
        if let Some(value) = result.get("history_url") {
            paths.push("/history_url".to_string());
            page_values.push(value.clone());
        }
        let cleaned: Vec<serde_json::Value> = self.scrub(room, page_values)?;
        for (path, value) in paths.into_iter().zip(cleaned) {
            *result.pointer_mut(&path).ok_or_else(protection_error)? = value;
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestTempDir;

    #[test]
    fn scrub_kernel_browser_state_redacts_history_urls() {
        let root = TestTempDir::new("browser-state-history-scrub");
        let store = RoomSecretObservations::new(root.path().join("observations"), BTreeSet::new());
        let secret = "vault-history-secret-token-98765";
        store.register("room", secret).unwrap();
        let reply = serde_json::json!({
            "generation": 1,
            "history_url": format!("https://example.com/back?token={secret}"),
            "tabs": [{
                "tab_id": "host-tab-1",
                "title": "Current",
                "url": "https://example.com/current",
                "back_url": format!("https://example.com/prev?token={secret}"),
                "forward_url": format!("https://example.com/next?token={secret}")
            }]
        });
        let scrubbed = store.scrub_kernel_browser_state("room", reply).unwrap();
        let text = scrubbed.to_string();
        assert!(!text.contains(secret), "secret leaked: {text}");
        assert_eq!(
            scrubbed["history_url"],
            "https://example.com/back?token=[redacted]"
        );
        assert_eq!(
            scrubbed["tabs"][0]["back_url"],
            "https://example.com/prev?token=[redacted]"
        );
        assert_eq!(
            scrubbed["tabs"][0]["forward_url"],
            "https://example.com/next?token=[redacted]"
        );
    }
}
