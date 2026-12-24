pub(crate) use chariox_kernel_base::boundary_types::RelayRegistrationSource;

#[cfg(test)]
use crate::app::DaemonApp;
#[cfg(test)]
use crate::error::DaemonError;
#[cfg(test)]
use crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_on_relay_future_uses_a_scoped_runtime_from_current_thread_runtime() {
        let app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("test daemon app should bootstrap");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("current-thread runtime should build");

        let result = runtime
            .block_on(async { app.block_on_relay_future(async { Ok::<_, DaemonError>(()) }) });

        result.expect("scoped relay runtime should complete");
    }

    /// The kernel runs without `RUST_MIN_STACK`: relay futures (peer requests, Vault
    /// credential transfers) must run on the kernel runtime stack on every path.
    #[cfg(target_os = "linux")]
    #[test]
    fn relay_future_runtimes_use_the_kernel_runtime_stack() {
        use crate::test_support::{current_thread_stack_size, rerun_without_min_stack};

        let test = "app::relay_runtime::tests::relay_future_runtimes_use_the_kernel_runtime_stack";
        if !rerun_without_min_stack(test) {
            return;
        }
        let app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("test daemon app should bootstrap");
        let stacks = |app: &DaemonApp| {
            app.block_on_relay_future(async {
                let worker = tokio::spawn(async { current_thread_stack_size() })
                    .await
                    .expect("worker task should finish");
                Ok::<_, DaemonError>((current_thread_stack_size(), worker))
            })
            .expect("relay future should complete")
        };

        let (_, worker) = stacks(&app);
        assert!(
            worker >= KERNEL_RUNTIME_THREAD_STACK_SIZE,
            "no-runtime worker stack is {worker}"
        );

        let current = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("current-thread runtime should build");
        let (scoped, worker) = current.block_on(async { stacks(&app) });
        assert!(
            scoped >= KERNEL_RUNTIME_THREAD_STACK_SIZE,
            "scoped relay thread stack is {scoped}"
        );
        assert!(
            worker >= KERNEL_RUNTIME_THREAD_STACK_SIZE,
            "scoped relay worker stack is {worker}"
        );
    }
}
