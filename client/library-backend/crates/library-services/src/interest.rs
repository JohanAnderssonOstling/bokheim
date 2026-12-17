//! Process-wide foreground interest for account notifications.

use tokio::sync::watch;

#[derive(Clone, Copy, Debug, Default)]
pub struct InterestState {
    views: usize,
    resume_generation: u64,
}

impl InterestState {
    pub fn foreground(self) -> bool {
        self.views != 0
    }
    pub fn resume_generation(self) -> u64 {
        self.resume_generation
    }
}

#[derive(Clone, Debug)]
pub struct NotificationInterest(watch::Sender<InterestState>);

impl Default for NotificationInterest {
    fn default() -> Self {
        Self(watch::channel(InterestState::default()).0)
    }
}

pub struct InterestLease(watch::Sender<InterestState>);

impl Drop for InterestLease {
    fn drop(&mut self) {
        self.0.send_if_modified(|state| {
            state.views -= 1;
            state.views == 0
        });
    }
}

impl NotificationInterest {
    pub fn view(&self) -> InterestLease {
        self.0.send_if_modified(|state| {
            state.views += 1;
            if state.views != 1 { return false; }
            state.resume_generation += 1;
            true
        });
        InterestLease(self.0.clone())
    }
    pub fn subscribe(&self) -> watch::Receiver<InterestState> {
        self.0.subscribe()
    }
}
