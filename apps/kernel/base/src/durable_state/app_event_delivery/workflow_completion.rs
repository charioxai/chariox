//! Source-neutral ordinary workflow prompt preparation and atomic inbox handoff.
use crate::durable_state::notification_target::WorkflowNotificationTarget;
use crate::durable_state::workflow_notifications::*;
use crate::durable_state::{
    workflow_runtime::{encode_workflow_session, hot_state_matches},
    DurableWorkflowSessionWrite,
};
use crate::error::DaemonError;
use crate::local::{WorkflowNotificationEnvelope, WorkflowNotificationSubscription};
use crate::session::{
    RuntimeSession, SessionService, WorkflowEventDeliveryReceipt,
    WorkflowPublicationInvocationEnvelope, WorkflowQueuedPromptSource, WorkflowQueuedPromptStatus,
};
use rusqlite::{params, OptionalExtension, Transaction};

pub struct PreparedNotification {
    subscription: WorkflowNotificationSubscription,
    envelope: WorkflowNotificationEnvelope,
    target: WorkflowNotificationTarget,
    before: DurableWorkflowSessionWrite,
    encoded: DurableWorkflowSessionWrite,
    pub after: RuntimeSession,
    queued_id: String,
    gate: Option<crate::durable_state::workflow_gate::Admission>,
}
impl PreparedNotification {
    pub fn prepare(
        sessions: &mut SessionService,
        sub: WorkflowNotificationSubscription,
        env: WorkflowNotificationEnvelope,
    ) -> Result<Self, DaemonError> {
        let target = WorkflowNotificationTarget::resolve(
            sessions,
            &sub.owner_user_id,
            &sub.session_id,
            &sub.publication_id,
            Some(&sub.queue_id),
        )
        .map_err(|e| error(e.to_string()))?;
        if target.target().endpoint_id != sub.endpoint_id {
            return Err(error("notification target changed"));
        }
        let session = sessions.get_session(&sub.session_id)?;
        let workflow = sessions.resolve_workflow_ref(session.id(), &sub.workflow_id)?;
        let queue = session
            .workflow_prompt_queues()
            .iter()
            .find(|q| q.id() == sub.queue_id)
            .ok_or_else(|| error("notification queue gone"))?;
        // ACK already exists. Busy/paused/full targets retain accepted inbox until deadline.
        if workflow.gate().is_none()
            && (!queue.enabled()
                || session
                    .workflow_runs()
                    .iter()
                    .filter(|r| r.workflow_id() == sub.workflow_id && !r.status().is_terminal())
                    .count()
                    >= workflow.max_concurrent() as usize)
        {
            return Err(error("notification target busy or paused"));
        }
        if workflow.gate().is_none()
            && session
                .workflow_queued_prompts()
                .iter()
                .filter(|q| q.status() == WorkflowQueuedPromptStatus::Queued)
                .count()
                >= MAX_PENDING as usize
        {
            return Err(error("notification queue full"));
        }
        let output = encode_notification_envelope(&env)?;
        let prompt = format!("{NOTIFICATION_PROMPT_HEADER}{output}");
        let invocation = WorkflowPublicationInvocationEnvelope {
            http_method: None,
            publication_id: sub.publication_id.clone(),
            hook_id: Some(sub.subscription_id.clone()),
            invocation_id: receipt_id(&sub, &env)?,
            transport: "workflow_notification".into(),
            endpoint_id: sub.endpoint_id.clone(),
            queue_ref: Some(sub.queue_id.clone()),
            input: serde_json::json!({"source_id":env.source_id,"display_name":env.display_name,"occurrence_id":env.occurrence_id,"output":env.output,"ancestry":env.ancestry,"deadline_ms":env.deadline_ms}),
            artifacts: vec![],
            mode: None,
            caller: serde_json::json!({"kind":"workflow_completion","owner_id":sub.owner_user_id,"installation_id":env.source_id}),
        };
        let queued = sessions
            .prepare_workflow_prompt_with_publication_invocation(
                session.id(),
                &sub.workflow_id,
                &sub.endpoint_id,
                Some(prompt),
                Some(&sub.queue_id),
                WorkflowQueuedPromptSource::Event,
                None,
                Some(invocation),
            )?
            .with_for_a_guest(Some(env.for_a_guest));
        let mut gate = if workflow.gate().is_some() {
            Some(crate::durable_state::workflow_gate::Admission::from_prompt(
                &session,
                &workflow,
                queued.clone(),
                sub.subscription_id.clone(),
                chariox_app_runtime::workflow_gate::TriggerKind::WorkflowNotification,
                env.occurrence_id.clone(),
                env.deadline_ms,
                None,
                None,
                Some(receipt_id(&sub, &env)?),
            )?)
        } else {
            None
        };
        if let Some(admission) = &mut gate {
            admission.notification = Some(sub.clone());
        }
        let before = encode_workflow_session(&session)?;
        let mut after = session;
        if gate.is_none() {
            after.enqueue_workflow_prompt(queued.clone());
            after.record_workflow_event_delivery_receipt(WorkflowEventDeliveryReceipt {
                delivery_id: receipt_id(&sub, &env)?,
                binding_id: sub.subscription_id.clone(),
                occurrence_id: env.occurrence_id.clone(),
                queued_prompt_id: queued.id().into(),
                accepted_at_ms: crate::session::unix_epoch_ms(),
                expires_at_ms: env.deadline_ms,
            });
        }
        let encoded = encode_workflow_session(&after)?;
        Ok(Self {
            gate,
            subscription: sub,
            envelope: env,
            target,
            before,
            encoded,
            after,
            queued_id: queued.id().into(),
        })
    }
}
pub fn commit_in(tx: &Transaction<'_>, p: &PreparedNotification) -> Result<(), DaemonError> {
    // Grant retirement disables the row; a stale accepted candidate stops here.
    require_attached(tx, &p.subscription, &p.envelope.source_id)?;
    p.target
        .require_current(tx, &p.subscription.owner_user_id)
        .map_err(|e| error(e.to_string()))?;
    if !hot_state_matches(tx, p.after.host_daemon_id(), &p.before).map_err(sql)? {
        return Err(error("notification queue conflict"));
    }
    let now = crate::session::unix_epoch_ms();
    let value:Option<String>=tx.query_row("SELECT payload_json FROM app_outbox WHERE source_kind='workflow_completion' AND automation_id=?1 AND installation_id=?2 AND occurrence_id=?3 AND state='accepted' AND expires_at_ms>?4",params![p.subscription.subscription_id,p.envelope.source_id,p.envelope.occurrence_id,now as i64],|r|r.get(0)).optional().map_err(sql)?;
    if value.as_deref() != Some(encode(&p.envelope)?.as_str()) {
        return Err(error("notification inbox changed or expired"));
    }
    if let Some(admission) = &p.gate {
        let entry =
            crate::durable_state::workflow_gate::admission::accept_in(tx, admission.clone())?;
        tx.execute("UPDATE app_outbox SET state='entry_owned',gate_entry_id=?4,payload_json=NULL,invocation_json=?5 WHERE source_kind='workflow_completion' AND automation_id=?1 AND installation_id=?2 AND occurrence_id=?3",params![p.subscription.subscription_id,p.envelope.source_id,p.envelope.occurrence_id,entry.entry_id,encode(&serde_json::json!({"ancestry":p.envelope.ancestry}))?]).map_err(sql)?;
        return delivered_again_in(tx, p);
    }
    super::write_queue_state_in(
        tx,
        &p.after,
        &p.encoded,
        "workflow_notification_queued",
        &p.subscription.subscription_id,
        crate::durable_state::workflow_invocation_provenance::WorkflowUserInvocation {
            queue_item_id: p.queued_id.clone(),
            user_id: p.subscription.owner_user_id.clone(),
        },
    )?;
    tx.execute("UPDATE app_outbox SET state='queued',queued_prompt_id=?4,queued_session_id=?5,invocation_json=?6 WHERE source_kind='workflow_completion' AND automation_id=?1 AND installation_id=?2 AND occurrence_id=?3",params![p.subscription.subscription_id,p.envelope.source_id,p.envelope.occurrence_id,p.queued_id,p.subscription.session_id,encode(&serde_json::json!({"ancestry":p.envelope.ancestry}))?]).map_err(sql)?;
    delivered_again_in(tx, p)
}
/// An occurrence a pause held reads as delivered once its prompt is handed to the endpoint.
fn delivered_again_in(tx: &Transaction<'_>, p: &PreparedNotification) -> Result<(), DaemonError> {
    crate::durable_state::workflow_notifications::subscription_settings::handed_off_in(
        tx,
        &p.subscription.subscription_id,
        &p.envelope.occurrence_id,
    )
}
