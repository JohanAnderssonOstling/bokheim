use crossbeam_channel::{Receiver, TryRecvError};
use rodio::Source;
use std::{
    num::{NonZeroU16, NonZeroU32},
    sync::Arc,
    time::Duration,
};

/// Audio and its source-specific position. Passage gaps allocate no samples.
pub struct PcmBlock<M> {
    pub samples: Arc<Vec<f32>>,
    pub silence: usize,
    pub marker: M,
}

/// Source positions stay with the producer; the consumer owns sample iteration,
/// stale-buffer removal, progress batching, and queue retirement.
pub trait QueueObserver {
    type Marker;
    fn accepts(&self, marker: &Self::Marker) -> bool;
    fn ready(&self, _queued: usize) -> bool {
        true
    }
    fn started(&mut self, marker: &Self::Marker);
    fn consumed(&mut self, marker: &Self::Marker, samples: usize);
    fn released(&mut self, _marker: &Self::Marker, _remaining: usize) {}
    /// Whether an empty queue should keep the device alive with silence.
    fn idle(&mut self, _disconnected: bool) -> bool {
        false
    }
}

pub struct PcmSource<O: QueueObserver> {
    receiver: Option<Receiver<PcmBlock<O::Marker>>>,
    observer: O,
    current: Option<PcmBlock<O::Marker>>,
    offset: usize,
    pending: usize,
    started: bool,
    channels: NonZeroU16,
    rate: NonZeroU32,
    duration: Option<Duration>,
}

impl<O: QueueObserver> PcmSource<O> {
    pub fn queued(receiver: Receiver<PcmBlock<O::Marker>>, observer: O, channels: NonZeroU16, rate: NonZeroU32, duration: Duration) -> Self {
        Self { receiver: Some(receiver), observer, current: None, offset: 0, pending: 0, started: false, channels, rate, duration: Some(duration) }
    }

    pub fn single(block: PcmBlock<O::Marker>, observer: O, channels: NonZeroU16, rate: NonZeroU32) -> Self {
        let remaining = block.samples.len() + block.silence;
        let duration = Some(Duration::from_secs_f64(remaining as f64 / f64::from(channels.get()) / f64::from(rate.get())));
        Self { receiver: None, observer, current: Some(block), offset: 0, pending: 0, started: false, channels, rate, duration }
    }

    pub fn queued_blocks(&self) -> usize {
        self.receiver.as_ref().map_or(0, Receiver::len)
    }

    fn retire(&mut self) {
        if let Some(block) = self.current.take() {
            if self.pending > 0 {
                self.observer.consumed(&block.marker, self.pending);
            }
            self.observer.released(&block.marker, block.samples.len() - self.offset + block.silence);
        }
        self.offset = 0;
        self.pending = 0;
        self.started = false;
    }

    fn refill(&mut self) -> Result<(), TryRecvError> {
        let receiver = self.receiver.as_ref().ok_or(TryRecvError::Disconnected)?;
        if !self.observer.ready(receiver.len()) {
            return Err(TryRecvError::Empty);
        }
        loop {
            let block = receiver.try_recv()?;
            let remaining = block.samples.len() + block.silence;
            if self.observer.accepts(&block.marker) && remaining > 0 {
                self.current = Some(block);
                return Ok(());
            }
            self.observer.released(&block.marker, remaining);
        }
    }
}

impl<O: QueueObserver> Iterator for PcmSource<O> {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if self.current.as_ref().is_some_and(|block| !self.observer.accepts(&block.marker) || self.offset >= block.samples.len() && block.silence == 0) {
            // A finite source retires on drop, after the player marks it done.
            // Its wake must not race the player's empty-queue notification.
            if self.receiver.is_none() {
                return None;
            }
            self.retire();
        }
        let ready = if self.current.is_none() { self.refill() } else { Ok(()) };
        let Some(block) = self.current.as_mut() else {
            return self.observer.idle(ready == Err(TryRecvError::Disconnected)).then_some(0.0);
        };
        if !self.started {
            self.started = true;
            self.observer.started(&block.marker);
        }
        let sample = if let Some(&sample) = block.samples.get(self.offset) {
            self.offset += 1;
            if self.offset == block.samples.len() {
                block.samples = Arc::new(Vec::new());
                self.offset = 0;
            }
            sample
        } else {
            block.silence -= 1;
            0.0
        };
        self.pending += 1;
        if self.pending == 128 {
            self.observer.consumed(&block.marker, self.pending);
            self.pending = 0;
        }
        Some(sample)
    }
}

impl<O: QueueObserver> Drop for PcmSource<O> {
    fn drop(&mut self) {
        self.retire();
    }
}

impl<O: QueueObserver> Source for PcmSource<O> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> NonZeroU16 {
        self.channels
    }
    fn sample_rate(&self) -> NonZeroU32 {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        self.duration
    }
}
