use super::*;

#[test]
fn account_discovery_wakes_for_account_events_without_open_libraries() {
    let (wake, mut changes) = watch::channel(());
    for (message, should_wake) in [
        (NotificationMessage::LibraryChanged { library_id: library_model::LibraryId::new_v4() }, false),
        (NotificationMessage::Hello { heartbeat_seconds: 5, timeout_seconds: 15 }, true),
        (NotificationMessage::LibrariesChanged, true),
        (NotificationMessage::Reconcile, true),
    ] {
        let bytes = account_contract::http::encode(&message).unwrap();
        notify(&bytes, &wake, &Weak::new()).unwrap();
        assert_eq!(changes.has_changed().unwrap(), should_wake, "{message:?}");
        changes.borrow_and_update();
    }
}

#[test]
fn foreground_resume_requests_throttled_account_reconciliation() {
    let interest = NotificationInterest::default();
    let activity = interest.subscribe();
    let mut generation = activity.borrow().resume_generation();
    let now = Instant::now();
    let mut refreshed = now;
    let view = interest.view();
    assert!(activity.borrow().foreground());
    assert!(!observe_activity(*activity.borrow(), &mut generation, &mut refreshed, now + Duration::from_secs(1)));

    // A deactivate/reactivate pair can coalesce into one activity update.
    drop(view);
    let view = interest.view();
    assert!(observe_activity(*activity.borrow(), &mut generation, &mut refreshed, now + Duration::from_secs(31)));
    assert!(!observe_activity(*activity.borrow(), &mut generation, &mut refreshed, now + Duration::from_secs(40)));
    drop(view);
    let view = interest.view();
    assert!(!observe_activity(*activity.borrow(), &mut generation, &mut refreshed, now + Duration::from_secs(45)), "rapid resumes are throttled");
    drop(view);
    let _view = interest.view();
    assert!(observe_activity(*activity.borrow(), &mut generation, &mut refreshed, now + Duration::from_secs(65)));
}
