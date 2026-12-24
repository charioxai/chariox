/// What the home's program runs on. A program that ends takes its background work with it, and so
/// does this.
pub(crate) struct HomeProgram(Option<tokio::runtime::Runtime>);

impl HomeProgram {
    pub(crate) fn start() -> Self {
        Self(Some(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_stack_size(32 * 1024 * 1024)
                .build()
                .expect("the home's runtime should build"),
        ))
    }

    /// Everything `work` starts belongs to the home.
    pub(crate) async fn run<F: std::future::Future>(&self, work: F) -> F::Output {
        let runtime = self.0.as_ref().expect("the home should be running");
        let mut work = std::pin::pin!(work);
        std::future::poll_fn(|context| {
            let _home = runtime.enter();
            work.as_mut().poll(context)
        })
        .await
    }
}

impl Drop for HomeProgram {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}
