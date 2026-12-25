//! Row 741: a hot reload's safe point is not accepted while a turn may still be completing.

use super::ProviderRunActorMailbox;

/// An output poll that finished but whose batch is not published yet can still end its turn and
/// start the queued prompt. The run is busy until the batch is published.
#[test]
fn a_finished_output_poll_not_yet_published_keeps_its_run_busy() {
    let mailbox = ProviderRunActorMailbox::default();
    assert!(mailbox.busy_runs().is_empty());
    let publication = mailbox.output_publications.claim("run-1");
    assert_eq!(mailbox.busy_runs(), vec!["run-1".to_string()]);
    drop(publication);
    assert!(mailbox.busy_runs().is_empty());
}
