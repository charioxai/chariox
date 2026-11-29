use super::*;

impl KernelRuntimeState {
    pub(crate) async fn dispatch_forwarded_room_browser_runtime_tool_call(
        &self,
        from_worker_kernel_id: &str,
        context: crate::transport::relay_peer::RemoteExtensionInvocationContext,
        call: crate::transport::relay_peer::RemoteRoomBrowserRuntimeToolCall,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let operation = "forwarded Room browser runtime tool";
        let popup = call.tool_name == crate::transport::runtime_tools::REQUEST_POPUP_TOOL;
        let canonical_tool_name = if popup {
            None
        } else {
            Some(
                canonical_room_browser_runtime_tool(&call.tool_name).ok_or_else(|| {
                    DaemonError::LocalTransport {
                        operation,
                        message: format!(
                            "unsupported Room browser runtime tool `{}`",
                            call.tool_name
                        ),
                    }
                })?,
            )
        };
        let expected_worker_kernel_id =
            context
                .worker_kernel_id
                .as_deref()
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation,
                    message: "forwarded Room browser context omitted the worker kernel".to_string(),
                })?;
        ensure_bound_worker_kernel(from_worker_kernel_id, expected_worker_kernel_id, operation)?;
        super::home_extension_authorizer::authorize_remote_home_context(self, &context, operation)?;
        let slice = self
            .owned
            .slice_store
            .environment_slice(&context.home_session_id)
            .ok_or_else(|| DaemonError::LocalTransport {
                operation,
                message: "the home Room has no reserved browser slice".to_string(),
            })?;
        if !self.browser_controller_enabled_for_room(&context.home_session_id) {
            return Err(DaemonError::LocalTransport {
                operation,
                message: "the home Room does not use the long-running browser controller"
                    .to_string(),
            });
        }
        if popup {
            let request = serde_json::from_value::<
                super::super::browser_region_card::RoomPopupRegionRequest,
            >(call.arguments)
            .map_err(|_| DaemonError::LocalTransport {
                operation,
                message: "invalid bound Room popup region request".into(),
            })?;
            let reply = self
                .resolve_bound_room_popup_region(
                    &context.home_session_id,
                    &context.home_agent_id,
                    request,
                )
                .await?;
            return Ok(crate::transport::runtime_tools::RuntimeToolResult {
                ok: true,
                payload: serde_json::to_value(reply).map_err(|_| DaemonError::LocalTransport {
                    operation,
                    message: "invalid bound Room popup region response".into(),
                })?,
            });
        }
        self.dispatch_room_browser_controller_runtime_tool_call(
            &context.home_session_id,
            &slice.id,
            &context.home_agent_id,
            canonical_tool_name.expect("ordinary Room tool was validated"),
            call.arguments,
        )
        .await
    }
}

fn ensure_bound_worker_kernel(
    from_worker_kernel_id: &str,
    expected_worker_kernel_id: &str,
    operation: &'static str,
) -> Result<(), DaemonError> {
    if from_worker_kernel_id != expected_worker_kernel_id {
        return Err(DaemonError::LocalTransport {
            operation,
            message: "relay sender does not match the bound worker kernel".to_string(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_room_browser_rejects_wrong_bound_worker() {
        let error = ensure_bound_worker_kernel(
            "worker-wrong",
            "worker-bound",
            "test forwarded Room browser tool",
        )
        .expect_err("a different worker must not use the home Room capability");

        assert!(error
            .to_string()
            .contains("does not match the bound worker kernel"));
    }
}
