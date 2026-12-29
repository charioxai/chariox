// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A fixed entry filter. Only the comparison data comes from workflow source.
use super::*;
use serde::de::IntoDeserializer;

pub const PROFILE: &str = "gate_v1;when=1";

pub fn is_module(digest: &str) -> bool {
    digest == sha256(PROFILE.as_bytes())
}

pub fn definition(config: JsonObject) -> Result<Definition, Failure> {
    Condition::parse(&config)?;
    let config_sha256 = sha256(&canonical_json(
        &Value::Object(config.clone()),
        CONFIG_BYTES,
    )?);
    Ok(Definition {
        abi: ABI.into(),
        module_sha256: sha256(PROFILE.as_bytes()),
        config,
        config_sha256,
    })
}

struct Condition<'a> {
    kind: Option<TriggerKind>,
    data: Option<&'a JsonObject>,
}

impl<'a> Condition<'a> {
    fn parse(config: &'a JsonObject) -> Result<Self, Failure> {
        let invalid = Failure::GateInvalidInput;
        let fields = config
            .get("when")
            .and_then(Value::as_object)
            .ok_or(invalid)?;
        if config.len() != 1
            || fields.is_empty()
            || fields.keys().any(|k| k != "kind" && k != "data")
        {
            return Err(invalid);
        }
        let kind = fields
            .get("kind")
            .map(|kind| {
                TriggerKind::deserialize(kind.as_str().ok_or(invalid)?.into_deserializer())
                    .map_err(|_: serde::de::value::Error| invalid)
            })
            .transpose()?;
        let data = fields
            .get("data")
            .map(|data| data.as_object().filter(|o| !o.is_empty()).ok_or(invalid))
            .transpose()?;
        Ok(Self { kind, data })
    }

    fn matches(&self, trigger: &Trigger) -> bool {
        self.kind.is_none_or(|kind| kind == trigger.kind)
            && self.data.is_none_or(|expected| {
                trigger.data.as_ref().is_some_and(|actual| {
                    expected
                        .iter()
                        .all(|(key, value)| actual.get(key) == Some(value))
                })
            })
    }
}

pub(super) fn validate(config: &JsonObject) -> Result<(), Failure> {
    Condition::parse(config).map(|_| ())
}

pub fn evaluate(evaluation: &Evaluation) -> Result<Output, Failure> {
    evaluation.validate()?;
    let condition = Condition::parse(&evaluation.configuration.config)?;
    let trigger = evaluation
        .input
        .trigger
        .as_ref()
        .ok_or(Failure::GateInvalidInput)?;
    let (decision, reason) = if condition.matches(trigger) {
        let route = Route {
            node_id: evaluation.input.allowed_entry_nodes[0].clone(),
            payload: Value::Object(trigger.data.clone().unwrap_or_default()),
            prompt: trigger.prompt.clone(),
        };
        (
            Decision::Run {
                targets: vec![route],
            },
            "entry matched",
        )
    } else {
        (Decision::Drop, "entry did not match")
    };
    let output = Output {
        decision,
        reason: reason.into(),
        logs: Vec::new(),
        state: evaluation.state.clone(),
    };
    output.validate(evaluation)?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn row_2527_invalid_filters_are_never_treated_as_unconditional() {
        for config in [
            json!({"when": {}}),
            json!({"when": {"kind":"unknown"}}),
            json!({"when": {"kind":null}}),
            json!({"when": {"kind":{"manual":null}}}),
            json!({"when": {"data":{}}}),
            json!({"when": {"kind":"manual","typo":1}}),
            json!({"when": {"kind":"manual"}, "module_sha256":"unexpected"}),
        ] {
            assert_eq!(
                definition(config.as_object().unwrap().clone()),
                Err(Failure::GateInvalidInput)
            );
        }
    }

    #[test]
    fn row_2527_requires_the_kind_and_every_named_field() {
        let config = json!({"when":{"kind":"app_event","data":{"priority":2,"ack":null}}});
        let condition = Condition::parse(config.as_object().unwrap()).unwrap();
        let mut trigger = Trigger {
            kind: TriggerKind::AppEvent,
            occurrence_id: "event".into(),
            occurred_at_ms: None,
            data: None,
            data_schema: None,
            prompt: None,
            artifacts: Vec::new(),
        };
        assert!(!condition.matches(&trigger));
        for data in [json!({"priority":2}), json!({"priority":"2","ack":null})] {
            trigger.data = data.as_object().cloned();
            assert!(!condition.matches(&trigger));
        }
        trigger.data = json!({"priority":2,"ack":null,"extra":true})
            .as_object()
            .cloned();
        assert!(condition.matches(&trigger));
        trigger.kind = TriggerKind::Http;
        assert!(!condition.matches(&trigger));
    }
}
