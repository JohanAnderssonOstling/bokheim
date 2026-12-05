//! Browser CPU worker execution for opaque application requests.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use tokio::sync::oneshot;
use wasm_bindgen::prelude::*;
use web_sys::MessagePort;

use super::{field, BytesFuture};
use crate::transport::endpoint::{module_worker, OwnedEndpoint};
use crate::transport::protocol::{CpuEvent, CpuRequest};
use client_platform_runtime_core::{
    byte_budget::{ByteBudget, Reservation},
    coordinator::CpuJobs,
    executor::sleep,
    task_scope::{until_cancelled, OnDrop},
    worker_lifecycle::Connection as WorkerConnection,
};
use operation_failure::{Failure, OperationError};

const MAX_JOBS: usize = 32;
const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);

thread_local! {
    static CPU: RefCell<Option<Rc<CpuService>>> = const { RefCell::new(None) };
}

pub fn initialize(url: String) {
    CPU.with_borrow_mut(|slot| *slot = Some(CpuService::new(url)));
}

pub fn request_with_source(bytes: Vec<u8>, source: JsValue) -> Result<BytesFuture, OperationError> {
    CPU.with_borrow(|slot| slot.as_ref().map(|cpu| cpu.request_source(bytes, source)).ok_or_else(|| "The parser worker is not initialized".into()))
}

type Reply = oneshot::Sender<Result<Vec<u8>, OperationError>>;

/// A queued source owns its endpoint until transfer succeeds.
#[derive(Default)]
struct Source(JsValue);
impl Drop for Source {
    fn drop(&mut self) {
        if let Ok(port) = field(&self.0, "port").dyn_into::<MessagePort>() {
            port.close();
        }
    }
}

struct Job {
    _bytes: Reservation,
    source: Source,
    bytes: Vec<u8>,
    reply: Reply,
}
type Connection = WorkerConnection<OwnedEndpoint, oneshot::Sender<()>>;
struct State {
    policy: CpuJobs<Job>,
    next: u32,
    worker: Option<Connection>,
    next_generation: u64,
}
/// CPU scheduling, pending replies and worker callbacks owned by Rust.
struct CpuService {
    budget: ByteBudget,
    worker_url: String,
    state: RefCell<State>,
}

impl CpuService {
    fn fail(&self, error: JsValue) {
        let (worker, jobs) = {
            let mut state = self.state.borrow_mut();
            (state.worker.take(), state.policy.fail())
        };
        drop(worker);
        let error = OperationError::from(error);
        for job in jobs {
            let _ = job.reply.send(Err(error.clone()));
        }
    }

    fn start(self: &Rc<Self>) -> Result<(), JsValue> {
        let generation = {
            let mut state = self.state.borrow_mut();
            state.next_generation = state.next_generation.checked_add(1).ok_or_else(|| JsValue::from_str("CPU worker generations exhausted"))?;
            state.next_generation
        };
        let worker = module_worker(&self.worker_url, "bokheim-parsing")?;
        let service = Rc::downgrade(self);
        let message = move |data: JsValue| {
            let Some(service) = service.upgrade() else {
                return;
            };
            if service.state.borrow().worker.as_ref().is_some_and(|worker| worker.accepts(generation)) {
                service.receive(generation, data);
            }
        };
        let service = Rc::downgrade(self);
        let failed = move |message: String| {
            if let Some(service) = service.upgrade() {
                if service.state.borrow().worker.as_ref().is_some_and(|worker| worker.accepts(generation)) {
                    service.fail(js_sys::Error::new(&message).into());
                }
            }
        };
        let endpoint = OwnedEndpoint::listen(worker, message, failed, "CPU worker stopped", "Invalid CPU worker message");
        let service = Rc::downgrade(self);
        let (cancel, cancelled) = oneshot::channel();
        self.state.borrow_mut().worker = Some(Connection::new(endpoint, generation, cancel));
        wasm_bindgen_futures::spawn_local(async move {
            let Some(elapsed) = until_cancelled(sleep(STARTUP_TIMEOUT), cancelled).await else { return };
            if let Some(service) = service.upgrade() {
                if service.state.borrow().worker.as_ref().is_some_and(|worker| worker.waiting(generation)) {
                    let error = elapsed.err().map(OperationError::operation).unwrap_or_else(|| OperationError::classified(Failure::TimedOut, "CPU worker startup timed out"));
                    service.fail(error.into_js());
                }
            }
        });
        Ok(())
    }

    fn receive(&self, generation: u64, message: JsValue) {
        let event = match CpuEvent::decode(&message) {
            Ok(event) => event,
            Err(error) => {
                self.fail(error.into());
                return;
            }
        };
        match event {
            CpuEvent::Failed(error) => {
                self.fail(error.into_js());
                return;
            }
            CpuEvent::Ready => {
                let mut state = self.state.borrow_mut();
                if let Some(worker) = state.worker.as_mut() {
                    worker.ready(generation);
                }
                state.policy.ready();
            }
            CpuEvent::Reply { id, result } => {
                let completed = self.state.borrow_mut().policy.complete(id);
                match completed {
                    Ok(job) => {
                        let _ = job.reply.send(result);
                    }
                    Err(error) => {
                        self.fail(error.into());
                        return;
                    }
                }
            }
        }
        self.pump();
    }

    fn pump(&self) {
        let work = {
            let mut state = self.state.borrow_mut();
            let Some(worker) = state.worker.as_ref().map(|worker| worker.endpoint.endpoint().clone()) else {
                drop(state);
                self.fail("CPU worker is unavailable".into());
                return;
            };
            state.policy.next().map(|(id, job)| (id, std::mem::take(&mut job.bytes), std::mem::take(&mut job.source), worker))
        };
        if let Some((id, bytes, mut source, worker)) = work {
            let (message, transfer) = CpuRequest { id, bytes, source: source.0.clone() }.encode();
            if let Err(error) = worker.post_message_with_transfer(&message, &transfer) {
                self.fail(error);
            } else {
                source.0 = JsValue::UNDEFINED;
            }
        }
    }

    fn request_source(self: &Rc<Self>, bytes: Vec<u8>, source: JsValue) -> BytesFuture {
        let source = Source(source);
        let service = self.clone();
        Box::pin(async move {
            let Some(reservation) = service.budget.reserve_when_available(bytes.len()).await else {
                return Err("CPU request exceeds configured input byte limit".into());
            };
            let (sender, receiver) = oneshot::channel();
            let (id, start) = {
                let mut state = service.state.borrow_mut();
                let id = state.next;
                let Some(next) = state.next.checked_add(1) else {
                    return Err("CPU request IDs exhausted".into());
                };
                state.next = next;
                match state.policy.request(id, Job { _bytes: reservation, bytes, source, reply: sender }) {
                    Ok(()) => (id, state.worker.is_none()),
                    Err((error, _)) => return Err(error.into()),
                }
            };
            if start {
                if let Err(error) = service.start() {
                    service.fail(error);
                }
            }
            service.pump();
            let service = Rc::downgrade(&service);
            let cleanup = OnDrop::new(move || {
                if let Some(service) = service.upgrade() {
                    let cancelled = service.state.borrow_mut().policy.cancel_pending(id);
                    drop(cancelled);
                }
            });
            let _cleanup = cleanup;
            receiver.await.unwrap_or_else(|_| Err("CPU service closed".into()))
        })
    }

    fn new(worker_url: String) -> Rc<Self> {
        Rc::new(Self { budget: ByteBudget::new(MAX_INPUT_BYTES), worker_url, state: RefCell::new(State { policy: CpuJobs::new(MAX_JOBS), next: 1, worker: None, next_generation: 0 }) })
    }
}
