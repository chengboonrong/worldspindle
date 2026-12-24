//! A world and every listed scenario must validate before any provisioning.
mod load;
pub use load::{SpecError, load, token, ui_text};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::PathBuf};

macro_rules! id {
    ($($name:ident),*) => {$(
        #[derive(Clone,Debug,PartialEq,Eq,PartialOrd,Ord,Deserialize,Serialize,Hash)]
        #[serde(transparent)]
        pub struct $name(pub String);
        impl std::fmt::Display for $name {
            fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result { self.0.fmt(f) }
        }
    )*}
}
id!(WorldId, RunId, ActorId, ResourceId, CommandId, EventId);

pub const CAPABILITIES: &[&str] = &[
    "submit_payment",
    "print_receipt",
    "capture_then_drop_response",
    "captures",
    "receipts",
    "drop_response",
    "rows",
];

#[derive(Debug)]
pub struct Package {
    pub world: World,
    pub scenarios: BTreeMap<String, Scenario>,
    pub hashes: BTreeMap<String, String>,
    /// Request headers of each `http-json` resource, secrets resolved.
    pub headers: BTreeMap<ResourceId, Vec<(String, String)>>,
    /// The directory holding the world file. App paths resolve against it.
    pub root: PathBuf,
}
#[derive(Debug, Deserialize, Serialize)]
pub struct World {
    pub metadata: Metadata,
    pub world: Settings,
    pub actors: BTreeMap<ActorId, Actor>,
    pub resources: BTreeMap<ResourceId, Resource>,
    pub scenarios: Vec<String>,
    #[serde(default)]
    pub requirements: Vec<String>,
}
#[derive(Debug, Deserialize, Serialize)]
pub struct Metadata {
    pub id: WorldId,
    pub name: String,
    pub version: String,
}
#[derive(Debug, Deserialize, Serialize)]
pub struct Settings {
    pub seed: u64,
    pub clock: String,
    pub isolation: String,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "adapter", content = "config", rename_all = "kebab-case")]
pub enum Actor {
    SyntheticCashier(Links),
    /// A user-supplied APK on a read-only AVD or a disposable clone (ADRs 0006–0007).
    AndroidApp(AndroidApp),
    /// A user-supplied simulator `.app` on a simulator created for the run (ADR 0006).
    IosApp(IosApp),
}
impl Actor {
    pub fn is_device(&self) -> bool {
        !matches!(self, Self::SyntheticCashier(_))
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AndroidRunner {
    #[default]
    Sdk,
    Simee,
}
impl AndroidRunner {
    fn is_sdk(&self) -> bool {
        *self == Self::Sdk
    }
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AndroidApp {
    #[serde(default, skip_serializing_if = "AndroidRunner::is_sdk")]
    pub runner: AndroidRunner,
    pub avd: String,
    /// Package-relative path to the APK.
    pub apk: String,
    pub package: String,
    #[serde(default = "default_boot")]
    pub boot_timeout_ms: u64,
}
/// How many of the simulator's own services run (ADR 0013).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum IosServices {
    #[default]
    Full,
    Slim,
}
impl IosServices {
    fn is_full(&self) -> bool {
        *self == Self::Full
    }
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IosApp {
    /// A CoreSimulator device type identifier.
    pub device_type: String,
    /// A CoreSimulator runtime identifier. The newest compatible one if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    /// Package-relative path to a simulator `.app` bundle.
    pub app: String,
    pub bundle_id: String,
    #[serde(default, skip_serializing_if = "IosServices::is_full")]
    pub services: IosServices,
    #[serde(default = "default_boot")]
    pub boot_timeout_ms: u64,
}
fn default_boot() -> u64 {
    180_000
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Links {
    pub payment_resource: ResourceId,
    pub printer_resource: ResourceId,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "adapter", content = "config", rename_all = "kebab-case")]
pub enum Resource {
    PaymentSandbox {
        currency: String,
    },
    SyntheticPrinter {
        encoding: String,
    },
    // Loopback protocol resources (ADR 0004).
    HttpPaymentSandbox {
        currency: String,
    },
    EscposTcpPrinter {},
    TcpFaultProxy {
        upstream: ResourceId,
    },
    /// Passes HTTP to a backend already running on this host and can lose a reply (ADR 0012).
    HttpFaultProxy {
        listen: u16,
        upstream_port: u16,
    },
    /// A backend already running on this host, read but never written (ADR 0011).
    HttpJson(HttpJson),
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HttpJson {
    /// On the loopback interface; no other host can be named.
    pub port: u16,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, Header>,
    pub queries: BTreeMap<String, Query>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Header {
    Plain(String),
    Secret {
        secret_env: String,
        /// Sent before the secret, such as `Bearer `.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        prefix: String,
    },
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    /// Path and query string of the GET request.
    pub path: String,
    /// Dotted path to the array of rows. The whole body if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<String>,
}
impl Resource {
    pub fn is_payment(&self) -> bool {
        matches!(
            self,
            Self::PaymentSandbox { .. } | Self::HttpPaymentSandbox { .. }
        )
    }
    pub fn is_printer(&self) -> bool {
        matches!(
            self,
            Self::SyntheticPrinter { .. } | Self::EscposTcpPrinter {}
        )
    }
    pub fn currency(&self) -> Option<&str> {
        match self {
            Self::PaymentSandbox { currency } | Self::HttpPaymentSandbox { currency } => {
                Some(currency)
            }
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct Scenario {
    pub id: String,
    pub steps: Vec<Step>,
    /// Values of `{secret_env: NAME}` variables and headers, longest first. The runner
    /// masks them in everything it writes.
    pub secrets: Vec<String>,
}
#[derive(Debug)]
pub struct Step {
    pub id: CommandId,
    pub primitive: Primitive,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Primitive {
    Action(Action),
    WaitFor(Wait),
    Assert(Assertion),
    InjectFault(Fault),
    Restore(Restore),
    Barrier(Barrier),
    /// The loader builds it, parsing each branch's steps like top-level steps.
    #[serde(skip_deserializing)]
    Parallel(Parallel),
}
/// Branches run concurrently. The block ends when every branch ends, or at the
/// first halted branch with `fail_fast`.
#[derive(Debug)]
pub struct Parallel {
    pub on_failure: OnFailure,
    pub branches: Vec<Branch>,
}
#[derive(Debug)]
pub struct Branch {
    pub id: String,
    pub steps: Vec<Step>,
}
#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OnFailure {
    FailFast,
    WaitAll,
}
/// Every branch of the block that names the barrier must arrive before any passes.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Barrier {
    pub name: String,
    pub timeout_ms: u64,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub actor: ActorId,
    pub operation: Operation,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
    /// Payment and receipt operations only.
    #[serde(default)]
    pub args: Option<Args>,
    /// UI operations other than `launch_app`.
    #[serde(default)]
    pub selector: Option<Selector>,
    /// tap only.
    #[serde(default)]
    pub expect_change: bool,
    /// `type_text` only.
    #[serde(default)]
    pub text: Option<String>,
    /// Finger motion for `swipe`, content travel for `scroll_to`.
    #[serde(default)]
    pub direction: Option<Direction>,
    /// `launch_app` only. Applied before the app starts.
    #[serde(default)]
    pub permissions: Option<BTreeMap<Permission, Grant>>,
    #[serde(default)]
    pub expect_outcome: Expected,
}
impl Action {
    /// The loader requires arguments for payment and receipt operations.
    pub fn args(&self) -> &Args {
        self.args.as_ref().expect("validated payment arguments")
    }
}
/// Exactly one field. `id` is an Android resource ID name or an iOS
/// accessibility identifier. `text` is the element's visible text or
/// accessible label, whole or one line of it.
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Selector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}
fn default_timeout() -> u64 {
    2000
}
#[derive(Debug, Deserialize, Serialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    SubmitPayment,
    PrintReceipt,
    LaunchApp,
    Tap,
    TypeText,
    ClearText,
    PressBack,
    WaitForElement,
    Swipe,
    ScrollTo,
}
impl Operation {
    pub fn is_ui(self) -> bool {
        !matches!(self, Self::SubmitPayment | Self::PrintReceipt)
    }
}
#[derive(Debug, Deserialize, Serialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}
/// A runtime permission both platforms can set without a dialog, except
/// `camera` and `notifications`, which iOS simulators cannot set.
#[derive(Debug, Deserialize, Serialize, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    Location,
    Microphone,
    Contacts,
    Calendar,
    Camera,
    Notifications,
}
impl Permission {
    pub fn on_ios(self) -> bool {
        !matches!(self, Self::Camera | Self::Notifications)
    }
}
/// `allow` and `deny` decide without a dialog. `ask` resets the permission so
/// the app's next request shows the system dialog.
#[derive(Debug, Deserialize, Serialize, Copy, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Grant {
    Allow,
    Deny,
    Ask,
}
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Args {
    pub order_id: String,
    pub amount_minor: i64,
    pub currency: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}
#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    OutcomeUnknown,
    Timeout,
    Cancelled,
    Unsupported,
    PermissionDenied,
    RuntimeUnavailable,
    Error,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Expected {
    One(Outcome),
    Many(Vec<Outcome>),
}
impl Default for Expected {
    fn default() -> Self {
        Self::One(Outcome::Ok)
    }
}
impl Expected {
    pub fn allows(&self, out: Outcome) -> bool {
        match self {
            Self::One(o) => *o == out,
            Self::Many(v) => v.contains(&out),
        }
    }
}
pub type Filter = BTreeMap<String, Value>;
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wait {
    pub event: String,
    pub timeout_ms: u64,
    #[serde(default)]
    pub filter: Filter,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Assertion {
    pub source: String,
    pub query: Option<String>,
    #[serde(default)]
    pub filter: Filter,
    pub field: Option<String>,
    pub operator: Operator,
    pub expected: Value,
    /// `http-json` sources only: read again until the assertion passes or
    /// this time is up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}
#[derive(Debug, Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Operator {
    Equals,
    CountEquals,
    SumEquals,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fault {
    pub id: String,
    pub resource: ResourceId,
    pub effect: String,
    #[serde(default)]
    pub params: Params,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    #[serde(default = "one")]
    pub count: u32,
    /// `http-fault-proxy` only: which request loses its reply.
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
}
fn one() -> u32 {
    1
}
impl Default for Params {
    fn default() -> Self {
        Self {
            count: 1,
            method: None,
            path: None,
        }
    }
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Restore {
    pub fault: String,
}

pub fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            write!(s, "{b:02x}").expect("writing to string");
            s
        })
}
