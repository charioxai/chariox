use super::*;

impl Actor {
    pub(super) fn dispatch_calls(&mut self) -> Result<()> {
        // A sent cancellation still occupies the guest until its terminal reply.
        // Never send call 65 while the shared instance is retiring that work.
        let now = Instant::now();
        for _ in 0..self.waiting.len() {
            let call = self.waiting.pop_front().expect("queued call");
            if call.reply.is_closed() {
                continue;
            }
            if let Some(dispatch_deadline) = call.dispatch_deadline {
                if now >= dispatch_deadline {
                    let _ = call.reply.send(Err(PeerError::DispatchExpired));
                    continue;
                }
            } else if now >= call.deadline {
                let _ = call.reply.send(Err(PeerError::Deadline));
                continue;
            }
            self.waiting.push_back(call);
        }
        while self.pending.len() + self.cancelled.len() < self.limits.pending_calls {
            let Some(call) = self.waiting.pop_front() else {
                break;
            };
            self.start_call(call)?;
        }
        Ok(())
    }
    fn start_call(&mut self, call: Call) -> Result<()> {
        if call.reply.is_closed() {
            return Ok(());
        }
        let now = Instant::now();
        let execution_timeout = if let Some(dispatch_deadline) = call.dispatch_deadline {
            if now >= dispatch_deadline {
                let _ = call.reply.send(Err(PeerError::DispatchExpired));
                return Ok(());
            }
            Some(call.timeout)
        } else {
            if now >= call.deadline {
                let _ = call.reply.send(Err(PeerError::Deadline));
                return Ok(());
            }
            None
        };
        let mut message = call.message;
        let deadline = if let Some(timeout) = execution_timeout {
            let fresh_deadline_ms = deadline_ms_from_now(timeout)?;
            if let Message::Request { deadline_ms, .. } = &mut message {
                *deadline_ms = fresh_deadline_ms;
            }
            now + timeout
        } else {
            call.deadline
        };
        let Message::Request {
            id,
            method,
            context,
            ..
        } = &message
        else {
            return Err(PeerError::Invalid);
        };
        let (id, method) = (id.clone(), method.clone());
        let actor = context.as_ref().and_then(|context| {
            let mut actor = context.get("actor")?.clone();
            if let (Some(fields), Some(operation)) =
                (actor.as_object_mut(), context.get("operation_id"))
            {
                fields.insert("operation_id".into(), operation.clone());
            }
            Some(actor)
        });
        if self.pending.contains_key(&id) || self.pending.len() >= self.limits.pending_calls {
            return Err(PeerError::Protocol);
        }
        let live = Arc::new(FrameState::new());
        self.send_call(
            id.clone(),
            message,
            live.clone(),
            call.dispatch_deadline,
            execution_timeout,
        )?;
        self.pending.insert(
            id,
            Pending {
                method,
                reply: call.reply,
                deadline,
                execution_timeout,
                dispatch_deadline: call.dispatch_deadline,
                live,
                actor,
                _permit: call.permit,
            },
        );
        Ok(())
    }
}
