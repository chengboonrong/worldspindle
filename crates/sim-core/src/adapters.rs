//! The registry alone owns adapter state. No task can mutate a ledger concurrently.
use serde::Serialize;
use serde_json::{Value, json};
use sim_spec::*;
use std::collections::BTreeMap;
use thiserror::Error;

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
    pub raw: Vec<u8>,
}

pub(crate) enum Snapshot<'a> {
    Actor,
    Payment {
        captures: &'a [Capture],
        active: Option<&'a str>,
    },
    Printer(&'a [Receipt]),
}
impl Snapshot<'_> {
    pub fn view(&self) -> Value {
        match self {
            Self::Actor => Value::Null,
            Self::Payment { captures, active } => {
                json!({"captures":captures,"total_minor":captures.iter().map(|c|c.amount_minor).sum::<i64>(),"active_fault":active})
            }
            Self::Printer(rows) => json!({"receipts":rows}),
        }
    }
}

type Result<T> = std::result::Result<T, AdapterError>;
pub(crate) trait Adapter {
    fn describe(&self) -> &'static str;
    fn probe_capabilities(&self) -> &'static [&'static str];
    fn provision(&mut self) -> Result<()> {
        Ok(())
    }
    fn execute(&mut self, request: Request<'_>) -> Result<Reply>;
    fn observe(&self) -> Snapshot<'_>;
    fn teardown(&mut self) -> Result<()> {
        Ok(())
    }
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
        }))
    }
    fn observe(&self) -> Snapshot<'_> {
        Snapshot::Actor
    }
}

#[derive(Default)]
struct Payment {
    seed: u64,
    by_key: BTreeMap<String, usize>,
    ledger: Vec<Capture>,
    fault: Option<(String, u32)>,
}
impl Payment {
    // No await or external I/O between key lookup, commit and response disposition.
    fn submit(&mut self, args: &Args) -> Result<Reply> {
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
            Request::Action(a) if a.operation == Operation::SubmitPayment => self.submit(&a.args),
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
    fn observe(&self) -> Snapshot<'_> {
        Snapshot::Payment {
            captures: &self.ledger,
            active: self.fault.as_ref().map(|(id, _)| id.as_str()),
        }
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
        let args = &a.args;
        let amount = args.amount_minor;
        let raw = format!(
            "\x1b@ORDER {}\n{} {}.{:02}\n\n\x1dV\x00",
            args.order_id,
            args.currency,
            amount / 100,
            amount % 100
        )
        .into_bytes();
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
    fn observe(&self) -> Snapshot<'_> {
        Snapshot::Printer(&self.receipts)
    }
    fn teardown(&mut self) -> Result<()> {
        self.receipts.clear();
        Ok(())
    }
}

pub(crate) struct Registry {
    pub devices: BTreeMap<String, Box<dyn Adapter>>,
    pub order: Vec<String>,
    pub leases: Vec<String>,
}
impl Registry {
    pub fn new(world: &World) -> Self {
        let (actor, config) = world.actors.first_key_value().expect("validated actor");
        let links = &config.config;
        let seed = world.world.seed;
        let payment = links.payment_resource.clone();
        let printer = links.printer_resource.clone();
        let mut devices: BTreeMap<String, Box<dyn Adapter>> = BTreeMap::new();
        devices.insert(
            payment.0.clone(),
            Box::new(Payment {
                seed,
                ..Default::default()
            }),
        );
        devices.insert(
            printer.0.clone(),
            Box::new(Printer {
                seed,
                receipts: vec![],
            }),
        );
        devices.insert(
            actor.0.clone(),
            Box::new(CashierAdapter {
                payment: payment.clone(),
                printer: printer.clone(),
            }),
        );
        Self {
            devices,
            order: vec![payment.0, printer.0, actor.0.clone()],
            leases: vec![],
        }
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
