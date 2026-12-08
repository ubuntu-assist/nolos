//! A loaded, checked adapter (`08` §1, ADR-0037). Everything here has passed the loader's
//! checks: an operation takes its hold or collection first, has exactly one `IdemKey`, a
//! `custody` that agrees with its hold kind, a key-addressable `lookup`, and a response that maps
//! `status` and `reference`.

/// One rail adapter, e.g. `GsmaMM_v1_2`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    /// The adapter's name.
    pub name: String,
    /// What the rail does with a repeated key.
    pub idempotency: Idempotency,
    /// How the rail reports a result that is not immediate (M4).
    pub async_modes: Vec<AsyncMode>,
    /// Worst-case synchronous latency per call, in milliseconds (G4, kept for M5).
    pub timeout_ms: Option<u64>,
    /// How many status polls before escalation (M4).
    pub max_status_polls: Option<u64>,
    /// Whether a reported failure is final (ADR-0022).
    pub aborts_final: bool,
    /// When `aborts_final` is false: how long after a failure the rail may still commit (A1′).
    pub abort_final_after_ms: Option<u64>,
    /// How long after a request a lookup "not found" is final (A4, ADR-0025).
    pub not_found_final_after_ms: u64,
    /// How long the rail remembers a key (ADR-0025).
    pub idempotency_retention_ms: u64,
    /// The header that carries the idempotency key, for a rail that takes it there.
    pub key_header: Option<String>,
    /// How the key is written where the rail sees it: `key_header` and `{key}` in paths
    /// (ADR-0072).
    pub key_format: KeyFormat,
    /// What records a collection's deposit (ADR-0073).
    pub deposit_evidence: DepositEvidence,
    /// The settings written `undecided(<value>)`: provisional, refused by a production
    /// `connect()` (ADR-0072 decision 2). In file order.
    pub undecided: Vec<String>,
    /// How callbacks are authenticated, when an operation has a `callback` clause (ADR-0068).
    pub callback_auth: Option<CallbackAuth>,
    /// How the rail learns our callback URL (ADR-0062 D9, ADR-0068).
    pub callback_url: CallbackUrl,
    /// The operations, in file order.
    pub ops: Vec<OpDef>,
}

impl Adapter {
    /// The operation called `name`.
    pub fn op(&self, name: &str) -> Option<&OpDef> {
        self.ops.iter().find(|o| o.name == name)
    }
}

/// `deposit_evidence = …` (ADR-0073): what records a collection's deposit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DepositEvidence {
    /// A deposit the rail reports into our account, by itself (the default, ADR-0025 H4).
    #[default]
    Deposit,
    /// Our own lookup of the key answering `Committed`: the rail that holds the money for us
    /// (MTN's Collection account) reports no deposits apart from it. A callback stays a wake-up.
    Lookup,
}

/// `key_format = …` (ADR-0072 decision 1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeyFormat {
    /// The key as it is (the default).
    #[default]
    AsIs,
    /// A UUID v4 derived from the key: [`reference_id`].
    UuidV4,
}

impl KeyFormat {
    /// The id the rail sees for `key`.
    pub fn wire(self, key: &str) -> String {
        match self {
            KeyFormat::AsIs => key.to_owned(),
            KeyFormat::UuidV4 => reference_id(key),
        }
    }
}

/// The UUID v4 a `key_format = uuid_v4` rail sees for `key` (ADR-0072 decision 1): the first 16
/// bytes of SHA-256(`"nolos-reference-id"` NUL `key`), version 4, variant `10`, lowercase
/// 8-4-4-4-12. Vectors: `tests/vectors/reference_id.json`.
pub fn reference_id(key: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"nolos-reference-id\0");
    h.update(key.as_bytes());
    let d = h.finalize();
    let mut b = [0u8; 16];
    b.copy_from_slice(&d[..16]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// `idempotency = …`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Idempotency {
    /// A repeated key returns the first result.
    Replay,
    /// A repeated key is rejected (delivered to the program as `Unknown`).
    Reject,
}

/// One of `async = callback | poll`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsyncMode {
    /// The rail calls back.
    Callback,
    /// The client polls `status`.
    Poll,
}

/// One operation, e.g. `credit`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpDef {
    /// The operation's name.
    pub name: String,
    /// The parameters; the first is the hold or collection.
    pub params: Vec<Param>,
    /// Where the money is once the operation commits.
    pub custody: Custody,
    /// The request.
    pub http: Endpoint,
    /// The status endpoint, for polling (M4).
    pub status: Option<Endpoint>,
    /// The key-addressable lookup (ADR-0025).
    pub lookup: Endpoint,
    /// The request body template.
    pub request: Json,
    /// How the answer is read.
    pub response: Response,
    /// Rail states and the outcome each one means; anything else is `Unknown`.
    pub map_state: Vec<(String, Variant)>,
    /// How a callback about this operation is read (ADR-0062 D10, ADR-0068).
    pub callback: Option<CallbackDef>,
}

impl OpDef {
    /// The index of the `IdemKey` parameter.
    pub fn key_index(&self) -> usize {
        self.params
            .iter()
            .position(|p| p.ty == ParamTy::IdemKey)
            .unwrap_or(0)
    }
}

/// A parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    /// Its name.
    pub name: String,
    /// Its type.
    pub ty: ParamTy,
}

/// The parameter types an adapter may use (`02` §7.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamTy {
    /// `Hold<C, h>`.
    Hold,
    /// `Collection<R, C, h>`.
    Collection,
    /// `Msisdn`.
    Msisdn,
    /// `IdemKey`.
    IdemKey,
    /// `String`.
    String,
    /// `Int`.
    Int,
    /// `Bool`.
    Bool,
    /// `Reason`.
    Reason,
}

impl ParamTy {
    /// The type's name in the dialect.
    pub fn name(self) -> &'static str {
        match self {
            ParamTy::Hold => "Hold",
            ParamTy::Collection => "Collection",
            ParamTy::Msisdn => "Msisdn",
            ParamTy::IdemKey => "IdemKey",
            ParamTy::String => "String",
            ParamTy::Int => "Int",
            ParamTy::Bool => "Bool",
            ParamTy::Reason => "Reason",
        }
    }
}

/// `custody = …` (ADR-0022).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Custody {
    /// The money leaves through the rail: takes a `Hold`, whose `post` gives `()`.
    Outbound,
    /// The money arrives in a collection account: takes a `Collection`, whose `post` gives
    /// `Money`.
    Internal,
}

/// `http POST "/path/{key}"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// The HTTP method.
    pub method: Method,
    /// The path, with `{key}` and capture placeholders.
    pub path: String,
}

/// An HTTP method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// `GET`.
    Get,
    /// `POST`.
    Post,
    /// `PUT`.
    Put,
    /// `PATCH`.
    Patch,
}

impl Method {
    /// The method as sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
        }
    }
}

/// A request body template (ADR-0037 decision 4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Json {
    /// An object, members in order.
    Object(Vec<(String, Json)>),
    /// An array.
    Array(Vec<Json>),
    /// A string constant.
    Str(String),
    /// An integer constant.
    Int(u64),
    /// `true` or `false`.
    Bool(bool),
    /// `null`.
    Null,
    /// A parameter, or one of its `@copy` fields.
    Param {
        /// The parameter's index in [`OpDef::params`].
        index: usize,
        /// Which part of it.
        field: Field,
    },
}

/// The part of a parameter a request sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    /// The value itself (not a hold).
    Whole,
    /// `hold.amount`: a decimal string in major units.
    Amount,
    /// `hold.amount.currency`: the ISO code.
    Currency,
}

/// `response { … }`: dotted paths into the answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    /// The rail's state, read through `map_state`.
    pub status: Vec<String>,
    /// The rail's reference for the transaction.
    pub reference: Vec<String>,
    /// The committed amount, a decimal string in major units.
    pub amount: Option<Vec<String>>,
    /// The rail's failure reason.
    pub reason: Option<Vec<String>>,
    /// The rail's echo of the idempotency key: an answer that maps it must carry the request's
    /// key (ADR-0038).
    pub key: Option<Vec<String>>,
    /// Other named values, usable as `{name}` placeholders.
    pub captures: Vec<(String, Vec<String>)>,
}

/// An outcome a rail state maps to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// The rail committed.
    Committed,
    /// The rail failed, finally.
    Aborted,
    /// Not known yet.
    Unknown,
}

impl Variant {
    /// The variant's name.
    pub fn name(self) -> &'static str {
        match self {
            Variant::Committed => "Committed",
            Variant::Aborted => "Aborted",
            Variant::Unknown => "Unknown",
        }
    }
}

/// `callback_auth = …` (ADR-0062 D11, ADR-0068 decision 3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallbackAuth {
    /// `hmac_sha256(header = "…", timestamp = "…")`: hex HMAC-SHA256 of `<timestamp>.<body>`.
    HmacSha256 {
        /// The header with the signature.
        header: String,
        /// The header with the signed timestamp, in epoch seconds.
        timestamp: String,
    },
    /// `jws(header = "…")`: a compact JWS with a detached payload.
    Jws {
        /// The header with the JWS.
        header: String,
    },
    /// `mtls(header = "…")`: the client identity the host's TLS terminator checked.
    Mtls {
        /// The header the terminator sets.
        header: String,
    },
    /// `url_token`: a secret token per transaction in the callback URL's path (ADR-0071). It
    /// authenticates the URL, not the body: never evidence.
    UrlToken,
    /// `none`: only under `@test` and the simulator.
    None,
    /// `undecided`: a placeholder until the operator answers; refused in production.
    Undecided,
}

impl CallbackAuth {
    /// The scheme's name as written.
    pub fn scheme(&self) -> &'static str {
        match self {
            CallbackAuth::HmacSha256 { .. } => "hmac_sha256",
            CallbackAuth::Jws { .. } => "jws",
            CallbackAuth::Mtls { .. } => "mtls",
            CallbackAuth::UrlToken => "url_token",
            CallbackAuth::None => "none",
            CallbackAuth::Undecided => "undecided",
        }
    }
}

/// How the rail learns our callback URL.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CallbackUrl {
    /// Registered with the rail out of band (no `callback_header`).
    #[default]
    Registered,
    /// Sent with every request in this header (`callback_header = "…"`).
    Header(String),
    /// `callback_header = undecided`: a placeholder; refused in production.
    Undecided,
}

/// `callback { … }`: dotted paths into a callback's body, read like `response`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallbackDef {
    /// Where our idempotency key is.
    pub key: CallbackKey,
    /// The rail's state, read through the operation's `map_state`.
    pub status: Vec<String>,
    /// The rail's reference.
    pub reference: Option<Vec<String>>,
    /// The amount, a decimal string in major units.
    pub amount: Option<Vec<String>>,
    /// The failure reason.
    pub reason: Option<Vec<String>>,
}

/// Where a callback carries our key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallbackKey {
    /// A dotted path into the body.
    Path(Vec<String>),
    /// A request header, `header("X-CorrelationID")`.
    Header(String),
}
