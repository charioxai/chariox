pub(crate) use chariox_kernel_base::boundary_stores::ProviderOutputDeadlineStore;

#[cfg(test)]
mod tests {
    use super::ProviderOutputDeadlineStore;

    #[test]
    fn deadline_store_deduplicates_reschedules_and_discards_stale_heap_entries() {
        let store = ProviderOutputDeadlineStore::default();
        store.schedule("run-1", 1_000);
        store.schedule("run-1", 2_000);
        store.schedule("run-2", 1_500);

        assert_eq!(store.next_due_at_ms(), Some(1_500));
        assert!(store.take_due_provider_run_ids(1_499).is_empty());
        assert_eq!(
            store.take_due_provider_run_ids(1_500),
            ["run-2".to_string()].into_iter().collect()
        );
        assert_eq!(store.next_due_at_ms(), Some(2_000));
        store.clear("run-1");
        assert_eq!(store.next_due_at_ms(), None);
    }

    #[test]
    fn schedule_no_later_than_keeps_the_earlier_of_two_checks() {
        let store = ProviderOutputDeadlineStore::default();
        store.schedule_no_later_than("run-1", 600_000);
        store.schedule_no_later_than("run-1", 250);
        assert_eq!(store.next_due_at_ms(), Some(250));
        store.schedule_no_later_than("run-1", 600_000);
        assert_eq!(store.next_due_at_ms(), Some(250));
    }

    #[test]
    fn schedule_if_absent_preserves_an_earlier_runtime_check() {
        let store = ProviderOutputDeadlineStore::default();
        store.schedule("run-1", 1_000);
        store.schedule_if_absent("run-1", 2_000);

        assert_eq!(store.next_due_at_ms(), Some(1_000));
        assert_eq!(
            store.take_due_provider_run_ids(1_000),
            ["run-1".to_string()].into_iter().collect()
        );

        store.schedule_if_absent("run-1", 2_000);
        assert_eq!(store.next_due_at_ms(), Some(2_000));
    }
}
