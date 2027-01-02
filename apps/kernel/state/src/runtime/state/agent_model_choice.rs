//! An agent always runs an explicit model and variant: the choice is made here, from the catalog
//! of the agent's account, the same way New Room preselects one. A model the person (or the
//! caller) names now must be one the account offers; a model the agent already runs stays; a
//! model the new account does not offer, or none at all, becomes that account's default; a
//! variant the model does not support becomes its default variant.

use std::collections::BTreeSet;

use crate::provider::{OpenCodeProviderCatalog, OpenCodeProviderInfo, OpenCodeProviderModel};

/// Effort names have a numeric order; provider-specific variants keep catalog order.
const EFFORT_ORDER: [&str; 8] = [
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];
const PREFERRED_VARIANT: &str = "high";

/// Where a requested model or variant comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Not chosen by the caller: a model the account does not offer becomes its default.
    Inherited,
    /// Already in use (an alias, a withdrawn model, a Room default): it stays even when the
    /// catalog does not list it.
    Kept,
    /// The caller asks for it now: a model must be offered, a variant is taken as named.
    Named,
}

#[derive(Clone, Copy)]
pub struct Requested<'a> {
    pub value: Option<&'a str>,
    pub source: Source,
}

#[derive(Debug, PartialEq, Eq)]
pub struct AgentModelChoice {
    pub model: String,
    pub effort: Option<String>,
    pub service_tier: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ModelRefusal {
    NoModelOffered,
    /// The caller named a model the account's catalog does not list.
    NotOffered {
        wanted: String,
        available: Vec<String>,
    },
    /// The caller named a speed/service tier that the resolved model does not offer.
    ServiceTierUnsupported {
        model: String,
        wanted: String,
        available: Vec<String>,
    },
}

struct Offered<'a> {
    id: String,
    provider_id: &'a str,
    provider_name: &'a str,
    model: &'a OpenCodeProviderModel,
}

#[cfg(any(test, feature = "test-support"))]
pub fn choose(
    catalog: &OpenCodeProviderCatalog,
    provider: &str,
    model: Requested<'_>,
    effort: Requested<'_>,
) -> Result<AgentModelChoice, ModelRefusal> {
    choose_with_service_tier(
        catalog,
        provider,
        model,
        effort,
        Requested {
            value: None,
            source: Source::Inherited,
        },
    )
}

pub fn choose_with_service_tier(
    catalog: &OpenCodeProviderCatalog,
    provider: &str,
    model: Requested<'_>,
    effort: Requested<'_>,
    service_tier: Requested<'_>,
) -> Result<AgentModelChoice, ModelRefusal> {
    let offered = offered_models(catalog, provider);
    // `default` asks for the account's own default model, whoever asks.
    let wanted = model
        .value
        .map(str::trim)
        .filter(|value| !value.is_empty() && (*value != "default" || model.source == Source::Kept));
    let matched = wanted.and_then(|wanted| resolve_name(&offered, provider, wanted));
    let entry = match (matched, wanted) {
        (Some(entry), _) => Some(entry),
        (None, Some(_)) if model.source == Source::Named && offered.is_empty() => {
            return Err(ModelRefusal::NoModelOffered);
        }
        (None, Some(wanted)) if model.source == Source::Named => {
            return Err(ModelRefusal::NotOffered {
                wanted: wanted.to_string(),
                available: offered.iter().map(|entry| entry.id.clone()).collect(),
            });
        }
        (None, Some(_)) if model.source != Source::Inherited => None,
        _ => Some(default_entry(catalog, &offered).ok_or(ModelRefusal::NoModelOffered)?),
    };
    let model_id = match (entry, wanted) {
        (Some(entry), _) => entry.id.clone(),
        (None, Some(wanted)) => wanted.to_string(),
        (None, None) => return Err(ModelRefusal::NoModelOffered),
    };
    let requested_effort = effort
        .value
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let effort = match (requested_effort, effort.source != Source::Inherited, entry) {
        (Some(value), true, _) => Some(value.to_string()),
        // A model the catalog does not list has no variants to check against.
        (value, _, None) => value.map(str::to_string),
        (value, _, Some(entry)) => {
            let variants = ordered_variants(entry.model);
            match value {
                Some(value) if variants.iter().any(|variant| variant == value) => {
                    Some(value.to_string())
                }
                _ => variants
                    .iter()
                    .find(|variant| variant.as_str() == PREFERRED_VARIANT)
                    .or_else(|| variants.first())
                    .cloned(),
            }
        }
    };
    let requested_service_tier = service_tier
        .value
        .map(str::trim)
        .filter(|value| !value.is_empty() && *value != "default");
    let service_tier = match requested_service_tier {
        None => None,
        // "standard" is always valid: it explicitly clears any provider profile default.
        Some("standard") => Some("standard".to_string()),
        Some(wanted_tier) => match entry {
            Some(entry) => {
                if entry
                    .model
                    .service_tiers
                    .iter()
                    .any(|tier| tier.id == wanted_tier)
                {
                    Some(wanted_tier.to_string())
                } else if service_tier.source == Source::Named {
                    return Err(ModelRefusal::ServiceTierUnsupported {
                        model: model_id,
                        wanted: wanted_tier.to_string(),
                        available: entry
                            .model
                            .service_tiers
                            .iter()
                            .map(|tier| tier.id.clone())
                            .collect(),
                    });
                } else {
                    None
                }
            }
            None if service_tier.source == Source::Named => {
                return Err(ModelRefusal::ServiceTierUnsupported {
                    model: model_id,
                    wanted: wanted_tier.to_string(),
                    available: Vec::new(),
                });
            }
            None if service_tier.source == Source::Kept => Some(wanted_tier.to_string()),
            None => None,
        },
    };
    Ok(AgentModelChoice {
        model: model_id,
        effort,
        service_tier,
    })
}

/// Maps every name the provider's tool accepts to the one catalog entry it stands for: the id, the
/// id behind a provider qualifier of the account's family (`claude/…`, `codex/…`), a
/// name the catalog lists as an alias (`sonnet`), and an OpenCode model id without its provider.
fn resolve_name<'a, 'b>(
    offered: &'b [Offered<'a>],
    provider: &str,
    wanted: &str,
) -> Option<&'b Offered<'a>> {
    let unqualified = unqualified_name(provider, wanted);
    let names = [Some(wanted), unqualified];
    let exact = |name: &str| offered.iter().find(|entry| entry.id == name);
    let alias = |name: &str| {
        offered
            .iter()
            .find(|entry| entry.model.aliases.iter().any(|alias| alias == name))
    };
    names
        .iter()
        .flatten()
        .find_map(|name| exact(name))
        .or_else(|| names.iter().flatten().find_map(|name| alias(name)))
        .or_else(|| {
            let bare = unqualified.unwrap_or(wanted);
            (!bare.contains('/'))
                .then(|| offered.iter().find(|entry| entry.model.id == bare))
                .flatten()
        })
}

/// The name behind a provider qualifier: any provider of the account's family (`claude`,
/// `claude-p`, `claude-headless`, `codex`). An OpenCode id keeps its provider, which is part of the
/// model identity.
fn unqualified_name<'a>(provider: &str, wanted: &'a str) -> Option<&'a str> {
    let (qualifier, rest) = wanted.split_once('/')?;
    let descriptor = crate::provider::provider_descriptor_for_launch_id(provider)?;
    (!descriptor.hosts_third_party_models
        && crate::provider::canonical_provider_family(qualifier) == Some(descriptor.id)
        && !rest.is_empty())
    .then_some(rest)
}

fn offered_models<'a>(catalog: &'a OpenCodeProviderCatalog, provider: &str) -> Vec<Offered<'a>> {
    let connected: BTreeSet<&str> = catalog.connected.iter().map(String::as_str).collect();
    let hosts_third_party = crate::provider::provider_descriptor_for_launch_id(provider)
        .is_some_and(|descriptor| descriptor.hosts_third_party_models);
    let mut offered: Vec<Offered<'a>> = catalog
        .all
        .iter()
        .filter(|info| connected.contains(info.id.as_str()) && belongs(info, provider))
        .flat_map(|info| {
            info.models
                .values()
                .filter(|model| model.status != "deprecated")
                .map(move |model| Offered {
                    // Providers hosting third-party models keep the vendor prefix as part of the model id.
                    id: if hosts_third_party {
                        format!("{}/{}", info.id, model.id)
                    } else {
                        model.id.clone()
                    },
                    provider_id: info.id.as_str(),
                    provider_name: info.name.as_str(),
                    model,
                })
        })
        .collect();
    offered.sort_by(|left, right| {
        let key = |entry: &Offered<'_>| {
            (
                entry.provider_name.to_lowercase(),
                entry.model.name.to_lowercase(),
            )
        };
        key(left).cmp(&key(right))
    });
    offered
}

fn belongs(info: &OpenCodeProviderInfo, provider: &str) -> bool {
    let Some(descriptor) = crate::provider::provider_descriptor_for_launch_id(provider) else {
        return false;
    };
    if descriptor.hosts_third_party_models {
        return crate::provider::provider_descriptor_for_launch_id(&info.id)
            .is_none_or(|other| other.id == descriptor.id);
    }
    let normalized = provider.trim().to_ascii_lowercase();
    let default_backend = descriptor.backends.first().map(|backend| backend.id);
    if normalized == descriptor.id
        || Some(normalized.as_str()) == default_backend
        || descriptor.retired_backends.contains(&normalized.as_str())
    {
        info.id == descriptor.id || Some(info.id.as_str()) == default_backend
    } else {
        info.id == normalized
    }
}

/// The default the catalog names for the first provider that lists it, else the first model.
fn default_entry<'a, 'b>(
    catalog: &OpenCodeProviderCatalog,
    offered: &'b [Offered<'a>],
) -> Option<&'b Offered<'a>> {
    let mut providers: Vec<&str> = Vec::new();
    for entry in offered {
        if !providers.contains(&entry.provider_id) {
            providers.push(entry.provider_id);
        }
    }
    catalog
        .all
        .iter()
        .filter(|info| providers.contains(&info.id.as_str()))
        .find_map(|info| {
            let default = catalog.default.get(&info.id)?;
            offered
                .iter()
                .find(|entry| entry.provider_id == info.id && entry.model.id == *default)
        })
        .or_else(|| offered.first())
}

fn ordered_variants(model: &OpenCodeProviderModel) -> Vec<String> {
    let mut variants: Vec<String> = model.variants.keys().cloned().collect();
    if variants
        .iter()
        .all(|variant| EFFORT_ORDER.contains(&variant.as_str()))
    {
        variants.sort_by_key(|variant| {
            EFFORT_ORDER
                .iter()
                .position(|known| known == variant)
                .unwrap_or(usize::MAX)
        });
    }
    variants
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn model(id: &str, variants: &[&str]) -> OpenCodeProviderModel {
        OpenCodeProviderModel {
            id: id.to_string(),
            name: id.to_string(),
            status: "active".to_string(),
            aliases: Vec::new(),
            limit: None,
            variants: variants
                .iter()
                .map(|variant| (variant.to_string(), serde_json::json!({})))
                .collect(),
            service_tiers: Vec::new(),
            default_service_tier: None,
        }
    }

    fn info(id: &str, models: &[(&str, &[&str])]) -> OpenCodeProviderInfo {
        OpenCodeProviderInfo {
            id: id.to_string(),
            name: id.to_string(),
            remote_machine_aliases: Vec::new(),
            models: models
                .iter()
                .map(|(model_id, variants)| (model_id.to_string(), model(model_id, variants)))
                .collect(),
        }
    }

    fn catalog() -> OpenCodeProviderCatalog {
        OpenCodeProviderCatalog {
            all: vec![
                info(
                    "codex",
                    &[
                        ("gpt-6-luna", &["low", "medium"]),
                        ("gpt-6.1-sol", &["low", "medium", "high", "xhigh"]),
                    ],
                ),
                info("claude-p", &[("claude-sonnet-5-5", &["low", "high"])]),
                info("opencode-go", &[("kimi", &[])]),
                info("opencode", &[("big-pickle", &[])]),
            ],
            default: BTreeMap::from([
                ("codex".to_string(), "gpt-6.1-sol".to_string()),
                ("opencode-go".to_string(), "kimi".to_string()),
            ]),
            connected: ["codex", "claude-p", "opencode-go", "opencode"]
                .map(str::to_string)
                .to_vec(),
        }
    }

    fn with_aliases(
        mut catalog: OpenCodeProviderCatalog,
        model: &str,
        aliases: &[&str],
    ) -> OpenCodeProviderCatalog {
        for provider in &mut catalog.all {
            if let Some(entry) = provider.models.get_mut(model) {
                entry.aliases = aliases.iter().map(|alias| alias.to_string()).collect();
            }
        }
        catalog
    }

    const NONE: Requested<'static> = Requested {
        value: None,
        source: Source::Inherited,
    };

    fn inherited(value: &str) -> Requested<'_> {
        Requested {
            value: Some(value),
            source: Source::Inherited,
        }
    }

    fn kept(value: &str) -> Requested<'_> {
        Requested {
            value: Some(value),
            source: Source::Kept,
        }
    }

    fn named(value: &str) -> Requested<'_> {
        Requested {
            value: Some(value),
            source: Source::Named,
        }
    }

    #[test]
    fn choose_cases() {
        {
            eprintln!("case: no_model_becomes_the_account_default_with_its_variant");
            let choice = choose(&catalog(), "codex", NONE, NONE).unwrap();
            assert_eq!(choice.model, "gpt-6.1-sol");
            assert_eq!(choice.effort.as_deref(), Some("high"));
        }
        {
            eprintln!("case: a_kept_model_and_a_named_variant_stay_even_when_unlisted");
            let choice = choose(&catalog(), "codex", kept("future"), named("ultra")).unwrap();
            assert_eq!(choice.model, "future");
            assert_eq!(choice.effort.as_deref(), Some("ultra"));
        }
        {
            eprintln!("case: a_named_model_the_account_lists_is_chosen");
            let choice = choose(&catalog(), "claude-p", named("claude-sonnet-5-5"), NONE).unwrap();
            assert_eq!(choice.model, "claude-sonnet-5-5");
        }
        {
            eprintln!("case: opencode_keeps_its_provider_prefix_and_picks_a_connected_default");
            let choice = choose(&catalog(), "opencode", NONE, NONE).unwrap();
            assert_eq!(choice.model, "opencode-go/kimi");
            assert_eq!(choice.effort, None);
        }
        {
            eprintln!("case: claude_models_are_bare_ids");
            let choice = choose(&catalog(), "claude-p", NONE, NONE).unwrap();
            assert_eq!(choice.model, "claude-sonnet-5-5");
            assert_eq!(choice.effort.as_deref(), Some("high"));
        }
        {
            eprintln!("case: a_catalog_without_models_is_an_error");
            assert_eq!(
                choose(&catalog(), "claude-headless", NONE, NONE),
                Err(ModelRefusal::NoModelOffered)
            );
        }
    }

    #[test]
    fn choose_more_cases() {
        {
            eprintln!("case: a_model_the_account_offers_is_kept_with_a_supported_variant");
            let choice = choose(
                &catalog(),
                "codex",
                inherited("gpt-6-luna"),
                inherited("medium"),
            )
            .unwrap();
            assert_eq!(choice.model, "gpt-6-luna");
            assert_eq!(choice.effort.as_deref(), Some("medium"));
        }
        {
            eprintln!("case: an_unsupported_variant_becomes_high_else_the_first_variant");
            let choice = choose(
                &catalog(),
                "codex",
                inherited("gpt-6-luna"),
                inherited("xhigh"),
            )
            .unwrap();
            assert_eq!(choice.effort.as_deref(), Some("low"));
        }
        {
            eprintln!("case: a_model_the_new_account_does_not_offer_becomes_its_default");
            let choice = choose(
                &catalog(),
                "codex",
                inherited("claude-sonnet-5-5"),
                inherited("low"),
            )
            .unwrap();
            assert_eq!(choice.model, "gpt-6.1-sol");
            assert_eq!(choice.effort.as_deref(), Some("low"));
        }
        {
            eprintln!(
                "case: a_named_model_the_account_does_not_list_is_refused_with_the_offered_ones"
            );
            assert_eq!(
                choose(&catalog(), "claude-p", named("haiku-5-5"), NONE),
                Err(ModelRefusal::NotOffered {
                    wanted: "haiku-5-5".to_string(),
                    available: vec!["claude-sonnet-5-5".to_string()],
                })
            );
        }
    }

    #[test]
    fn every_name_form_the_provider_accepts_resolves_to_the_catalog_id() {
        let catalog = with_aliases(catalog(), "claude-sonnet-5-5", &["sonnet"]);
        for wanted in [
            "claude-sonnet-5-5",
            "sonnet",
            "claude/claude-sonnet-5-5",
            "claude-p/claude-sonnet-5-5",
            "claude-headless/claude-sonnet-5-5",
            "claude/sonnet",
            " sonnet ",
        ] {
            for provider in ["claude", "claude-p"] {
                let choice = choose(&catalog, provider, named(wanted), NONE)
                    .unwrap_or_else(|_| panic!("{provider} {wanted}"));
                assert_eq!(choice.model, "claude-sonnet-5-5", "{provider} {wanted}");
            }
        }
        let catalog = with_aliases(catalog, "gpt-6-luna", &["picker-luna"]);
        for wanted in [
            "gpt-6-luna",
            "codex/gpt-6-luna",
            "picker-luna",
            "codex/picker-luna",
        ] {
            let choice = choose(&catalog, "codex", named(wanted), NONE).unwrap();
            assert_eq!(choice.model, "gpt-6-luna", "{wanted}");
        }
        let choice = choose(&catalog, "opencode", named("opencode-go/kimi"), NONE).unwrap();
        assert_eq!(choice.model, "opencode-go/kimi");
        let choice = choose(&catalog, "opencode", named("kimi"), NONE).unwrap();
        assert_eq!(choice.model, "opencode-go/kimi");
    }

    #[test]
    fn a_qualifier_of_another_provider_or_an_unknown_alias_is_still_refused() {
        let catalog = with_aliases(catalog(), "claude-sonnet-5-5", &["sonnet"]);
        for (provider, wanted) in [
            ("claude", "codex/claude-sonnet-5-5"),
            ("claude", "claude/opus"),
            ("claude", "gpt-6-luna"),
            ("codex", "claude/gpt-6-luna"),
            ("claude", "sonnet/"),
        ] {
            let Err(ModelRefusal::NotOffered {
                wanted: refused, ..
            }) = choose(&catalog, provider, named(wanted), NONE)
            else {
                panic!("{provider} {wanted} should be refused");
            };
            assert_eq!(refused, wanted);
        }
    }

    #[test]
    fn a_kept_alias_is_stored_as_the_id_it_stands_for() {
        let catalog = with_aliases(catalog(), "claude-sonnet-5-5", &["sonnet"]);
        let choice = choose(&catalog, "claude", kept("sonnet"), NONE).unwrap();
        assert_eq!(choice.model, "claude-sonnet-5-5");
    }

    #[test]
    fn service_tier_rejects_unsupported_named_tiers_and_filters_inherited_tiers() {
        let mut catalog = catalog();
        if let Some(codex) = catalog.all.iter_mut().find(|p| p.id == "codex") {
            if let Some(sol) = codex.models.get_mut("gpt-6.1-sol") {
                sol.service_tiers = vec![crate::provider::ProviderModelServiceTier {
                    id: "priority".into(),
                    name: "Fast".into(),
                    description: "Fast".into(),
                }];
            }
        }
        // Named unsupported tier on Claude is rejected
        let err = choose_with_service_tier(
            &catalog,
            "claude-p",
            named("claude-sonnet-5-5"),
            NONE,
            named("ultrafast"),
        )
        .unwrap_err();
        assert_eq!(
            err,
            ModelRefusal::ServiceTierUnsupported {
                model: "claude-sonnet-5-5".into(),
                wanted: "ultrafast".into(),
                available: vec![],
            }
        );

        // Named supported tier on Codex is accepted
        let ok = choose_with_service_tier(
            &catalog,
            "codex",
            named("gpt-6.1-sol"),
            NONE,
            named("priority"),
        )
        .unwrap();
        assert_eq!(ok.service_tier.as_deref(), Some("priority"));

        // Explicit "standard" is accepted on any model
        let std_ok = choose_with_service_tier(
            &catalog,
            "claude-p",
            named("claude-sonnet-5-5"),
            NONE,
            named("standard"),
        )
        .unwrap();
        assert_eq!(std_ok.service_tier.as_deref(), Some("standard"));

        // Inherited tier is dropped when the resolved model does not offer it, kept when it does
        let dropped = choose_with_service_tier(
            &catalog,
            "codex",
            named("gpt-6-luna"),
            NONE,
            Requested {
                value: Some("priority"),
                source: Source::Inherited,
            },
        )
        .unwrap();
        assert_eq!(dropped.service_tier, None);

        let kept_inherited = choose_with_service_tier(
            &catalog,
            "codex",
            named("gpt-6.1-sol"),
            NONE,
            Requested {
                value: Some("priority"),
                source: Source::Inherited,
            },
        )
        .unwrap();
        assert_eq!(kept_inherited.service_tier.as_deref(), Some("priority"));
    }

    #[test]
    fn every_registered_provider_resolves_its_own_catalog_models_via_descriptor() {
        for descriptor in &crate::provider::PROVIDERS {
            let model_id = format!("{}-model", descriptor.id);
            let mut models = BTreeMap::new();
            models.insert(
                model_id.clone(),
                OpenCodeProviderModel {
                    id: model_id.clone(),
                    name: model_id.clone(),
                    status: "active".into(),
                    limit: None,
                    variants: BTreeMap::new(),
                    aliases: vec![],
                    service_tiers: vec![],
                    default_service_tier: None,
                },
            );
            let catalog = OpenCodeProviderCatalog {
                all: vec![OpenCodeProviderInfo {
                    id: descriptor.id.into(),
                    name: descriptor.display_name.into(),
                    remote_machine_aliases: vec![],
                    models,
                }],
                default: BTreeMap::new(),
                connected: vec![descriptor.id.into()],
            };
            let choice = choose(&catalog, descriptor.id, NONE, NONE).unwrap();
            let expected = if descriptor.hosts_third_party_models {
                format!("{}/{model_id}", descriptor.id)
            } else {
                model_id.clone()
            };
            assert_eq!(choice.model, expected);
            if !descriptor.hosts_third_party_models {
                let qualified = format!("{}/{model_id}", descriptor.id);
                let resolved = choose(&catalog, descriptor.id, named(&qualified), NONE).unwrap();
                assert_eq!(resolved.model, model_id);
            }
        }
    }

    #[test]
    fn mixed_case_provider_and_backend_ids_match_catalog_entries() {
        let mut codex_models = BTreeMap::new();
        codex_models.insert(
            "gpt-5.4".into(),
            OpenCodeProviderModel {
                id: "gpt-5.4".into(),
                name: "gpt-5.4".into(),
                status: "active".into(),
                limit: None,
                variants: BTreeMap::new(),
                aliases: vec![],
                service_tiers: vec![],
                default_service_tier: None,
            },
        );
        let mut claude_models = BTreeMap::new();
        claude_models.insert(
            "claude-sonnet-4".into(),
            OpenCodeProviderModel {
                id: "claude-sonnet-4".into(),
                name: "Claude Sonnet 4".into(),
                status: "active".into(),
                limit: None,
                variants: BTreeMap::new(),
                aliases: vec![],
                service_tiers: vec![],
                default_service_tier: None,
            },
        );
        let catalog = OpenCodeProviderCatalog {
            all: vec![
                OpenCodeProviderInfo {
                    id: "codex".into(),
                    name: "Codex".into(),
                    remote_machine_aliases: vec![],
                    models: codex_models,
                },
                OpenCodeProviderInfo {
                    id: "claude".into(),
                    name: "Claude".into(),
                    remote_machine_aliases: vec![],
                    models: claude_models.clone(),
                },
                OpenCodeProviderInfo {
                    id: "claude-headless".into(),
                    name: "Claude interactive".into(),
                    remote_machine_aliases: vec![],
                    models: claude_models,
                },
            ],
            default: BTreeMap::new(),
            connected: vec!["codex".into(), "claude".into(), "claude-headless".into()],
        };

        assert_eq!(
            choose(&catalog, "Codex", NONE, NONE).unwrap().model,
            "gpt-5.4"
        );
        assert_eq!(
            choose(&catalog, "Claude", NONE, NONE).unwrap().model,
            "claude-sonnet-4"
        );
        assert_eq!(
            choose(&catalog, "CLAUDE-HEADLESS", NONE, NONE)
                .unwrap()
                .model,
            "claude-sonnet-4"
        );
    }
}
