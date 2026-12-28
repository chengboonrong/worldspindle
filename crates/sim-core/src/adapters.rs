//! The registry alone owns adapter state. Protocol servers share a resource's state
//! behind a mutex that no await holds, so commits stay atomic.
use crate::{
    backend::Backend,
    http_proxy::HttpProxy,
    protocol::{self, Endpoint, Event, Task},
};
use serde::Serialize;
use serde_json::{Value, json};
use sim_spec::*;
use std::{collections::BTreeMap, net::SocketAddr, rc::Rc};
use thiserror::Error;
use tokio::sync::mpsc;

#[derive(Debug, Error)]
pub(crate) enum AdapterError {
    #[error("unsupported adapter request")]
    Unsupported,
    #[error("fault state does not match handle")]
    Fault,
    #[error("adapter unavailable: {0}")]
    Unavailable(String),
}

pub(crate) enum Request<'a> {
    Action(&'a Action),
    Inject(&'a Fault),
    Restore(&'a str),
}
pub(crate) enum Reply {
    Forward(ResourceId),
    Completed(Outcome, &'static str, Value),
    Changed,
}
#[derive(Debug, Serialize)]
pub(crate) struct Capture {
    transaction_id: String,
    order_id: String,
    amount_minor: i64,
    currency: String,
}
#[derive(Debug, Serialize)]
pub(crate) struct Receipt {
    receipt_id: String,
    order_id: String,
    amount_minor: i64,
    currency: String,
    // Export only the masked receipt artifact, never the original byte array.
    #[serde(skip)]
    pub raw: Vec<u8>,
}

/// Read-only resource state: the assertion view, the active fault and raw print jobs.
pub(crate) struct Snapshot {
    pub view: Value,
    pub active: Option<String>,
    pub raw: Vec<Vec<u8>>,
}

pub(crate) type Result<T> = std::result::Result<T, AdapterError>;
pub(crate) trait Adapter {
    fn describe(&self) -> &'static str;
    fn probe_capabilities(&self) -> &'static [&'static str];
    fn fidelity(&self) -> &'static str {
        "synthetic"
    }
    fn provision(&mut self) -> Result<()> {
        Ok(())
    }
    fn execute(&mut self, request: Request<'_>) -> Result<Reply>;
    /// Actors return `None`.
    fn observe(&self) -> Option<Snapshot>;
    /// Loopback address of a provisioned protocol resource.
    fn endpoint(&self) -> Option<SocketAddr> {
        None
    }
    /// The server task. The runner aborts and awaits it before teardown.
    fn take_task(&mut self) -> Option<Task> {
        None
    }
    fn teardown(&mut self) -> Result<()> {
        Ok(())
    }
}

/// The receipt the synthetic cashier prints, in-process or over TCP.
pub(crate) fn escpos(args: &Args) -> Vec<u8> {
    let amount = args.amount_minor;
    format!(
        "\x1b@ORDER {}\n{} {}.{:02}\n\n\x1dV\x00",
        args.order_id,
        args.currency,
        amount / 100,
        amount % 100
    )
    .into_bytes()
}

struct CashierAdapter {
    payment: ResourceId,
    printer: ResourceId,
}
impl Adapter for CashierAdapter {
    fn describe(&self) -> &'static str {
        "synthetic-cashier"
    }
    fn probe_capabilities(&self) -> &'static [&'static str] {
        &["submit_payment", "print_receipt"]
    }
    fn execute(&mut self, req: Request<'_>) -> Result<Reply> {
        let Request::Action(a) = req else {
            return Err(AdapterError::Unsupported);
        };
        Ok(Reply::Forward(match a.operation {
            Operation::SubmitPayment => self.payment.clone(),
            Operation::PrintReceipt => self.printer.clone(),
            _ => return Err(AdapterError::Unsupported),
        }))
    }
    fn observe(&self) -> Option<Snapshot> {
        None
    }
}

pub(crate) struct Payment {
    seed: u64,
    currency: String,
    by_key: BTreeMap<String, usize>,
    ledger: Vec<Capture>,
    fault: Option<(String, u32)>,
}
impl Payment {
    pub fn new(seed: u64, currency: &str) -> Self {
        Self {
            seed,
            currency: currency.into(),
            by_key: BTreeMap::new(),
            ledger: Vec::new(),
            fault: None,
        }
    }
    // No await or external I/O between key lookup, commit and response disposition.
    pub fn submit(&mut self, args: &Args) -> Result<Reply> {
        if args.currency != self.currency {
            return Err(AdapterError::Unsupported);
        }
        let key = args
            .idempotency_key
            .as_ref()
            .ok_or(AdapterError::Unsupported)?;
        let existing = self.by_key.get(key).copied();
        let index = if let Some(i) = existing {
            let c = &self.ledger[i];
            if (&c.order_id, c.amount_minor, &c.currency)
                != (&args.order_id, args.amount_minor, &args.currency)
            {
                return Ok(Reply::Completed(
                    Outcome::Error,
                    "payment.conflict",
                    json!({"reason":"idempotency key payload mismatch","order_id":args.order_id}),
                ));
            }
            i
        } else {
            let i = self.ledger.len();
            self.ledger.push(Capture {
                transaction_id: format!("txn-{}-{}", self.seed, i + 1),
                order_id: args.order_id.clone(),
                amount_minor: args.amount_minor,
                currency: args.currency.clone(),
            });
            self.by_key.insert(key.clone(), i);
            i
        };
        let outcome = if let Some((_, left)) = &mut self.fault
            && *left > 0
        {
            *left -= 1;
            Outcome::OutcomeUnknown
        } else {
            Outcome::Ok
        };
        let event = if existing.is_some() {
            "payment.reconciled"
        } else {
            "payment.captured"
        };
        Ok(Reply::Completed(outcome, event, json!(self.ledger[index])))
    }
}
impl Adapter for Payment {
    fn describe(&self) -> &'static str {
        "payment-sandbox"
    }
    fn probe_capabilities(&self) -> &'static [&'static str] {
        &["captures", "capture_then_drop_response"]
    }
    fn execute(&mut self, req: Request<'_>) -> Result<Reply> {
        match req {
            Request::Action(a) if a.operation == Operation::SubmitPayment => self.submit(a.args()),
            Request::Inject(f)
                if self.fault.is_none() && f.effect == "capture_then_drop_response" =>
            {
                self.fault = Some((f.id.clone(), f.params.count));
                Ok(Reply::Changed)
            }
            Request::Restore(id) if self.fault.as_ref().is_some_and(|(handle, _)| handle == id) => {
                self.fault = None;
                Ok(Reply::Changed)
            }
            _ => Err(AdapterError::Fault),
        }
    }
    fn observe(&self) -> Option<Snapshot> {
        let active = self.fault.as_ref().map(|(id, _)| id.clone());
        let total: i64 = self.ledger.iter().map(|c| c.amount_minor).sum();
        Some(Snapshot {
            view: json!({"captures":self.ledger,"total_minor":total,"active_fault":active}),
            active,
            raw: vec![],
        })
    }
    fn teardown(&mut self) -> Result<()> {
        if self.fault.is_some() {
            return Err(AdapterError::Fault);
        }
        self.by_key.clear();
        self.ledger.clear();
        Ok(())
    }
}

struct Printer {
    seed: u64,
    receipts: Vec<Receipt>,
}
impl Adapter for Printer {
    fn describe(&self) -> &'static str {
        "synthetic-printer"
    }
    fn probe_capabilities(&self) -> &'static [&'static str] {
        &["receipts"]
    }
    fn execute(&mut self, req: Request<'_>) -> Result<Reply> {
        let Request::Action(a) = req else {
            return Err(AdapterError::Unsupported);
        };
        if a.operation != Operation::PrintReceipt {
            return Err(AdapterError::Unsupported);
        }
        let args = a.args();
        let amount = args.amount_minor;
        let raw = escpos(args);
        let receipt = Receipt {
            receipt_id: format!("rcpt-{}-{}", self.seed, self.receipts.len() + 1),
            order_id: args.order_id.clone(),
            amount_minor: amount,
            currency: args.currency.clone(),
            raw,
        };
        let payload = json!({"order_id":args.order_id,"receipt_id":receipt.receipt_id,"amount_minor":amount,"currency":args.currency});
        self.receipts.push(receipt);
        Ok(Reply::Completed(
            Outcome::Ok,
            "printer.receipt_printed",
            payload,
        ))
    }
    fn observe(&self) -> Option<Snapshot> {
        Some(Snapshot {
            view: json!({"receipts":self.receipts}),
            active: None,
            raw: self.receipts.iter().map(|r| r.raw.clone()).collect(),
        })
    }
    fn teardown(&mut self) -> Result<()> {
        self.receipts.clear();
        Ok(())
    }
}

/// Assertions read a backend through `Registry::backends`. It has no state
/// or fault of its own.
struct HttpJsonAdapter;
impl Adapter for HttpJsonAdapter {
    fn describe(&self) -> &'static str {
        "http-json"
    }
    fn probe_capabilities(&self) -> &'static [&'static str] {
        &["rows"]
    }
    fn fidelity(&self) -> &'static str {
        "real-runtime"
    }
    fn execute(&mut self, _: Request<'_>) -> Result<Reply> {
        Err(AdapterError::Unsupported)
    }
    fn observe(&self) -> Option<Snapshot> {
        None
    }
}

pub(crate) struct Registry {
    pub backends: BTreeMap<String, Rc<Backend>>,
    pub devices: BTreeMap<String, Box<dyn Adapter>>,
    pub order: Vec<String>,
    pub leases: Vec<String>,
    /// Protocol events awaiting the journal. Only protocol adapters hold senders.
    pub events: mpsc::UnboundedReceiver<Event>,
}
impl Registry {
    pub fn new(package: &Package, secrets: &crate::redact::Secrets) -> Self {
        let world = &package.world;
        let mut backends = BTreeMap::new();
        let seed = world.world.seed;
        let (tx, events) = mpsc::unbounded_channel();
        let endpoints: BTreeMap<_, Endpoint> = world
            .resources
            .keys()
            .map(|id| (id, Endpoint::default()))
            .collect();
        let mut devices: BTreeMap<String, Box<dyn Adapter>> = BTreeMap::new();
        for (id, resource) in &world.resources {
            let endpoint = endpoints[id].clone();
            let device: Box<dyn Adapter> =
                match resource {
                    Resource::PaymentSandbox { currency } => Box::new(Payment::new(seed, currency)),
                    Resource::SyntheticPrinter { .. } => Box::new(Printer {
                        seed,
                        receipts: vec![],
                    }),
                    Resource::HttpPaymentSandbox { currency } => Box::new(
                        protocol::HttpPayment::new(id, currency, seed, endpoint, tx.clone()),
                    ),
                    Resource::EscposTcpPrinter {} => Box::new(protocol::TcpPrinter::new(
                        id,
                        seed,
                        endpoint,
                        tx.clone(),
                        secrets.clone(),
                    )),
                    Resource::TcpFaultProxy { upstream } => Box::new(protocol::Proxy::new(
                        id,
                        upstream,
                        endpoints[upstream].clone(),
                        endpoint,
                        tx.clone(),
                    )),
                    Resource::HttpFaultProxy {
                        listen,
                        upstream_port,
                    } => Box::new(HttpProxy::new(
                        id,
                        *listen,
                        *upstream_port,
                        endpoint,
                        tx.clone(),
                    )),
                    Resource::HttpJson(config) => {
                        let headers = package.headers.get(id).cloned().unwrap_or_default();
                        let backend = Backend::new(config.clone(), headers);
                        backends.insert(id.0.clone(), Rc::new(backend));
                        Box::new(HttpJsonAdapter)
                    }
                };
            devices.insert(id.0.clone(), device);
        }
        // Upstreams, then proxies, then the actors. Cleanup releases leases in reverse.
        let mut order: Vec<_> = world.resources.iter().collect();
        order.sort_by_key(|(_, r)| matches!(r, Resource::TcpFaultProxy { .. }));
        let mut order: Vec<String> = order.into_iter().map(|(id, _)| id.0.clone()).collect();
        // App actors run on devices outside the registry (ADR 0006).
        for (actor, kind) in &world.actors {
            let Actor::SyntheticCashier(links) = kind else {
                continue;
            };
            devices.insert(
                actor.0.clone(),
                Box::new(CashierAdapter {
                    payment: links.payment_resource.clone(),
                    printer: links.printer_resource.clone(),
                }),
            );
            order.push(actor.0.clone());
        }
        Self {
            backends,
            devices,
            order,
            leases: vec![],
            events,
        }
    }
    /// The loopback address of a leased protocol resource.
    pub fn endpoint(&self, id: &str) -> Option<SocketAddr> {
        if !self.leases.iter().any(|s| s == id) {
            return None;
        }
        self.devices.get(id)?.endpoint()
    }
    pub fn execute(&mut self, id: &str, r: Request<'_>) -> Result<Reply> {
        if !self.leases.iter().any(|s| s == id) {
            return Err(AdapterError::Unavailable(id.into()));
        }
        self.devices
            .get_mut(id)
            .ok_or_else(|| AdapterError::Unavailable(id.into()))?
            .execute(r)
    }
}
