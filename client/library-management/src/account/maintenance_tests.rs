use super::*;
use futures_util::poll;

#[tokio::test]
async fn new_remote_requests_are_handled_without_delay() {
    let (sender, requests) = watch::channel(());
    let mut maintenance = Box::pin(run_remote_requests(Weak::new(), requests));
    assert!(poll!(&mut maintenance).is_pending());
    sender.send_replace(());
    sender.send_replace(());
    // The request is handled immediately. With no owner, maintenance exits.
    maintenance.await;
}

#[tokio::test]
async fn closing_request_channel_stops_idle_listener() {
    let (sender, requests) = watch::channel(());
    let mut listener = Box::pin(run_remote_requests(Weak::new(), requests));
    assert!(poll!(&mut listener).is_pending());
    drop(sender);
    listener.await;
}
