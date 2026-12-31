//! MP-08 / MP-09 / MP-10 / MP-11 / Row 1064: declared destinations for a Vault entry.
//! One ordinary secret may declare multiple bound uses (each bound to its own destination),
//! so a key is saved once and rotated in one place. Payment cards, TOTP seeds and WebAuthn
//! keys remain single-use.
use serde::{Deserialize, Serialize};

use crate::error::DaemonError;

/// Maximum declared uses on one Vault entry (primary `target` plus `extra_targets`).
pub const MAX_VAULT_USES: usize = 16;

pub fn default_http_header_name() -> String {
    "Authorization".into()
}

pub fn default_http_header_value() -> String {
    "Bearer ${secret}".into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultUseBinding {
    pub target: VaultUseTarget,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_targets: Vec<VaultUseTarget>,
    #[serde(default)]
    pub value_kind: VaultValueKind,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultValueKind {
    #[default]
    Secret,
    PaymentCard,
    /// Row 2989: a site username + password stored together encrypted in the Vault.
    /// Single-use, browser-only, bound to one exact site origin.
    SiteLogin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VaultUseTarget {
    Site {
        origin: String,
    },
    /// Send the secret in one HTTP header to one exact origin (defaults to `Authorization: Bearer ${secret}`).
    HttpHeader {
        origin: String,
        #[serde(default = "default_http_header_name")]
        name: String,
        #[serde(default = "default_http_header_value")]
        value: String,
    },
    CommandEnvironment {
        name: String,
        origin: String,
    },
    CommandStdin {
        origin: String,
    },
    Wifi {
        ssid: String,
    },
    File {
        path: String,
    },
    Totp {
        origin: String,
    },
    WebAuthn {
        origin: String,
        rp_id: String,
    },
    /// A saved payment card: usable at any observed site, each payment approved by the owner.
    AnySite,
    /// A machine's sudo password: usable only for privileged commands on that kernel.
    MachineLogin {
        kernel_id: String,
    },
}

fn invalid() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "vault_use_binding",
        message: "Vault entries need exact uses: a secure origin, HTTP header with origin, environment name and origin, stdin origin, absolute file path, Wi-Fi name or machine kernel id".into(),
    }
}

/// Shared canonicalization for creation and the observed destination at use.
pub fn vault_origin(raw: &str) -> Result<String, DaemonError> {
    let url = url::Url::parse(raw.trim()).map_err(|_| invalid())?;
    let host = url.host_str().ok_or_else(invalid)?;
    let loopback = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    Ok(url.origin().ascii_serialization())
}

pub fn valid_http_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub fn valid_http_header_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.contains("${secret}")
        && !value.bytes().any(|b| b < 0x20 || b == 0x7f)
}

impl VaultUseTarget {
    pub fn site(url: &str) -> Result<Self, DaemonError> {
        Ok(Self::Site {
            origin: vault_origin(url)?,
        })
    }

    pub fn is_single_use_only(&self) -> bool {
        matches!(
            self,
            Self::AnySite | Self::Totp { .. } | Self::WebAuthn { .. }
        )
    }

    /// The use in the words of the Vault window and its Activity.
    pub fn summary(&self) -> String {
        match self {
            Self::Site { origin } | Self::Totp { origin } | Self::WebAuthn { origin, .. } => {
                origin.clone()
            }
            Self::HttpHeader { origin, name, .. } => format!("{name} header for {origin}"),
            Self::CommandEnvironment { name, origin } => format!("{name} for {origin}"),
            Self::CommandStdin { origin } => format!("stdin for {origin}"),
            Self::Wifi { ssid } => format!("Wi-Fi {ssid}"),
            Self::File { path } => path.clone(),
            Self::AnySite => "any site".into(),
            Self::MachineLogin { kernel_id } => format!("machine {kernel_id}"),
        }
    }

    /// Checks one exact use. Any site is never a requested or agent-declared use: only the
    /// owner's payment card binding names it (`VaultUseBinding::validate`).
    pub fn validate(&self) -> Result<(), DaemonError> {
        let origin = match self {
            Self::AnySite => return Err(invalid()),
            Self::Site { origin } | Self::CommandStdin { origin } | Self::Totp { origin } => origin,
            Self::HttpHeader {
                origin,
                name,
                value,
            } => {
                if !valid_http_header_name(name) || !valid_http_header_value(value) {
                    return Err(invalid());
                }
                origin
            }
            Self::CommandEnvironment { name, origin } => {
                let mut chars = name.chars();
                if name.len() > 128
                    || !chars
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                    || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    return Err(invalid());
                }
                origin
            }
            Self::Wifi { ssid } => {
                return if ssid.is_empty() || ssid.len() > 32 || ssid.contains('\0') {
                    Err(invalid())
                } else {
                    Ok(())
                };
            }
            Self::File { path } => {
                let file = std::path::Path::new(path);
                // The file tool resolves symlinks and its workspace boundary first.
                return if file.is_absolute()
                    && !path.contains('\0')
                    && file.components().all(|c| {
                        matches!(
                            c,
                            std::path::Component::RootDir | std::path::Component::Normal(_)
                        )
                    })
                    && file.components().count() > 1
                    && !path.contains("//")
                    && !path.ends_with('/')
                    && !path.split('/').any(|part| part == "." || part == "..")
                {
                    Ok(())
                } else {
                    Err(invalid())
                };
            }
            Self::WebAuthn { origin, rp_id } => {
                let url = url::Url::parse(origin).map_err(|_| invalid())?;
                let host = url.host_str().ok_or_else(invalid)?;
                if rp_id.is_empty()
                    || rp_id.starts_with('.')
                    || rp_id.ends_with('.')
                    || !rp_id.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-'
                    })
                    || !(host == rp_id || host.ends_with(&format!(".{rp_id}")))
                {
                    return Err(invalid());
                }
                origin
            }
            Self::MachineLogin { kernel_id } => {
                return if !kernel_id.is_empty()
                    && kernel_id.len() <= 128
                    && kernel_id.trim() == kernel_id
                    && !kernel_id.starts_with(['.', '-'])
                    && kernel_id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                {
                    Ok(())
                } else {
                    Err(invalid())
                };
            }
        };
        if vault_origin(origin)? != *origin {
            return Err(invalid());
        }
        Ok(())
    }
}

impl VaultUseBinding {
    pub fn single(target: VaultUseTarget) -> Self {
        Self {
            target,
            extra_targets: Vec::new(),
            value_kind: VaultValueKind::Secret,
        }
    }

    pub fn all_targets(&self) -> impl Iterator<Item = &VaultUseTarget> {
        std::iter::once(&self.target).chain(self.extra_targets.iter())
    }

    pub fn summary(&self) -> String {
        self.all_targets()
            .map(VaultUseTarget::summary)
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// A payment card is saved for any site (single use); TOTP/WebAuthn are single use;
    /// every other secret may declare up to `MAX_VAULT_USES` distinct bound destinations.
    pub fn validate(&self) -> Result<(), DaemonError> {
        match (&self.target, self.value_kind) {
            (VaultUseTarget::AnySite, VaultValueKind::PaymentCard) => {
                if !self.extra_targets.is_empty() {
                    return Err(DaemonError::LocalTransport {
                        operation: "vault_use_binding",
                        message: "payment cards cannot list additional uses".into(),
                    });
                }
                return Ok(());
            }
            (_, VaultValueKind::PaymentCard) => {
                if !self.extra_targets.is_empty() {
                    return Err(DaemonError::LocalTransport {
                        operation: "vault_use_binding",
                        message: "payment cards cannot list additional uses".into(),
                    });
                }
                return self.target.validate();
            }
            (VaultUseTarget::Site { .. }, VaultValueKind::SiteLogin) => {
                if !self.extra_targets.is_empty() {
                    return Err(DaemonError::LocalTransport {
                        operation: "vault_use_binding",
                        message: "site logins belong to one site and cannot list additional uses"
                            .into(),
                    });
                }
                return self.target.validate();
            }
            (_, VaultValueKind::SiteLogin) => {
                return Err(DaemonError::LocalTransport {
                    operation: "vault_use_binding",
                    message: "site logins can only be bound to a site".into(),
                });
            }
            (VaultUseTarget::AnySite, VaultValueKind::Secret) => return Err(invalid()),
            (target, VaultValueKind::Secret) => target.validate()?,
        }
        if self.extra_targets.is_empty() {
            return Ok(());
        }
        if self.target.is_single_use_only() {
            return Err(DaemonError::LocalTransport {
                operation: "vault_use_binding",
                message: "2FA seeds, passkeys and payment cards keep a single use".into(),
            });
        }
        if 1 + self.extra_targets.len() > MAX_VAULT_USES {
            return Err(DaemonError::LocalTransport {
                operation: "vault_use_binding",
                message: format!("a Vault entry may list at most {MAX_VAULT_USES} uses"),
            });
        }
        let mut seen: Vec<&VaultUseTarget> = vec![&self.target];
        let mut http_origins: Vec<&str> = Vec::new();
        if let VaultUseTarget::HttpHeader { origin, .. } = &self.target {
            http_origins.push(origin.as_str());
        }
        for extra in &self.extra_targets {
            if extra.is_single_use_only() {
                return Err(DaemonError::LocalTransport {
                    operation: "vault_use_binding",
                    message: "2FA seeds, passkeys and payment cards cannot be added as extra uses"
                        .into(),
                });
            }
            extra.validate()?;
            if seen.contains(&extra) {
                return Err(DaemonError::LocalTransport {
                    operation: "vault_use_binding",
                    message: "duplicate use destination in Vault entry".into(),
                });
            }
            if let VaultUseTarget::HttpHeader { origin, .. } = extra {
                if http_origins.contains(&origin.as_str()) {
                    return Err(DaemonError::LocalTransport {
                        operation: "vault_use_binding",
                        message: format!(
                            "this Vault entry already has an HTTP header use for {origin}"
                        ),
                    });
                }
                http_origins.push(origin.as_str());
            }
            seen.push(extra);
        }
        Ok(())
    }

    pub fn require(&self, target: &VaultUseTarget) -> Result<(), DaemonError> {
        self.validate()?;
        target.validate()?;
        let allowed = match (&self.target, self.value_kind) {
            (VaultUseTarget::AnySite, VaultValueKind::PaymentCard) => {
                matches!(target, VaultUseTarget::Site { .. })
            }
            _ => self.all_targets().any(|bound| bound == target),
        };
        if !allowed {
            return Err(DaemonError::LocalTransport {
                operation: "vault_use_binding",
                message: format!(
                    "this Vault entry was created for a different use (bound to {}, requested {}); add this use with `vault uses add` via chariox.room.run_command (see chariox.commands.docs) or create a separate entry for this destination",
                    self.target.summary(),
                    target.summary(),
                ),
            });
        }
        Ok(())
    }

    /// Returns `(updated_binding, added)` — idempotent when `target` is already declared.
    pub fn with_added_target(&self, target: VaultUseTarget) -> Result<(Self, bool), DaemonError> {
        self.validate()?;
        if target.is_single_use_only() {
            return Err(DaemonError::LocalTransport {
                operation: "vault_use_binding",
                message: "2FA seeds, passkeys and payment cards cannot be added as extra uses"
                    .into(),
            });
        }
        target.validate()?;
        if self.all_targets().any(|existing| existing == &target) {
            return Ok((self.clone(), false));
        }
        let mut next = self.clone();
        next.extra_targets.push(target);
        next.validate()?;
        Ok((next, true))
    }

    /// Removes one declared use from a multi-use entry. Refuses removing the last remaining use.
    pub fn with_removed_target(&self, target: &VaultUseTarget) -> Result<Self, DaemonError> {
        self.validate()?;
        target.validate()?;
        if self.extra_targets.is_empty() {
            return Err(DaemonError::LocalTransport {
                operation: "vault_use_binding",
                message: "a Vault entry must keep at least one use; delete the entry instead"
                    .into(),
            });
        }
        let mut next = self.clone();
        if next.target == *target {
            next.target = next.extra_targets.remove(0);
        } else if let Some(index) = next
            .extra_targets
            .iter()
            .position(|existing| existing == target)
        {
            next.extra_targets.remove(index);
        } else {
            return Err(DaemonError::LocalTransport {
                operation: "vault_use_binding",
                message: "this Vault entry does not list that use".into(),
            });
        }
        next.validate()?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_binding_cannot_change_origin_channel_name_or_path() {
        let targets = [
            VaultUseTarget::site("https://example.com/signup").unwrap(),
            VaultUseTarget::site("https://example.com:444").unwrap(),
            VaultUseTarget::site("https://sub.example.com").unwrap(),
            VaultUseTarget::HttpHeader {
                origin: "https://example.com".into(),
                name: default_http_header_name(),
                value: default_http_header_value(),
            },
            VaultUseTarget::HttpHeader {
                origin: "https://api.example.com".into(),
                name: "X-API-Key".into(),
                value: "${secret}".into(),
            },
            VaultUseTarget::CommandEnvironment {
                name: "API_KEY".into(),
                origin: "https://example.com".into(),
            },
            VaultUseTarget::CommandEnvironment {
                name: "OTHER_KEY".into(),
                origin: "https://example.com".into(),
            },
            VaultUseTarget::CommandStdin {
                origin: "https://example.com".into(),
            },
            VaultUseTarget::File {
                path: "/work/.env".into(),
            },
            VaultUseTarget::File {
                path: "/work/other/.env".into(),
            },
            VaultUseTarget::Totp {
                origin: "https://example.com".into(),
            },
            VaultUseTarget::WebAuthn {
                origin: "https://example.com".into(),
                rp_id: "example.com".into(),
            },
            VaultUseTarget::MachineLogin {
                kernel_id: "kernel-a".into(),
            },
            VaultUseTarget::MachineLogin {
                kernel_id: "kernel-b".into(),
            },
        ];
        for (i, target) in targets.iter().enumerate() {
            let binding = VaultUseBinding::single(target.clone());
            for (j, requested) in targets.iter().enumerate() {
                assert_eq!(binding.require(requested).is_ok(), i == j);
            }
        }
    }

    #[test]
    fn multi_use_binding_authorizes_each_declared_destination_and_rejects_others() {
        let site = VaultUseTarget::site("https://console.twilio.com").unwrap();
        let env = VaultUseTarget::CommandEnvironment {
            name: "TWILIO_AUTH_TOKEN".into(),
            origin: "https://api.twilio.com".into(),
        };
        let header = VaultUseTarget::HttpHeader {
            origin: "https://api.twilio.com".into(),
            name: default_http_header_name(),
            value: default_http_header_value(),
        };
        let (binding, added_env) = VaultUseBinding::single(site.clone())
            .with_added_target(env.clone())
            .unwrap();
        assert!(added_env);
        let (binding, added_again) = binding.with_added_target(env.clone()).unwrap();
        assert!(!added_again);
        let (binding, added_hdr) = binding.with_added_target(header.clone()).unwrap();
        assert!(added_hdr);
        assert!(binding.require(&site).is_ok());
        assert!(binding.require(&env).is_ok());
        assert!(binding.require(&header).is_ok());
        assert!(binding
            .require(&VaultUseTarget::site("https://api.twilio.com").unwrap())
            .is_err());
        assert!(binding
            .require(&VaultUseTarget::CommandEnvironment {
                name: "OTHER_TOKEN".into(),
                origin: "https://api.twilio.com".into(),
            })
            .is_err());
        // Duplicate HTTP header on same origin is refused even with a different header name.
        assert!(binding
            .with_added_target(VaultUseTarget::HttpHeader {
                origin: "https://api.twilio.com".into(),
                name: "X-API-Key".into(),
                value: "${secret}".into(),
            })
            .is_err());
        // Removing primary promotes the first extra target; removing the last remaining use is refused.
        let after_site = binding.with_removed_target(&site).unwrap();
        assert_eq!(after_site.target, env);
        assert_eq!(after_site.extra_targets, vec![header.clone()]);
        let after_hdr = after_site.with_removed_target(&header).unwrap();
        assert!(after_hdr.extra_targets.is_empty());
        assert!(after_hdr.with_removed_target(&env).is_err());
    }

    #[test]
    fn protected_kinds_reject_extra_targets() {
        let env = VaultUseTarget::CommandEnvironment {
            name: "KEY".into(),
            origin: "https://example.com".into(),
        };
        let card = VaultUseBinding {
            target: VaultUseTarget::AnySite,
            extra_targets: vec![env.clone()],
            value_kind: VaultValueKind::PaymentCard,
        };
        assert!(card.validate().is_err());
        let totp = VaultUseBinding {
            target: VaultUseTarget::Totp {
                origin: "https://example.com".into(),
            },
            extra_targets: vec![env.clone()],
            value_kind: VaultValueKind::Secret,
        };
        assert!(totp.validate().is_err());
        let webauthn = VaultUseBinding {
            target: VaultUseTarget::WebAuthn {
                origin: "https://example.com".into(),
                rp_id: "example.com".into(),
            },
            extra_targets: vec![env],
            value_kind: VaultValueKind::Secret,
        };
        assert!(webauthn.validate().is_err());
    }

    #[test]
    fn a_payment_card_binding_takes_any_site_and_nothing_else() {
        let card = VaultUseBinding {
            target: VaultUseTarget::AnySite,
            extra_targets: Vec::new(),
            value_kind: VaultValueKind::PaymentCard,
        };
        assert!(card.validate().is_ok());
        for site in ["https://shop.example", "https://other.example:8443"] {
            assert!(card.require(&VaultUseTarget::site(site).unwrap()).is_ok());
        }
        for other in [
            VaultUseTarget::AnySite,
            VaultUseTarget::CommandStdin {
                origin: "https://shop.example".into(),
            },
            VaultUseTarget::Totp {
                origin: "https://shop.example".into(),
            },
            VaultUseTarget::File {
                path: "/work/card".into(),
            },
            VaultUseTarget::MachineLogin {
                kernel_id: "kernel-1".into(),
            },
        ] {
            assert!(card.require(&other).is_err());
        }
        assert!(VaultUseTarget::AnySite.validate().is_err());
        assert!(VaultUseBinding {
            target: VaultUseTarget::AnySite,
            extra_targets: Vec::new(),
            value_kind: VaultValueKind::Secret,
        }
        .validate()
        .is_err());
        assert_eq!(
            serde_json::to_value(&card).unwrap(),
            serde_json::json!({"target": {"kind": "any_site"}, "value_kind": "payment_card"})
        );
    }

    #[test]
    fn ambiguous_bindings_are_rejected() {
        for url in [
            "http://example.com",
            "https://u:p@example.com",
            "ftp://example.com",
            "not a url",
        ] {
            assert!(VaultUseTarget::site(url).is_err());
        }
        for path in [
            "relative",
            "/",
            "/work/../other",
            "/work//key",
            "/work/key/",
        ] {
            assert!(VaultUseTarget::File { path: path.into() }
                .validate()
                .is_err());
        }
        assert!(VaultUseTarget::CommandEnvironment {
            name: "BAD=NAME".into(),
            origin: "https://example.com".into()
        }
        .validate()
        .is_err());
        assert!(VaultUseTarget::Totp {
            origin: "https://example.com/path".into()
        }
        .validate()
        .is_err());
        // Invalid HTTP header names/values (missing ${secret} or CRLF injection).
        for bad in [
            VaultUseTarget::HttpHeader {
                origin: "https://api.example.com".into(),
                name: "Bad:Header".into(),
                value: "Bearer ${secret}".into(),
            },
            VaultUseTarget::HttpHeader {
                origin: "https://api.example.com".into(),
                name: "Authorization".into(),
                value: "Bearer static-no-placeholder".into(),
            },
            VaultUseTarget::HttpHeader {
                origin: "https://api.example.com".into(),
                name: "Authorization".into(),
                value: "Bearer ${secret}\r\nX-Injected: 1".into(),
            },
        ] {
            assert!(bad.validate().is_err());
        }
        let too_long = "k".repeat(129);
        for bad_kernel in [
            "",
            " kernel-1",
            "kernel-1 ",
            ".kernel-1",
            "-kernel-1",
            "kernel/1",
            "kernel:1",
            "kernel 1",
            too_long.as_str(),
        ] {
            assert!(
                VaultUseTarget::MachineLogin {
                    kernel_id: bad_kernel.into()
                }
                .validate()
                .is_err(),
                "{bad_kernel:?}"
            );
        }
        let max_len = "k".repeat(128);
        for good_kernel in ["kernel-1", "Kernel_A.1-b", max_len.as_str()] {
            let target = VaultUseTarget::MachineLogin {
                kernel_id: good_kernel.into(),
            };
            assert!(target.validate().is_ok(), "{good_kernel:?}");
            assert_eq!(target.summary(), format!("machine {good_kernel}"));
        }
        let machine = VaultUseBinding {
            target: VaultUseTarget::MachineLogin {
                kernel_id: "kernel-1".into(),
            },
            value_kind: VaultValueKind::Secret,
            extra_targets: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&machine).unwrap(),
            serde_json::json!({"target": {"kind": "machine_login", "kernel_id": "kernel-1"}, "value_kind": "secret"})
        );
    }

    #[test]
    fn refusal_names_bound_and_requested_destinations() {
        let cases = [
            (
                VaultUseTarget::site("https://github.com").unwrap(),
                VaultUseTarget::site("https://api.github.com").unwrap(),
                "https://github.com",
                "https://api.github.com",
            ),
            (
                VaultUseTarget::CommandEnvironment {
                    name: "GH_TOKEN".into(),
                    origin: "https://github.com".into(),
                },
                VaultUseTarget::CommandEnvironment {
                    name: "GH_TOKEN".into(),
                    origin: "https://api.github.com".into(),
                },
                "GH_TOKEN for https://github.com",
                "GH_TOKEN for https://api.github.com",
            ),
            (
                VaultUseTarget::CommandStdin {
                    origin: "https://github.com".into(),
                },
                VaultUseTarget::CommandStdin {
                    origin: "https://api.github.com".into(),
                },
                "stdin for https://github.com",
                "stdin for https://api.github.com",
            ),
            (
                VaultUseTarget::File {
                    path: "/work/.env".into(),
                },
                VaultUseTarget::File {
                    path: "/work/other.env".into(),
                },
                "/work/.env",
                "/work/other.env",
            ),
        ];
        for (bound, requested, expected_bound, expected_requested) in cases {
            let binding = VaultUseBinding {
                target: bound,
                value_kind: VaultValueKind::Secret,
                extra_targets: Vec::new(),
            };
            let error = binding.require(&requested).unwrap_err().to_string();
            assert!(
                error.contains(&format!("bound to {expected_bound}"))
                    && error.contains(&format!("requested {expected_requested}")),
                "refusal did not name bound and requested destinations: {error}"
            );
        }
    }
}
