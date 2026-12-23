//! Human-only clipboard/link offers projected through the file-export prompt
//! slots. Taking an offer only returns its payload to the accepting terminal;
//! the kernel never touches an OS clipboard or opens a URL.
use super::app_request_card::AppRequestNames;
use super::KernelRuntimeState;
use crate::{
    durable_state::app_host_actions::{HostActionCommand, HostOffer},
    local::{AcceptAppHostActionRequest, AppHostAction, AppRequestErrorCode, LocalDaemonResponse},
    session::{RuntimeInteraction, RuntimeInteractionChoice},
};

impl KernelRuntimeState {
    pub(in crate::runtime) async fn app_host_action_pass(&self, now_ms: u64) {
        let store = self.owned.durable_state_store.clone();
        let Ok(Ok(pending)) = tokio::task::spawn_blocking(move || {
            store.app_host_action(HostActionCommand::Expire { now_ms })?;
            store.pending_app_host_actions(64)
        })
        .await
        else {
            return;
        };
        for offer in pending {
            if !self
                .app_control()
                .begin_validation_prompt(&offer.operation_id, &offer.owner)
            {
                continue;
            }
            let Some(session) = self.validation_session(&offer.owner) else {
                self.app_control()
                    .end_validation_prompt(&offer.operation_id);
                continue;
            };
            self.app_control()
                .show_validation_prompt(&offer.operation_id, &session);
            let names = self
                .app_request_names(&offer.owner, &offer.installation)
                .await;
            let interaction = host_interaction(&offer, &names)
                .with_timeout_sec((offer.expires_ms.saturating_sub(now_ms) / 1000).clamp(1, 300));
            let receiver = match self
                .create_kernel_operation_interaction(
                    match &offer.action {
                        AppHostAction::ClipboardWrite { .. } => {
                            crate::runtime::state::InteractionSurface::named("app_clipboard_write")
                        }
                        AppHostAction::OpenLink { .. } => {
                            crate::runtime::state::InteractionSurface::named("app_open_link")
                        }
                    },
                    &session,
                    &offer.owner,
                    interaction,
                )
                .await
            {
                Ok(receiver) => receiver,
                Err(_) => {
                    self.app_control()
                        .end_validation_prompt(&offer.operation_id);
                    continue;
                }
            };
            let runtime = self.clone();
            tokio::spawn(async move {
                let resolution = receiver.await.ok();
                if resolution.as_ref().is_some_and(|reply| {
                    reply.status == "answered"
                        && reply.choice_id.as_deref() == Some("accept_host_action")
                }) {
                    // The take path keeps the prompt slot until its durable
                    // transaction finishes, preventing a duplicate projection.
                    return;
                }
                if resolution.is_some_and(|reply| {
                    reply.status == "answered" && reply.choice_id.as_deref() == Some("decline")
                }) {
                    let store = runtime.owned.durable_state_store.clone();
                    let operation_id = offer.operation_id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        store.app_host_action(HostActionCommand::Decline {
                            owner: offer.owner,
                            operation_id,
                            now_ms: crate::session::unix_epoch_ms(),
                        })
                    })
                    .await;
                }
                runtime
                    .app_control()
                    .end_validation_prompt(&offer.operation_id);
            });
        }
    }

    pub(crate) async fn accept_app_host_action(
        &self,
        owner: String,
        request: AcceptAppHostActionRequest,
    ) -> LocalDaemonResponse {
        let failed = |code| LocalDaemonResponse::AppRequestFailed { code };
        if request.operation_id.len() > 128 || request.session_id.len() > 128 {
            return failed(AppRequestErrorCode::InvalidRequest);
        }
        let Ok(permit) = self.app_control().try_admit() else {
            return failed(AppRequestErrorCode::Busy);
        };
        // This arbitrates acceptance against decline/expiry, with owner and
        // session validation, before any payload is released to a client.
        if self
            .owned
            .take_app_host_interaction(&request.session_id, &request.operation_id, &owner)
            .is_err()
        {
            return failed(AppRequestErrorCode::NotFound);
        }
        let store = self.owned.durable_state_store.clone();
        let operation_id = request.operation_id.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.app_host_action(HostActionCommand::Accept {
                owner,
                operation_id,
                now_ms: crate::session::unix_epoch_ms(),
            })
        })
        .await;
        self.app_control()
            .end_validation_prompt(&request.operation_id);
        match result {
            Ok(Ok(Some(offer))) => LocalDaemonResponse::AppHostActionAccepted {
                operation_id: offer.operation_id,
                action: offer.action,
            },
            Ok(Err("NOT_FOUND")) => failed(AppRequestErrorCode::NotFound),
            _ => failed(AppRequestErrorCode::StorageUnavailable),
        }
    }
}

fn host_card_type(action: &AppHostAction) -> &'static str {
    match action {
        AppHostAction::ClipboardWrite { .. } => "app_clipboard_write",
        AppHostAction::OpenLink { .. } => "app_open_link",
    }
}

fn host_interaction(offer: &HostOffer, names: &AppRequestNames) -> RuntimeInteraction {
    let copy =
        |key: &str, values: &[(&str, &str)]| names.copy(host_card_type(&offer.action), key, values);
    let message = match &offer.action {
        // Quoting and escaping keep control/bidi/format characters visible and prevent
        // terminal escape injection while retaining the exact offered text.
        AppHostAction::ClipboardWrite { text } => {
            copy("message", &[("text", visible_text(text).as_str())])
        }
        AppHostAction::OpenLink { url } => {
            let parsed = url::Url::parse(url).expect("host broker validates URLs");
            let site = parsed.host_str().unwrap_or_default();
            if names_its_site(url, site) {
                copy("message", &[("url", url.as_str())])
            } else {
                copy("message_site", &[("url", url.as_str()), ("site", site)])
            }
        }
    };
    RuntimeInteraction::for_kernel_operation(
        format!("app_host_{}", offer.operation_id),
        format!("host_action:{}", offer.operation_id),
        copy("title", &[]),
        message,
        // Accept is the dedicated terminal path (`AcceptAppHostAction`): the payload goes to the
        // client that takes it, so a client's Accept button sends that request, not a reply.
        vec![
            RuntimeInteractionChoice::new(
                "accept_host_action",
                copy("accept", &[]),
                "accept_host_action",
                Some(crate::session::RuntimeInteractionChoiceStyle::Primary),
            ),
            RuntimeInteractionChoice::new("decline", copy("decline", &[]), "deny", None),
        ],
    )
    .with_installation_id(offer.installation.clone())
}

/// Whether the address itself plainly starts with the site it leads to. Letters that look like others,
/// a name before an `@` or another way to write a number do not; then the card says the real site too.
fn names_its_site(url: &str, site: &str) -> bool {
    let address = url.split_once("://").map_or(url, |(_, rest)| rest);
    address.get(..site.len()).is_some_and(|start| {
        start.eq_ignore_ascii_case(site)
            && address[site.len()..]
                .chars()
                .next()
                .is_none_or(|next| matches!(next, '/' | '?' | '#' | ':'))
    })
}

fn visible_text(text: &str) -> String {
    // escape_debug also renders invisible Unicode format characters as escapes.
    format!("\"{}\"", text.escape_debug())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_cards_say_who_asks_for_what_on_which_machine_without_ids_or_commands() {
        let names = AppRequestNames {
            app: "Mail".into(),
            machine: "Desk".into(),
        };
        let mut offer = HostOffer {
            operation_id: "op".into(),
            owner: "alice".into(),
            installation: "app_0123".into(),
            generation: 1,
            action: AppHostAction::OpenLink {
                url: "https://example.org/a?x=%20#y".into(),
            },
            expires_ms: 1,
        };
        let wire = serde_json::to_value(host_interaction(&offer, &names)).unwrap();
        assert_eq!(wire["kernel_operation_id"], "host_action:op");
        assert_eq!(wire["title"], "Mail wants to open a link");
        assert_eq!(wire["message"], "Mail on Desk asks for this. The link opens on the device where you press Open link.\n\nhttps://example.org/a?x=%20#y");
        let choices = wire["choices"].as_array().unwrap();
        assert_eq!(
            choices
                .iter()
                .map(|choice| (
                    choice["id"].as_str().unwrap(),
                    choice["label"].as_str().unwrap()
                ))
                .collect::<Vec<_>>(),
            [("accept_host_action", "Open link"), ("decline", "Decline")]
        );
        assert!(wire.get("default_on_timeout").is_none());
        offer.action = AppHostAction::ClipboardWrite {
            text: "\u{1b}]52;c;evil\n\u{202e}{app}".into(),
        };
        let prompt = host_interaction(&offer, &names);
        assert_eq!(prompt.title(), Some("Mail wants to copy text"));
        assert!(!prompt.message().contains('\u{1b}'));
        assert!(!prompt.message().contains('\u{202e}'));
        assert!(prompt.message().contains("\\n"));
        assert!(
            prompt.message().contains("{app}"),
            "the App's text stays as it is"
        );
        assert!(prompt.message().contains("Mail on Desk asks for this."));
    }

    #[test]
    fn a_link_that_hides_its_site_says_the_real_one() {
        let names = AppRequestNames {
            app: "Mail".into(),
            machine: "Desk".into(),
        };
        let message = |url: &str| {
            let offer = HostOffer {
                operation_id: "op".into(),
                owner: "alice".into(),
                installation: "app".into(),
                generation: 1,
                action: AppHostAction::OpenLink { url: url.into() },
                expires_ms: 1,
            };
            let card = host_interaction(&offer, &names);
            assert!(
                card.message().ends_with(&format!("\n\n{url}")),
                "the full address comes last, where it hides nothing"
            );
            card.message().to_owned()
        };
        for (url, site) in [
            ("https://bücher.example/path", "xn--bcher-kva.example"),
            (
                "https://bücher.example/?to=xn--bcher-kva.example",
                "xn--bcher-kva.example",
            ),
            ("https://example.org@other.example/", "other.example"),
            ("https://0x7f.1/", "127.0.0.1"),
        ] {
            assert!(
                message(url).contains(&format!("The address below leads to {site}.")),
                "{url}"
            );
        }
        for url in [
            "https://example.org",
            "https://example.org:8443/a",
            "https://Example.org/a",
            "http://example.org?x",
        ] {
            assert!(
                !message(url).contains("The address below leads to"),
                "{url}"
            );
        }
    }
}
