//! The search and AI services the browser offers, and what text typed to ask one means.
//!
//! A [`ProviderRegistry`] holds one [`ProviderSpec`] per service: a web search is a URL with a
//! place for the query ([`SearchTemplate`]), an AI service an address ([`Endpoint`]), a wire
//! format and a model. The defaults are here, each model's name in one place ([`models`]);
//! [`ProviderRegistry::configured`] lets the user choose others with the variables of [`vars`].
//!
//! [`ComposerInput::parse`] reads what the user typed: an address to open, or a query for one to
//! [`MAX_LAUNCH_PROVIDERS`] services, named by a prefix (`!g`, `@claude`) or selected before.
//!
//! A service in the cloud needs a key. The browser looks it up by name when it makes a request
//! ([`SecretLookup`]), and to say beforehand whether there is one ([`AiService::lacks`]), and keeps it
//! nowhere else: [`Secret`] never shows its text, and an
//! [`Endpoint`] is HTTPS, or plain HTTP to this computer, so no key leaves in the clear. What sends
//! it is [`crate::ai`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use rweb_protocol::url::url_error;
use rweb_runtime::nav::parse_url;

use crate::address::{Address, Refused};
use crate::ai::{is_joiner, is_unseen, one_line, seen};

/// The most services one query goes to.
pub const MAX_LAUNCH_PROVIDERS: usize = 4;

/// The longest query, in bytes.
pub const MAX_QUERY_BYTES: usize = 16 * 1024;

/// The longest query for a web search, in bytes: it goes in a URL, three bytes for each at the
/// most, so that with the longest template ([`MAX_TEMPLATE_BYTES`]) it is still a URL the browser
/// opens.
pub const MAX_SEARCH_QUERY_BYTES: usize = 2048;

/// The longest URL of a web search, before the query is in it, in bytes.
pub const MAX_TEMPLATE_BYTES: usize = 2048;

const _: () =
    assert!(MAX_SEARCH_QUERY_BYTES * 3 + MAX_TEMPLATE_BYTES <= rweb_protocol::url::MAX_URL_BYTES);

/// The longest name of a model, in bytes.
const MAX_MODEL_BYTES: usize = 200;

/// How many characters of a key, one after the other, are a part of it that is not shown: the
/// least that services write of one.
const MIN_KEY_PART: usize = 4;

/// Where the query goes in a [`SearchTemplate`].
const QUERY_PLACE: &str = "{q}";

/// The model each AI service is asked for, unless the user names another (see [`vars`]).
pub mod models {
    /// Claude's.
    pub const CLAUDE: &str = "claude-opus-5-6";
    /// Gemini's: a name the service keeps on its current model.
    pub const GEMINI: &str = "gemini-flash-latest";
    /// ChatGPT's.
    pub const CHATGPT: &str = "gpt-5.2";
    /// The model on this computer.
    pub const LOCAL: &str = "llama3.2";
}

/// The variables [`ProviderRegistry::configured`] reads.
pub mod vars {
    /// A web search of the user's own: a URL with `{q}` where the query goes.
    pub const SEARCH_URL: &str = "RWEB_SEARCH_URL";
    /// The AI service asked when the user names none: `claude`, `gemini`, `chatgpt` or `local`.
    pub const AI: &str = "RWEB_AI";
    /// Claude's model.
    pub const CLAUDE_MODEL: &str = "RWEB_CLAUDE_MODEL";
    /// Gemini's model.
    pub const GEMINI_MODEL: &str = "RWEB_GEMINI_MODEL";
    /// ChatGPT's model.
    pub const CHATGPT_MODEL: &str = "RWEB_CHATGPT_MODEL";
    /// The model on this computer.
    pub const LOCAL_MODEL: &str = "RWEB_LOCAL_MODEL";
    /// Where the AI service of this computer listens.
    pub const LOCAL_URL: &str = "RWEB_LOCAL_URL";
}

/// A service.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProviderId {
    /// The Kagi web search.
    Kagi,
    /// The Google web search.
    Google,
    /// The DuckDuckGo web search.
    DuckDuckGo,
    /// The web search the user configured ([`vars::SEARCH_URL`]).
    Custom,
    /// Claude, by Anthropic.
    Claude,
    /// Gemini, by Google.
    Gemini,
    /// ChatGPT, by OpenAI.
    ChatGpt,
    /// An AI service on this computer.
    Local,
}

/// What kind of service a [`ProviderId`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderClass {
    /// A web search: its results are a page.
    Web,
    /// An AI service on another computer, which needs a key.
    CloudAi,
    /// An AI service on this computer.
    LocalAi,
}

impl ProviderId {
    /// Every service, in the order they are offered.
    pub const ALL: [Self; 8] = [
        Self::Kagi,
        Self::Google,
        Self::DuckDuckGo,
        Self::Custom,
        Self::Claude,
        Self::Gemini,
        Self::ChatGpt,
        Self::Local,
    ];

    /// Its name, as it is shown.
    pub fn name(self) -> &'static str {
        match self {
            Self::Kagi => "Kagi",
            Self::Google => "Google",
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Custom => "Search",
            Self::Claude => "Claude",
            Self::Gemini => "Gemini",
            Self::ChatGpt => "ChatGPT",
            Self::Local => "Local",
        }
    }

    /// A web search, as what one searches: "Search DuckDuckGo", and "Search with your own search".
    pub(crate) fn searched(self) -> &'static str {
        match self {
            Self::Custom => "with your own search",
            _ => self.name(),
        }
    }

    /// What names it before a query: `!` for a web search, `@` for an AI service.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Kagi => "!kagi",
            Self::Google => "!g",
            Self::DuckDuckGo => "!ddg",
            Self::Custom => "!search",
            Self::Claude => "@claude",
            Self::Gemini => "@gemini",
            Self::ChatGpt => "@gpt",
            Self::Local => "@local",
        }
    }

    /// What kind of service it is.
    pub fn class(self) -> ProviderClass {
        match self {
            Self::Kagi | Self::Google | Self::DuckDuckGo | Self::Custom => ProviderClass::Web,
            Self::Claude | Self::Gemini | Self::ChatGpt => ProviderClass::CloudAi,
            Self::Local => ProviderClass::LocalAi,
        }
    }

    /// The service a word names as its [`prefix`](Self::prefix), in any case.
    fn of_prefix(word: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|id| id.prefix().eq_ignore_ascii_case(word))
    }
}

/// How an AI service takes a conversation and streams its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiWireFormat {
    /// OpenAI's chat completions, which most services on one's own machine speak too.
    OpenAiChat,
    /// Anthropic's messages.
    AnthropicMessages,
    /// Gemini's `streamGenerateContent`.
    GeminiStream,
}

/// A configuration that cannot be used: why, as one sentence. It is printed, and an address can have a
/// password or a key in it, so of one it says no more than which site it is of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl ConfigError {
    /// `url` is none that can be asked: what is wrong with it, without any of it.
    fn of_url(url: &str) -> Self {
        // The parser's reason begins with the URL it is of.
        let named = url_error(url, "");
        let why = parse_url(url).err();
        let why = why.as_ref().and_then(|e| e.0.strip_prefix(&named.0));
        Self(format!(
            "the URL {}",
            why.unwrap_or("is not an http(s) URL")
        ))
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

/// Where an AI service is: an `https` URL, or an `http` one of this computer. There is no other way
/// to make one than to check it, so a request made to one never carries a key in the clear.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    url: String,
    loopback: bool,
}

impl Endpoint {
    /// The endpoint at `url`.
    pub fn parse(url: &str) -> Result<Self, ConfigError> {
        let parsed = parse_url(url).map_err(|_| ConfigError::of_url(url))?;
        let loopback = parsed.is_loopback();
        if parsed.scheme == "http" && !loopback {
            return Err(ConfigError(format!(
                "`{}` is plain HTTP to another computer; an AI service is asked over https, \
                 or http on this computer",
                parsed.origin()
            )));
        }
        Ok(Self {
            url: parsed.to_string(),
            loopback,
        })
    }

    /// Its URL.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Its host, with the port when that is not the scheme's own.
    pub fn authority(&self) -> &str {
        let after = self.url.split_once("://").map(|(_, after)| after);
        after
            .and_then(|after| after.split('/').next())
            .unwrap_or("")
    }

    /// Whether it is on this computer.
    pub fn is_loopback(&self) -> bool {
        self.loopback
    }
}

/// The URL of a web search, with `{q}` where the query goes: in its path or its query, never in
/// what says which site it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchTemplate(String);

impl SearchTemplate {
    /// The template `text`.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let text = text.trim();
        if text.len() > MAX_TEMPLATE_BYTES {
            return Err(ConfigError(format!(
                "a search URL has at most {MAX_TEMPLATE_BYTES} bytes"
            )));
        }
        if text.matches(QUERY_PLACE).count() != 1 {
            return Err(ConfigError(format!(
                "a search URL has `{QUERY_PLACE}` once, where the query goes"
            )));
        }
        let with = |query: &str| {
            let url = text.replace(QUERY_PLACE, query);
            Address::parse(&url).map_err(|refused| match refused {
                Refused::PlainHttp(https) => ConfigError(format!(
                    "`http://{}` is plain HTTP to another computer; a search is asked over https, \
                     or http on this computer",
                    https.host()
                )),
                Refused::Malformed if !url.contains("://") => {
                    ConfigError::of_url(&format!("https://{url}"))
                }
                Refused::Empty | Refused::Scheme(_) | Refused::Malformed => {
                    ConfigError::of_url(&url)
                }
            })
        };
        // Two queries: the same site, and not the same page of it (what follows `#` is not sent).
        let (a, b) = (with("a")?, with("b")?);
        if a.origin != b.origin || a.path == b.path {
            return Err(ConfigError(format!(
                "`{QUERY_PLACE}` goes in the path or the query of a search URL"
            )));
        }
        Ok(Self(text.to_owned()))
    }

    /// The address of the results for `query`.
    pub fn address(&self, query: &str) -> Result<Address, Refused> {
        Address::parse(&self.0.replace(QUERY_PLACE, &percent_encoded(query)))
    }

    /// Whether what it is asked stays on this computer.
    fn stays_here(&self) -> bool {
        let results = Address::parse(&self.0.replace(QUERY_PLACE, ""));
        results.is_ok_and(|results| parse_url(&results.origin).is_ok_and(|url| url.is_loopback()))
    }

    /// The query whose results are at `address`: the other way round of [`SearchTemplate::address`].
    /// What stands before and after the query is the template's; more parameters may follow, which a
    /// site adds to the links of its results. `None` for any other address, and for no query.
    fn query_of(&self, address: &Address) -> Option<String> {
        let own = Address::parse(&self.0).ok()?;
        let (before, after) = own.path.split_once(QUERY_PLACE)?;
        if !own.origin.eq_ignore_ascii_case(&address.origin) {
            return None;
        }
        let rest = address.path.strip_prefix(before)?;
        // A query ends where its parameter does, or in the path where its segment does: the marks of
        // that are encoded in it.
        let in_parameter = before.contains('?');
        let marks: &[char] = if in_parameter { &['&'] } else { &['/', '?'] };
        let until = |text: &str| text.find(marks).unwrap_or(text.len());
        let (value, rest) = rest.split_at(until(rest));
        let (end, after) = after.split_at(until(after));
        let more = rest.strip_prefix(after)?;
        let next = if own.path.contains('?') { '&' } else { '?' };
        if !more.is_empty() && !more.starts_with(next) {
            return None;
        }
        let query = percent_decoded(value.strip_suffix(end)?, in_parameter)?;
        (!query.is_empty()).then_some(query)
    }
}

/// `text` for any part of a URL: every byte but RFC 3986's unreserved characters as `%XX`.
pub(crate) fn percent_encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// What `text`, a part of a URL, stands for: every `%XX` as its byte and, in a parameter
/// (`in_parameter`), every `+` as the space a form writes so. `None` when a `%` has no two digits
/// after it, or the bytes are not UTF-8.
fn percent_decoded(text: &str, in_parameter: bool) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'%' => {
                let mut digit = || char::from(bytes.next()?).to_digit(16);
                u8::try_from(digit()? * 16 + digit()?).ok()?
            }
            b'+' if in_parameter => b' ',
            b => b,
        });
    }
    String::from_utf8(out).ok()
}

/// How a service is reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderKind {
    /// A web search, whose results open as any page does.
    WebSearch {
        /// The URL of its results.
        template: SearchTemplate,
    },
    /// An AI service on another computer.
    CloudAi {
        /// Where it is asked.
        endpoint: Endpoint,
        /// How it is asked, and answers.
        wire: AiWireFormat,
        /// The model asked for.
        model: String,
        /// The name its key is looked up by ([`SecretLookup`]).
        api_key_env: &'static str,
    },
    /// An AI service on this computer, which speaks [`AiWireFormat::OpenAiChat`] and gets no key.
    LocalAi {
        /// Where it is asked.
        endpoint: Endpoint,
        /// The model asked for.
        model: String,
    },
}

/// A service and how it is reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderSpec {
    id: ProviderId,
    kind: ProviderKind,
}

impl ProviderSpec {
    /// Service `id`, reached as `kind` says. A service is reached as its
    /// [`class`](ProviderId::class) says, the one of this computer on this computer, and a model has
    /// a name.
    pub fn new(id: ProviderId, kind: ProviderKind) -> Result<Self, ConfigError> {
        let class = match &kind {
            ProviderKind::WebSearch { .. } => ProviderClass::Web,
            ProviderKind::CloudAi { model, .. } => {
                check_model(model)?;
                ProviderClass::CloudAi
            }
            ProviderKind::LocalAi { endpoint, model } => {
                check_model(model)?;
                if !endpoint.is_loopback() {
                    return Err(ConfigError(format!(
                        "`{}` is not on this computer",
                        endpoint.authority()
                    )));
                }
                ProviderClass::LocalAi
            }
        };
        if class != id.class() {
            return Err(ConfigError(format!(
                "{} is not reached that way",
                id.name()
            )));
        }
        Ok(Self { id, kind })
    }

    /// Which service it is.
    pub fn id(&self) -> ProviderId {
        self.id
    }

    /// How it is reached.
    pub fn kind(&self) -> &ProviderKind {
        &self.kind
    }

    /// Whether what the user asks it stays on this computer, as they read it before they do.
    pub fn way(&self) -> &'static str {
        way_of(match &self.kind {
            ProviderKind::WebSearch { template } => template.stays_here(),
            ProviderKind::CloudAi { endpoint, .. } | ProviderKind::LocalAi { endpoint, .. } => {
                endpoint.is_loopback()
            }
        })
    }

    /// What asking it takes, when it is an AI service.
    pub fn ai(&self) -> Option<AiService> {
        let (endpoint, wire, model, key) = match &self.kind {
            ProviderKind::WebSearch { .. } => return None,
            ProviderKind::CloudAi {
                endpoint,
                wire,
                model,
                api_key_env,
            } => (endpoint, *wire, model, Some(*api_key_env)),
            ProviderKind::LocalAi { endpoint, model } => {
                (endpoint, AiWireFormat::OpenAiChat, model, None)
            }
        };
        Some(AiService {
            id: self.id,
            endpoint: endpoint.clone(),
            wire,
            model: model.clone(),
            key,
        })
    }
}

/// Where what a service is asked goes, as the user reads it.
fn way_of(stays_here: bool) -> &'static str {
    match stays_here {
        true => "on this computer",
        false => "over the internet",
    }
}

fn check_model(model: &str) -> Result<(), ConfigError> {
    if model.is_empty()
        || model.len() > MAX_MODEL_BYTES
        || !model.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(ConfigError(format!(
            "a model's name has 1 to {MAX_MODEL_BYTES} visible ASCII characters"
        )));
    }
    Ok(())
}

/// An AI service as it is asked, the same for one in the cloud and one on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiService {
    /// Which service it is.
    pub(crate) id: ProviderId,
    /// Where it is asked.
    pub(crate) endpoint: Endpoint,
    /// How it is asked, and answers.
    pub(crate) wire: AiWireFormat,
    /// The model asked for.
    pub(crate) model: String,
    /// The name of its key, when it takes one.
    pub(crate) key: Option<&'static str>,
}

impl AiService {
    /// Which service it is.
    pub fn id(&self) -> ProviderId {
        self.id
    }

    /// The model asked for.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Whether what it is asked stays on this computer.
    pub fn stays_here(&self) -> bool {
        self.endpoint.is_loopback()
    }

    /// The same, as the user reads it before they ask.
    pub fn way(&self) -> &'static str {
        way_of(self.stays_here())
    }

    /// The key it is asked with, as `secrets` has it, and none for a service that takes none.
    pub(crate) fn find_key(&self, secrets: &dyn SecretLookup) -> Result<Option<Secret>, NoKey> {
        let Some(name) = self.key else {
            return Ok(None);
        };
        match secrets.secret(name) {
            None => Err(NoKey::NotSet(name)),
            Some(key) if key.text().is_none() => Err(NoKey::NotOne(name)),
            Some(key) => Ok(Some(key)),
        }
    }

    /// What the user has to do before it can be asked, if it needs a key that `secrets` does not have.
    /// Nothing of a key that is there is kept.
    pub fn lacks(&self, secrets: &dyn SecretLookup) -> Option<String> {
        self.find_key(secrets).err().map(|lacks| lacks.to_string())
    }
}

/// Why a service that needs a key cannot be asked, with the name the key is looked up by. As text: what the
/// user has to do, to be read after the service's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoKey {
    /// There is none.
    NotSet(&'static str),
    /// What is there is no key a request can carry.
    NotOne(&'static str),
}

impl fmt::Display for NoKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSet(name) => write!(f, "needs a key: set {name}"),
            Self::NotOne(name) => write!(f, "needs a key: what {name} holds is not one"),
        }
    }
}

/// The services offered, and how each is reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderRegistry {
    specs: BTreeMap<ProviderId, ProviderSpec>,
    ai: ProviderId,
}

impl Default for ProviderRegistry {
    /// Every service with its default address and model, but [`ProviderId::Custom`], which has
    /// none.
    fn default() -> Self {
        // The defaults are configurations like any other, and a test reads them.
        Self::configured(&|_| None).unwrap_or_else(|_| Self {
            specs: BTreeMap::new(),
            ai: ProviderId::Local,
        })
    }
}

impl ProviderRegistry {
    /// The services as the user configured them: `get` says what a variable of [`vars`] holds (the
    /// process's environment, in the browser). One that is not there, or empty, leaves the
    /// default; one that cannot be used is an error that names it.
    pub fn configured(get: &dyn Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let set = |name: &str| {
            get(name)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let named = |name: &str, e: ConfigError| ConfigError(format!("{name}: {e}"));
        let mut registry = Self {
            specs: BTreeMap::new(),
            ai: ProviderId::Local,
        };
        for (id, url) in [
            (ProviderId::Kagi, "https://kagi.com/search?q={q}"),
            (ProviderId::Google, "https://www.google.com/search?q={q}"),
            (ProviderId::DuckDuckGo, "https://duckduckgo.com/?q={q}"),
        ] {
            let template = SearchTemplate::parse(url)?;
            registry.set(ProviderSpec::new(id, ProviderKind::WebSearch { template })?);
        }
        if let Some(url) = set(vars::SEARCH_URL) {
            let template = SearchTemplate::parse(&url).map_err(|e| named(vars::SEARCH_URL, e))?;
            registry.set(ProviderSpec::new(
                ProviderId::Custom,
                ProviderKind::WebSearch { template },
            )?);
        }
        for (id, url, wire, model, var, api_key_env) in [
            (
                ProviderId::Claude,
                "https://api.anthropic.com/v1/messages",
                AiWireFormat::AnthropicMessages,
                models::CLAUDE,
                vars::CLAUDE_MODEL,
                "ANTHROPIC_API_KEY",
            ),
            (
                ProviderId::Gemini,
                "https://generativelanguage.googleapis.com/v1beta/models",
                AiWireFormat::GeminiStream,
                models::GEMINI,
                vars::GEMINI_MODEL,
                "GEMINI_API_KEY",
            ),
            (
                ProviderId::ChatGpt,
                "https://api.openai.com/v1/chat/completions",
                AiWireFormat::OpenAiChat,
                models::CHATGPT,
                vars::CHATGPT_MODEL,
                "OPENAI_API_KEY",
            ),
        ] {
            let kind = ProviderKind::CloudAi {
                endpoint: Endpoint::parse(url)?,
                wire,
                model: set(var).unwrap_or_else(|| model.to_owned()),
                api_key_env,
            };
            registry.set(ProviderSpec::new(id, kind).map_err(|e| named(var, e))?);
        }
        let model = set(vars::LOCAL_MODEL).unwrap_or_else(|| models::LOCAL.to_owned());
        check_model(&model).map_err(|e| named(vars::LOCAL_MODEL, e))?;
        let url = set(vars::LOCAL_URL)
            .unwrap_or_else(|| "http://127.0.0.1:11434/v1/chat/completions".to_owned());
        let local = Endpoint::parse(&url).and_then(|endpoint| {
            ProviderSpec::new(ProviderId::Local, ProviderKind::LocalAi { endpoint, model })
        });
        registry.set(local.map_err(|e| named(vars::LOCAL_URL, e))?);
        if let Some(name) = set(vars::AI) {
            registry.ai = ProviderId::ALL
                .into_iter()
                .filter(|id| id.class() != ProviderClass::Web)
                .find(|id| id.name().eq_ignore_ascii_case(&name))
                .ok_or_else(|| {
                    ConfigError(format!(
                        "{}: it is `claude`, `gemini`, `chatgpt` or `local`",
                        vars::AI
                    ))
                })?;
        }
        Ok(registry)
    }

    /// Reaches a service as `spec` says from now on.
    pub fn set(&mut self, spec: ProviderSpec) {
        self.specs.insert(spec.id, spec);
    }

    /// The services offered, in order.
    pub fn specs(&self) -> impl Iterator<Item = &ProviderSpec> {
        self.specs.values()
    }

    /// How service `id` is reached, when it is offered.
    pub fn get(&self, id: ProviderId) -> Option<&ProviderSpec> {
        self.specs.get(&id)
    }

    /// The web search asked when the user names none: the one they configured, else one that asks
    /// for no account.
    pub fn search(&self) -> ProviderId {
        if self.specs.contains_key(&ProviderId::Custom) {
            ProviderId::Custom
        } else {
            ProviderId::DuckDuckGo
        }
    }

    /// The AI service asked when the user names none ([`vars::AI`]): unless they chose another,
    /// the one of this computer, so that nothing leaves it unasked.
    pub fn ai(&self) -> ProviderId {
        self.ai
    }

    /// Where `query` goes at service `id`. A search looks for what the user sees of it, on one line: of a
    /// text they pasted, or that stands in the address of a page, there can be more. (To an AI service it
    /// goes with [`AiPrompt::text`](crate::ai::AiPrompt::text), as they see it too.)
    pub fn target(&self, id: ProviderId, query: &str) -> Result<LaunchTarget, LaunchRefused> {
        let spec = self.get(id).ok_or(LaunchRefused::NotOffered(id))?;
        let query = one_line(&seen(query));
        if query.is_empty() {
            return Err(LaunchRefused::Nothing);
        }
        match (&spec.kind, spec.ai()) {
            (ProviderKind::WebSearch { template }, _) => template
                .address(&query)
                .map(LaunchTarget::Results)
                .map_err(LaunchRefused::Address),
            (_, Some(service)) => Ok(LaunchTarget::Ask(service)),
            (_, None) => Err(LaunchRefused::NotOffered(id)),
        }
    }

    /// Why `launch` opens nothing, when one of its services cannot be asked: known before it is made.
    pub fn refusal(&self, launch: &ProviderLaunch) -> Option<LaunchRefused> {
        let mut services = launch.providers.iter();
        services.find_map(|id| self.target(*id, &launch.query).err())
    }

    /// Who gets the query of `launch`, as the user reads it before they ask: "Searches Google and asks
    /// Claude, over the internet". Of each AI service it says where that goes, and of a search when that
    /// is on this computer.
    pub fn who(&self, launch: &ProviderLaunch) -> String {
        // Those that are asked in the same way stand together, the searches first.
        let mut groups: Vec<(ProviderClass, &str, Vec<&str>)> = Vec::new();
        let is_search = |id: &&ProviderId| id.class() == ProviderClass::Web;
        let (searches, ais): (Vec<&ProviderId>, Vec<_>) =
            launch.providers.iter().partition(is_search);
        for id in searches.into_iter().chain(ais) {
            let way = self.get(*id).map_or("", ProviderSpec::way);
            let (name, class, way) = match id.class() {
                ProviderClass::Web => {
                    let way = if way == way_of(true) { way } else { "" };
                    (id.searched(), ProviderClass::Web, way)
                }
                _ => (id.name(), ProviderClass::CloudAi, way),
            };
            match groups.iter_mut().find(|(c, w, _)| (*c, *w) == (class, way)) {
                Some((_, _, names)) => names.push(name),
                None => groups.push((class, way, vec![name])),
            }
        }
        let mut says = String::new();
        let mut before = None;
        for (class, way, names) in groups {
            says.push_str(match before {
                None => "",
                Some((_, "")) => " and ",
                Some(_) => ", and ",
            });
            if before.is_none_or(|(c, _)| c != class) {
                says.push_str(match class {
                    ProviderClass::Web => "searches ",
                    _ => "asks ",
                });
            }
            if let Some((last, others)) = names.split_last() {
                if !others.is_empty() {
                    says.push_str(&format!("{} and ", others.join(", ")));
                }
                says.push_str(last);
            }
            if !way.is_empty() {
                says.push_str(&format!(", {way}"));
            }
            before = Some((class, way));
        }
        match says.get(..1) {
            Some(first) => format!("{}{}", first.to_uppercase(), &says[1..]),
            None => says,
        }
    }

    /// The web search whose results are at `address`, and the query they are for: what
    /// [`ProviderRegistry::target`] opened, or another page of the same results. Of two searches it
    /// could be, the one offered first.
    pub fn search_of(&self, address: &Address) -> Option<(ProviderId, String)> {
        self.specs().find_map(|spec| match &spec.kind {
            ProviderKind::WebSearch { template } => Some((spec.id, template.query_of(address)?)),
            ProviderKind::CloudAi { .. } | ProviderKind::LocalAi { .. } => None,
        })
    }
}

/// What a query opens at a service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchTarget {
    /// The page of a web search's results, opened as any address.
    Results(Address),
    /// A conversation with this AI service ([`crate::ai::AiConversation`]), which starts with the
    /// query.
    Ask(AiService),
}

/// Why a query opens nothing at a service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchRefused {
    /// The service is not offered: there is no address for it.
    NotOffered(ProviderId),
    /// The page of its results is not one the browser opens.
    Address(Refused),
    /// There is nothing in the query that shows.
    Nothing,
}

impl fmt::Display for LaunchRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOffered(ProviderId::Custom) => {
                write!(
                    f,
                    "there is no search of your own: set {}",
                    vars::SEARCH_URL
                )
            }
            Self::NotOffered(id) => write!(f, "{} is not offered", id.name()),
            Self::Address(e) => e.fmt(f),
            Self::Nothing => ComposerRefused::Empty.fmt(f),
        }
    }
}

impl std::error::Error for LaunchRefused {}

/// A query and the services it goes to: one to [`MAX_LAUNCH_PROVIDERS`], none twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderLaunch {
    query: String,
    providers: Vec<ProviderId>,
}

impl ProviderLaunch {
    /// `query`, which is not empty, for `services`.
    fn of(query: &str, services: &[ProviderId]) -> Result<Self, ComposerRefused> {
        let mut providers: Vec<ProviderId> = Vec::new();
        for id in services {
            if !providers.contains(id) {
                providers.push(*id);
            }
        }
        if providers.is_empty() {
            return Err(ComposerRefused::NoProvider);
        }
        if providers.len() > MAX_LAUNCH_PROVIDERS {
            return Err(ComposerRefused::TooManyProviders(providers.len()));
        }
        let max = if providers.iter().any(|p| p.class() == ProviderClass::Web) {
            MAX_SEARCH_QUERY_BYTES
        } else {
            MAX_QUERY_BYTES
        };
        // What nobody sees of it goes to nobody.
        let query = seen(query).trim().to_owned();
        if query.is_empty() {
            return Err(ComposerRefused::Empty);
        }
        if query.len() > max {
            return Err(ComposerRefused::TooLong(max));
        }
        Ok(Self { query, providers })
    }

    /// The query, which is not empty.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The services, in the order they were named.
    pub fn providers(&self) -> &[ProviderId] {
        &self.providers
    }
}

/// What typed text means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerInput {
    /// An address, opened as one typed into the URL bar.
    Open(Address),
    /// A query.
    Launch(ProviderLaunch),
}

/// Why typed text means nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerRefused {
    /// There is no query.
    Empty,
    /// No service is named or selected.
    NoProvider,
    /// More services than [`MAX_LAUNCH_PROVIDERS`].
    TooManyProviders(usize),
    /// The query is longer than its services take: how long it may be, in bytes.
    TooLong(usize),
    /// It is an address the browser does not open.
    Address(Refused),
    /// It names the services it goes to, so none can be chosen beside them.
    Named,
}

impl fmt::Display for ComposerRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("type what to look for"),
            Self::NoProvider => f.write_str("choose a search or an AI service"),
            Self::TooManyProviders(n) => write!(
                f,
                "a query goes to at most {MAX_LAUNCH_PROVIDERS} services, not {n}"
            ),
            Self::TooLong(max) => write!(f, "the query has at most {max} bytes"),
            Self::Address(e) => e.fmt(f),
            Self::Named => {
                f.write_str("what it begins with says who gets it: take that out to choose here")
            }
        }
    }
}

impl std::error::Error for ComposerRefused {}

impl ComposerInput {
    /// What `raw` means while `selected` are the services chosen.
    ///
    /// Words at its start that are a service's prefix name where the rest goes, whatever is
    /// selected; a word that only looks like one is part of the query. With no prefix, and no more
    /// than one service selected, one word that reads as an address is one ([`Address::parse`] says
    /// whether it opens). So is text that begins with a scheme and goes on after a space, unless an AI
    /// service is selected: a search is not told a URL by mistake. All else is a query.
    pub fn parse(raw: &str, selected: &[ProviderId]) -> Result<Self, ComposerRefused> {
        let (named, rest) = named(raw);
        if rest.is_empty() {
            return Err(ComposerRefused::Empty);
        }
        if named.is_empty() && is_address(rest, selected) {
            return Address::parse(rest)
                .map(Self::Open)
                .map_err(ComposerRefused::Address);
        }
        let services = if named.is_empty() { selected } else { &named };
        ProviderLaunch::of(rest, services).map(Self::Launch)
    }

    /// The query that `raw` is for the service in `selected`, when it is an address to
    /// [`ComposerInput::parse`]: what the user can have in place of that.
    pub fn instead(raw: &str, selected: &[ProviderId]) -> Option<ProviderLaunch> {
        let (named, rest) = named(raw);
        let is_one = named.is_empty() && !rest.is_empty() && is_address(rest, selected);
        ProviderLaunch::of(rest, selected).ok().filter(|_| is_one)
    }

    /// The services to show as chosen while `raw` is typed and `selected` are the ones the user chose:
    /// those that what is typed names, as they get it whatever was chosen.
    pub fn chosen(raw: &str, selected: &[ProviderId]) -> Vec<ProviderId> {
        match named(raw) {
            (named, rest) if !rest.is_empty() && !named.is_empty() => named,
            _ => selected.to_vec(),
        }
    }

    /// The services selected once the user pressed `id`, while `raw` is typed and `selected` are chosen:
    /// `id` alone, or with `add` beside the others, and without it when it was one of them. One always
    /// is. Refused when there would be too many, and when what is typed says who gets it: then nothing
    /// would show of the choice until that is changed.
    pub fn choose(
        raw: &str,
        selected: &[ProviderId],
        id: ProviderId,
        add: bool,
    ) -> Result<Vec<ProviderId>, ComposerRefused> {
        let (named, rest) = named(raw);
        if !named.is_empty() && !rest.is_empty() {
            return Err(ComposerRefused::Named);
        }
        if !add {
            return Ok(vec![id]);
        }
        let mut next = selected.to_vec();
        next.retain(|chosen| *chosen != id);
        if next.len() == selected.len() || next.is_empty() {
            next.push(id);
        }
        match next.len() {
            n if n > MAX_LAUNCH_PROVIDERS => Err(ComposerRefused::TooManyProviders(n)),
            _ => Ok(next),
        }
    }

    /// What Enter does with `raw` while `selected` are the services chosen, in two words: "Open",
    /// "Search", "Ask Claude", "Ask 3".
    pub fn verb(raw: &str, selected: &[ProviderId]) -> String {
        let (named, rest) = named(raw);
        if named.is_empty() && !rest.is_empty() && is_address(rest, selected) {
            return "Open".to_owned();
        }
        let chosen = Self::chosen(raw, selected);
        let searches = chosen.iter().all(|id| id.class() == ProviderClass::Web);
        match (&chosen[..], searches) {
            ([] | [_], true) => "Search".to_owned(),
            ([one], false) => format!("Ask {}", one.name()),
            (several, true) => format!("Search {}", several.len()),
            (several, false) => format!("Ask {}", several.len()),
        }
    }
}

/// The services that words at the start of `raw` name, none twice, and the rest of it.
fn named(raw: &str) -> (Vec<ProviderId>, &str) {
    let mut rest = raw.trim();
    let mut named = Vec::new();
    while let Some(word) = rest.split_whitespace().next()
        && let Some(id) = ProviderId::of_prefix(word)
    {
        if !named.contains(&id) {
            named.push(id);
        }
        rest = rest[word.len()..].trim_start();
    }
    (named, rest)
}

/// Whether `text`, which names no service, is an address while `selected` are the services chosen.
fn is_address(text: &str, selected: &[ProviderId]) -> bool {
    let is_a_word = text.split_whitespace().nth(1).is_none();
    let search = selected.iter().all(|id| id.class() == ProviderClass::Web);
    selected.len() <= 1 && (is_a_word || search) && reads_as_address(text)
}

/// Whether `text` reads as an address, not as something to look for: its first word has a scheme
/// with `//` (what follows a space may be the rest of a URL, which no search is told), or it is one
/// word that starts with a host. A host is one of this computer, an IPv4 address (one that starts
/// with 0 and has no port is a version), a name with a dot whose last part is letters
/// (`shop.test`, not `1.100`), or, with a port and a slash after it, any name that has a letter
/// (`printer:631/`, not `john3:16`).
fn reads_as_address(text: &str) -> bool {
    let first = text.split_whitespace().next().unwrap_or("");
    if first.contains("://") {
        return true;
    }
    if first != text {
        return false;
    }
    let authority = text.split(['/', '?', '#']).next().unwrap_or("");
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !authority.ends_with(']') => (h, Some(p)),
        _ => (authority, None),
    };
    if port.is_some_and(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    let host = host.to_ascii_lowercase();
    if rweb_runtime::nav::is_loopback_host(&host) {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return port.is_some() || ip.octets()[0] != 0;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let named = labels
        .iter()
        .all(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    let last = labels.last().copied().unwrap_or("");
    let site = labels.len() > 1
        && (last.len() > 1 && last.bytes().all(|b| b.is_ascii_alphabetic())
            || last.starts_with("xn--"));
    let with_port = port.is_some()
        && text[authority.len()..].starts_with('/')
        && host.contains(|c: char| c.is_ascii_alphabetic());
    named && (site || with_port)
}

/// A service's key. Its text is read where a request is made and shown nowhere.
pub struct Secret(String);

impl Secret {
    /// The key `text`, without the white space around it.
    pub fn new(text: &str) -> Self {
        Self(text.trim().to_owned())
    }

    /// Its text, when a request can carry it: visible ASCII, and some.
    pub(crate) fn text(&self) -> Option<&str> {
        (!self.0.is_empty() && self.0.bytes().all(|b| b.is_ascii_graphic())).then_some(&self.0)
    }

    /// `text` with an ellipsis for each place where all of the key is, and apart from that the end of it that
    /// the key can begin with. The key is there too when characters stand between its own that nobody sees, or
    /// that only say how Markdown has them drawn: what is drawn of it, and what is told of it, is the key.
    pub(crate) fn cut_out_of<'a>(&self, text: &'a str) -> (String, &'a str) {
        let mut told = String::with_capacity(text.len());
        let mut left = text;
        while let Some(first) = left.chars().next() {
            match self.is_at_the_start_of(left) {
                Found::Whole(end) => {
                    told.push('…');
                    left = &left[end..];
                }
                Found::Begun => return (told, left),
                Found::Nothing => {
                    told.push(first);
                    left = &left[first.len_utf8()..];
                }
            }
        }
        (told, left)
    }

    fn is_at_the_start_of(&self, text: &str) -> Found {
        let mut key = self.0.chars().peekable();
        let is_drawn =
            |c| !(is_unseen(c) || is_joiner(c) || matches!(c, '*' | '_' | '`' | '~' | '\\'));
        for (at, c) in text.char_indices() {
            if key.next_if_eq(&c).is_some() {
                if key.peek().is_none() {
                    return Found::Whole(at + c.len_utf8());
                }
            } else if at == 0 || is_drawn(c) {
                return Found::Nothing;
            }
        }
        Found::Begun
    }

    /// `text` with an ellipsis for each word that has a part of the key in it: a service that does
    /// not take a key may write its start and its end.
    pub(crate) fn taken_out_of(&self, text: &str) -> String {
        let key = self.0.as_bytes();
        if key.is_empty() {
            return text.to_owned();
        }
        let part = key.len().min(MIN_KEY_PART);
        let parts: BTreeSet<&[u8]> = key.windows(part).collect();
        text.split_inclusive(char::is_whitespace)
            .map(|word| {
                if word.as_bytes().windows(part).any(|w| parts.contains(w)) {
                    let space = word.trim_end().len();
                    format!("…{}", &word[space..])
                } else {
                    word.to_owned()
                }
            })
            .collect()
    }
}

/// How much of a key a text begins with.
enum Found {
    /// All of it, up to this byte of the text.
    Whole(usize),
    /// Its start, and there is no more of the text.
    Begun,
    /// None of it.
    Nothing,
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// Where keys are kept. The browser asks for one when it makes a request that needs it, and to tell the
/// user that it is missing.
pub trait SecretLookup {
    /// The key called `name` ([`ProviderKind::CloudAi`]'s), if there is one.
    fn secret(&self, name: &str) -> Option<Secret>;
}

/// The keys in the process's environment.
#[derive(Clone, Copy, Debug, Default)]
pub struct EnvSecrets;

impl SecretLookup for EnvSecrets {
    fn secret(&self, name: &str) -> Option<Secret> {
        std::env::var(name).ok().map(|v| Secret::new(&v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProviderId::{ChatGpt, Claude, Custom, DuckDuckGo, Gemini, Google, Kagi, Local};

    fn launch(raw: &str, selected: &[ProviderId]) -> (String, Vec<ProviderId>) {
        match ComposerInput::parse(raw, selected) {
            Ok(ComposerInput::Launch(l)) => (l.query().to_owned(), l.providers().to_vec()),
            other => panic!("{raw}: {other:?}"),
        }
    }

    fn configured(vars: &[(&str, &str)]) -> Result<ProviderRegistry, ConfigError> {
        ProviderRegistry::configured(&|name| {
            vars.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| (*v).to_owned())
        })
    }

    #[test]
    fn a_prefix_names_the_service_whatever_is_selected() {
        for (raw, id) in [
            ("!kagi tide tables", Kagi),
            ("!g tide tables", Google),
            ("!ddg tide tables", DuckDuckGo),
            ("!search tide tables", Custom),
            ("@claude tide tables", Claude),
            ("@gemini tide tables", Gemini),
            ("@gpt tide tables", ChatGpt),
            ("  @LOCAL   tide tables ", Local),
        ] {
            assert_eq!(
                launch(raw, &[Google, Claude]),
                ("tide tables".into(), vec![id]),
                "{raw}"
            );
        }
        // Several, none twice.
        assert_eq!(
            launch("@claude @gemini\t@claude why", &[]),
            ("why".into(), vec![Claude, Gemini])
        );
        // A word that only looks like one, or is not at the start, is what is asked.
        assert_eq!(
            launch("@property in python", &[Local]),
            ("@property in python".into(), vec![Local])
        );
        assert_eq!(
            launch("@claudette who", &[Google]),
            ("@claudette who".into(), vec![Google])
        );
        assert_eq!(
            launch("who is @claude", &[Google]),
            ("who is @claude".into(), vec![Google])
        );
        // A prefix takes what follows as a query even when it reads as an address.
        assert_eq!(
            launch("@claude https://shop.test/", &[]),
            ("https://shop.test/".into(), vec![Claude])
        );
    }

    #[test]
    fn an_address_opens_when_no_more_than_one_service_is_selected() {
        for (raw, url) in [
            (
                "https://shop.test/orders?x=1",
                "https://shop.test/orders?x=1",
            ),
            ("shop.test/handbook", "https://shop.test/handbook"),
            ("shop.test", "https://shop.test/"),
            ("localhost:3000/orders", "http://localhost:3000/orders"),
            ("127.0.0.1:3000", "http://127.0.0.1:3000/"),
            ("[::1]:8080/x", "http://[::1]:8080/x"),
            ("192.168.1.10/status", "https://192.168.1.10/status"),
            ("0.0.0.0:3000", "https://0.0.0.0:3000/"),
            ("printer:631/jobs", "https://printer:631/jobs"),
            ("printer2:631/", "https://printer2:631/"),
            ("shop.test:8443", "https://shop.test:8443/"),
            ("xn--bcher-kva.xn--p1ai", "https://xn--bcher-kva.xn--p1ai/"),
        ] {
            for selected in [&[][..], &[Google], &[Claude]] {
                match ComposerInput::parse(raw, selected) {
                    Ok(ComposerInput::Open(a)) => assert_eq!(a.url(), url),
                    other => panic!("{raw}: {other:?}"),
                }
            }
            // Several services were chosen for what is typed.
            assert_eq!(launch(raw, &[Google, Claude]).0, raw);
            // With more words after it, it is asked, and looked for as long as it is no URL.
            let question = format!("{raw} is what?");
            assert_eq!(launch(&question, &[Claude]).0, question);
            if !raw.contains("://") {
                assert_eq!(launch(&question, &[Google]).0, question);
            }
        }
        for query in [
            "and/or",
            "1.100",
            "3.14",
            "a.b",
            "mail@shop.test",
            "...",
            "what:is",
            "what:is/that",
            "16:9",
            "10:30",
            "24:7/365",
            "3.5:1",
            "john3:16",
            "john3:16?",
            "isbn:9780131103627",
            "0.13.6.1",
            "1.2.3.4.5",
            "shop. test",
            "rust 1.100",
            "localhost is what",
        ] {
            assert_eq!(launch(query, &[Google]).0, query);
        }
        // One the browser does not open says why, and is not sent to a search.
        for bad in [
            "http://example.com/",
            "file:///etc/passwd",
            "ftp://shop.test",
            "https://shop.test/a b?token=s",
            "https://shop.test/a\n?token=s",
        ] {
            assert!(
                matches!(
                    ComposerInput::parse(bad, &[Google]),
                    Err(ComposerRefused::Address(_))
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn what_reads_as_an_address_can_be_asked_all_the_same() {
        let instead = |raw: &str, selected: &[ProviderId]| {
            let launch = ComposerInput::instead(raw, selected)?;
            Some((launch.query().to_owned(), launch.providers().to_vec()))
        };
        let to = |query: &str, id| Some((query.to_owned(), vec![id]));
        assert_eq!(
            instead(" main.rs ", &[DuckDuckGo]),
            to("main.rs", DuckDuckGo)
        );
        assert_eq!(instead("main.rs", &[Claude]), to("main.rs", Claude));
        // One that does not open, too.
        for bad in ["http://example.com/", "https://shop.test/a b?token=s"] {
            assert_eq!(instead(bad, &[Google]), to(bad, Google));
        }
        // Not where that is what Enter does.
        for (raw, selected) in [
            ("tides", &[Google][..]),
            ("main.rs is what?", &[Claude]),
            ("main.rs", &[Google, Claude]),
            ("!g main.rs", &[DuckDuckGo]),
            ("main.rs", &[]),
            ("", &[Google]),
        ] {
            assert_eq!(instead(raw, selected), None, "{raw}");
        }
    }

    #[test]
    fn what_a_query_may_be_is_bounded() {
        let parse = ComposerInput::parse;
        assert_eq!(parse("  ", &[Google]), Err(ComposerRefused::Empty));
        assert_eq!(parse("@claude  ", &[Google]), Err(ComposerRefused::Empty));
        assert_eq!(parse("tides", &[]), Err(ComposerRefused::NoProvider));
        assert_eq!(
            parse("tides", &[Kagi, Google, Claude, Gemini, Local]),
            Err(ComposerRefused::TooManyProviders(5))
        );
        assert_eq!(
            launch("tides", &[Kagi, Google, Claude, Gemini, Kagi])
                .1
                .len(),
            4
        );
        let long = "é ".repeat(MAX_SEARCH_QUERY_BYTES / 3);
        assert!(long.trim().len() <= MAX_SEARCH_QUERY_BYTES);
        let longer = "a".repeat(MAX_SEARCH_QUERY_BYTES + 1);
        assert_eq!(
            parse(&longer, &[Claude, Google]),
            Err(ComposerRefused::TooLong(MAX_SEARCH_QUERY_BYTES))
        );
        assert_eq!(launch(&longer, &[Claude]).0, longer);
        assert_eq!(
            parse(&"a".repeat(MAX_QUERY_BYTES + 1), &[Claude]),
            Err(ComposerRefused::TooLong(MAX_QUERY_BYTES))
        );
    }

    #[test]
    fn what_shows_as_chosen_is_who_gets_it() {
        let two = [Google, Claude];
        for (raw, selected, chosen, verb) in [
            // What means nothing yet leaves the choice as it is.
            ("", &[Google][..], &[Google][..], "Search"),
            ("", &[Claude], &[Claude], "Ask Claude"),
            ("@gpt", &two, &two, "Ask 2"),
            ("tides", &two, &two, "Ask 2"),
            ("tides", &[Kagi, Google], &[Kagi, Google], "Search 2"),
            // A prefix goes before it.
            ("@gpt @local @gpt tides", &two, &[ChatGpt, Local], "Ask 2"),
            ("!g shop.test", &[Claude], &[Google], "Search"),
            // An address opens, whichever one is chosen, and is asked of several.
            ("shop.test", &[Google], &[Google], "Open"),
            ("shop.test", &[Claude], &[Claude], "Open"),
            ("http://shop.test", &[Claude], &[Claude], "Open"),
            ("shop.test", &two, &two, "Ask 2"),
        ] {
            assert_eq!(ComposerInput::chosen(raw, selected), chosen, "{raw}");
            assert_eq!(ComposerInput::verb(raw, selected), verb, "{raw}");
            if let Ok(ComposerInput::Launch(launch)) = ComposerInput::parse(raw, selected) {
                assert_eq!(launch.providers(), chosen, "{raw}");
            }
        }
    }

    #[test]
    fn a_press_chooses_a_service_alone_or_adds_it() {
        let choose = ComposerInput::choose;
        for raw in ["", "tides", "shop.test"] {
            assert_eq!(choose(raw, &[Google], Claude, false), Ok(vec![Claude]));
            assert_eq!(
                choose(raw, &[Google, Claude], Claude, false),
                Ok(vec![Claude])
            );
            // Beside the others, in the order they were chosen, or without it.
            assert_eq!(
                choose(raw, &[Google], Claude, true),
                Ok(vec![Google, Claude])
            );
            assert_eq!(
                choose(raw, &[Google, Claude, Local], Claude, true),
                Ok(vec![Google, Local])
            );
            // One always is.
            assert_eq!(choose(raw, &[Google], Google, true), Ok(vec![Google]));
            // No more than a query goes to.
            let four = [Google, Claude, Gemini, ChatGpt];
            let refused = choose(raw, &four, Local, true).expect_err("a fifth");
            assert_eq!(
                refused.to_string(),
                "a query goes to at most 4 services, not 5"
            );
            assert_eq!(choose(raw, &four, Local, false), Ok(vec![Local]));
        }
        // What is typed says who gets it, so nothing would show of a choice.
        for (id, add) in [(Gemini, false), (Claude, true)] {
            let refused = choose("@claude tides", &[Google], id, add);
            assert_eq!(refused, Err(ComposerRefused::Named), "{id:?}");
        }
        assert_eq!(choose("@claude", &[Google], Kagi, false), Ok(vec![Kagi]));
    }

    #[test]
    fn who_gets_a_query_is_one_sentence() {
        let own = with_search("http://127.0.0.1:4000/find?q={q}");
        let far = with_search("https://find.test/?q={q}");
        let default = ProviderRegistry::default();
        for (registry, services, who) in [
            (&default, &[DuckDuckGo][..], "Searches DuckDuckGo"),
            (&default, &[Claude], "Asks Claude, over the internet"),
            (&default, &[Local], "Asks Local, on this computer"),
            (
                &default,
                &[Claude, Kagi, Local, Google],
                "Searches Kagi and Google and asks Claude, over the internet, and Local, on this computer",
            ),
            (
                &default,
                &[Claude, Gemini, ChatGpt],
                "Asks Claude, Gemini and ChatGPT, over the internet",
            ),
            (
                &own,
                &[Custom, Kagi, Claude],
                "Searches with your own search, on this computer, and Kagi and asks Claude, over the internet",
            ),
            (&far, &[Custom], "Searches with your own search"),
        ] {
            let launch = ProviderLaunch::of("tides", services).expect("a launch");
            assert_eq!(registry.who(&launch), who);
        }
    }

    #[test]
    fn a_service_says_what_it_needs_and_where_what_it_is_asked_goes() {
        struct Has(&'static str);
        impl SecretLookup for Has {
            fn secret(&self, name: &str) -> Option<Secret> {
                assert_eq!(name, "ANTHROPIC_API_KEY");
                (!self.0.is_empty()).then(|| Secret::new(self.0))
            }
        }
        let own = |url: &str| configured(&[("RWEB_SEARCH_URL", url)]).unwrap();
        let registry = own("https://search.test/?q={q}");
        let ai = |id| registry.get(id).and_then(ProviderSpec::ai).unwrap();
        let lacks = |id, key| ai(id).lacks(&Has(key));
        let set = "needs a key: set ANTHROPIC_API_KEY";
        assert_eq!(lacks(Claude, "").as_deref(), Some(set));
        let not_one = "needs a key: what ANTHROPIC_API_KEY holds is not one";
        assert_eq!(lacks(Claude, "a key").as_deref(), Some(not_one));
        assert_eq!(lacks(Claude, "key"), None);
        // One that takes none is asked with none, and nothing is looked up.
        assert_eq!(lacks(Local, "key"), None);
        assert!(matches!(ai(Local).find_key(&Has("key")), Ok(None)));

        let way = |registry: &ProviderRegistry, id| registry.get(id).unwrap().way();
        for id in [Custom, DuckDuckGo, Claude] {
            assert_eq!(way(&registry, id), "over the internet", "{id:?}");
        }
        assert_eq!(way(&registry, Local), "on this computer");
        for url in [
            "http://127.0.0.1:8080/{q}",
            "https://localhost/?q={q}&pages=1",
        ] {
            assert_eq!(way(&own(url), Custom), "on this computer", "{url}");
        }
    }

    #[test]
    fn a_query_is_encoded_into_a_search_s_url() {
        let registry = ProviderRegistry::default();
        let results = |id, query: &str| match registry.target(id, query) {
            Ok(LaunchTarget::Results(a)) => a.url(),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            results(Kagi, "a b&c=d#e/f?g+é%~.-_"),
            "https://kagi.com/search?q=a%20b%26c%3Dd%23e%2Ff%3Fg%2B%C3%A9%25~.-_"
        );
        assert_eq!(results(Google, "x"), "https://www.google.com/search?q=x");
        // What nobody sees of it is not looked for, whoever put that there.
        let pasted = " felt\u{200b}\n\u{e004b}\u{e0045}\u{202e} \u{7}hats\u{200d}\u{200c} ";
        assert_eq!(
            results(Google, pasted),
            "https://www.google.com/search?q=felt%20hats"
        );
        for nothing in ["", " \n", "\u{200b}\u{e004b}\u{200d} \u{7}"] {
            for id in [Google, Claude] {
                assert_eq!(registry.target(id, nothing), Err(LaunchRefused::Nothing));
            }
        }
        assert_eq!(LaunchRefused::Nothing.to_string(), "type what to look for");
        assert_eq!(results(DuckDuckGo, "x"), "https://duckduckgo.com/?q=x");
        // The longest query opens with the longest template.
        let template = format!(
            "https://s.test/{}?q={{q}}",
            "a".repeat(MAX_TEMPLATE_BYTES - "https://s.test/?q={q}".len())
        );
        let template = SearchTemplate::parse(&template).unwrap();
        let query = "é".repeat(MAX_SEARCH_QUERY_BYTES / 2);
        assert!(template.address(&query).is_ok());
    }

    #[test]
    fn a_query_never_says_which_site_is_asked() {
        for bad in [
            "https://{q}/",
            "https://{q}.s.test/",
            "https://s.test{q}/",
            "https://s.test:{q}/",
            "{q}",
            "https://s.test/",
            "https://s.test/{q}?again={q}",
            "https://s.test/#{q}",
            "http://s.test/?q={q}",
            "javascript:{q}",
            "",
        ] {
            assert!(SearchTemplate::parse(bad).is_err(), "{bad}");
        }
        let long = format!("https://s.test/{{q}}{}", "a".repeat(MAX_TEMPLATE_BYTES));
        assert!(SearchTemplate::parse(&long).is_err());
        let own = SearchTemplate::parse("http://127.0.0.1:4000/search/{q}").unwrap();
        assert_eq!(
            own.address("../x@y").unwrap().url(),
            "http://127.0.0.1:4000/search/..%2Fx%40y"
        );
    }

    /// The search of `registry` whose results are at `url`.
    fn search_of(registry: &ProviderRegistry, url: &str) -> Option<(ProviderId, String)> {
        registry.search_of(&Address::parse(url).unwrap())
    }

    /// The services with a search of the user's own at `url`.
    fn with_search(url: &str) -> ProviderRegistry {
        configured(&[(vars::SEARCH_URL, url)]).unwrap()
    }

    #[test]
    fn a_results_page_is_known_by_its_address() {
        let registry = ProviderRegistry::default();
        let own = with_search("https://S.test/find?lang=en&q={q}&n=10#results");
        let path = with_search("http://127.0.0.1:4000/find/{q}/all");
        let last = with_search("https://s.test/find/{q}");
        let within = with_search("https://s.test/?q={q}+site:docs.test");
        for (registry, url, id, query) in [
            (&registry, "https://kagi.com/search?q=tide", Kagi, "tide"),
            // The browser writes a space as `%20`, and a form as `+`.
            (
                &registry,
                "https://www.google.com/search?q=high%20tide",
                Google,
                "high tide",
            ),
            (
                &registry,
                "https://www.google.com/search?q=1%2B1+%c3%a9",
                Google,
                "1+1 é",
            ),
            // Another page of the same results, and a part of it.
            (
                &registry,
                "https://www.google.com/search?q=and/or?&start=10&hl=en",
                Google,
                "and/or?",
            ),
            (
                &registry,
                "HTTPS://DuckDuckGo.com:443?q=tide&ia=web#more",
                DuckDuckGo,
                "tide",
            ),
            // One of the user's own.
            (
                &own,
                "https://s.test/find?lang=en&q=tide&n=10",
                Custom,
                "tide",
            ),
            (
                &own,
                "https://s.test/find?lang=en&q=tide&n=10&page=2",
                Custom,
                "tide",
            ),
            (&own, "https://duckduckgo.com/?q=tide", DuckDuckGo, "tide"),
            // In a path a `+` is one.
            (
                &path,
                "http://127.0.0.1:4000/find/1+1%2F2/all",
                Custom,
                "1+1/2",
            ),
            (
                &path,
                "http://127.0.0.1:4000/find/tide/all?page=2",
                Custom,
                "tide",
            ),
            (&last, "https://s.test/find/tide?page=2", Custom, "tide"),
            (
                &within,
                "https://s.test/?q=high%20tide+site:docs.test&page=2",
                Custom,
                "high tide",
            ),
        ] {
            assert_eq!(
                search_of(registry, url),
                Some((id, query.to_owned())),
                "{url}"
            );
        }
        // Whoever made the address, a host has no case.
        let typed = Address {
            origin: "https://Kagi.com".into(),
            path: "/search?q=tide".into(),
        };
        assert_eq!(registry.search_of(&typed), Some((Kagi, "tide".to_owned())));
        for (registry, url) in [
            // Another place, or another way to it.
            (&registry, "https://shop.test/search?q=tide"),
            (&registry, "https://www.kagi.com/search?q=tide"),
            (&registry, "https://kagi.com:8443/search?q=tide"),
            (&registry, "http://localhost/search?q=tide"),
            (&registry, "https://kagi.com/images?q=tide"),
            (&registry, "https://kagi.com/search"),
            (&registry, "https://kagi.com/search?query=tide"),
            (&registry, "https://kagi.com/search?x=1#?q=tide"),
            (&own, "https://s.test/find?lang=de&q=tide&n=10"),
            (&own, "https://s.test/find?lang=en&q=tide"),
            (&own, "https://s.test/find?lang=en&q=tide&n=100"),
            (&path, "http://127.0.0.1:4000/find/tide/all/2"),
            (&path, "http://127.0.0.1:4000/find/tide/2/all"),
            (&path, "http://127.0.0.1:4000/find/tide"),
            (&last, "https://s.test/find/tide/2"),
            (&within, "https://s.test/?q=tide"),
            // No query.
            (&registry, "https://kagi.com/search?q="),
            (&registry, "https://kagi.com/search?q=&page=2"),
            (&last, "https://s.test/find/"),
            (&within, "https://s.test/?q=+site:docs.test"),
            // It is no text: not UTF-8, or not encoded as a URL is.
            (&registry, "https://kagi.com/search?q=%E9"),
            (&registry, "https://kagi.com/search?q=%C3"),
            (&registry, "https://kagi.com/search?q=100%"),
            (&registry, "https://kagi.com/search?q=%4"),
            (&registry, "https://kagi.com/search?q=%+1"),
            (&registry, "https://kagi.com/search?q=%zz"),
        ] {
            assert_eq!(search_of(registry, url), None, "{url}");
        }
        // Two could have made it: the first of those offered.
        let twice = with_search("https://kagi.com/search?q={q}");
        assert_eq!(
            search_of(&twice, "https://kagi.com/search?q=tide"),
            Some((Kagi, "tide".to_owned()))
        );
    }

    #[test]
    fn every_query_is_read_from_the_address_it_gave() {
        let queries = [
            " ",
            "+",
            "a b",
            " a+b ",
            "100%",
            "%41",
            "%",
            "a&q=b&",
            "=",
            "#a?b/c",
            "../x@y",
            "//",
            "{q}",
            "é€😀\u{10FFFF}",
            "\0\t\r\n\u{7f}\u{202e}",
            "&n=10",
            "site:docs.test",
            "all",
            &"é".repeat(MAX_SEARCH_QUERY_BYTES / 2),
        ];
        for url in [
            "https://s.test/find?q={q}",
            "https://s.test?{q}",
            "s.test/find?lang=en&q={q}&n=10#top",
            "https://S.test:8443/find?q=\"{q}\"+site:docs.test",
            "https://s.test/{q}",
            "http://127.0.0.1:4000/find/{q}/all?n=10",
            "https://s.test/find/{q}41.html",
        ] {
            let registry = with_search(url);
            for (id, query) in registry
                .specs()
                .filter(|s| s.id.class() == ProviderClass::Web)
                .flat_map(|s| queries.map(|q| (s.id, q)))
            {
                let ProviderKind::WebSearch { template } = registry.get(id).unwrap().kind() else {
                    panic!("{url}")
                };
                let address = template.address(query).unwrap();
                assert_eq!(
                    registry.search_of(&address),
                    Some((id, query.to_owned())),
                    "{address}"
                );
            }
        }
    }

    #[test]
    fn a_key_goes_over_https_or_stays_on_this_machine() {
        for good in [
            "https://ai.test/v1",
            "http://127.0.0.1:1/v1",
            "http://[::1]:1/",
        ] {
            assert_eq!(Endpoint::parse(good).unwrap().url(), good);
        }
        for bad in [
            "http://ai.test/v1",
            "ws://ai.test/",
            "ai.test",
            "https://k@ai.test/",
        ] {
            assert!(Endpoint::parse(bad).is_err(), "{bad}");
        }
        // The service of this computer is on it.
        let local = |url: &str| {
            ProviderSpec::new(
                Local,
                ProviderKind::LocalAi {
                    endpoint: Endpoint::parse(url).unwrap(),
                    model: "m".into(),
                },
            )
        };
        assert!(local("http://localhost:8080/v1/chat/completions").is_ok());
        assert!(local("https://ai.test/v1/chat/completions").is_err());
        // And no other takes its place: what is said of a service follows from which it is.
        let kind = local("http://localhost:1/").unwrap().kind().clone();
        assert!(ProviderSpec::new(Claude, kind).is_err());
    }

    #[test]
    fn the_defaults_offer_every_service_but_one_s_own_search() {
        let registry = ProviderRegistry::default();
        let ids: Vec<_> = registry.specs().map(ProviderSpec::id).collect();
        assert_eq!(
            ids,
            [Kagi, Google, DuckDuckGo, Claude, Gemini, ChatGpt, Local]
        );
        assert_eq!((registry.search(), registry.ai()), (DuckDuckGo, Local));
        assert_eq!(
            registry.target(Custom, "x"),
            Err(LaunchRefused::NotOffered(Custom))
        );
        for (raw, refused) in [
            ("@claude !kagi x", None),
            ("!g !search x", Some(LaunchRefused::NotOffered(Custom))),
        ] {
            let Ok(ComposerInput::Launch(launch)) = ComposerInput::parse(raw, &[]) else {
                panic!("{raw}");
            };
            assert_eq!(registry.refusal(&launch), refused, "{raw}");
        }
        for (id, model, stays) in [
            (Claude, models::CLAUDE, false),
            (Gemini, models::GEMINI, false),
            (ChatGpt, models::CHATGPT, false),
            (Local, models::LOCAL, true),
        ] {
            let service = registry.get(id).unwrap().ai().unwrap();
            assert_eq!((service.model(), service.stays_here()), (model, stays));
            let way = ["over the internet", "on this computer"][usize::from(stays)];
            assert_eq!(service.way(), way);
        }
        assert_eq!(registry.get(Kagi).unwrap().ai(), None);
    }

    #[test]
    fn the_user_chooses_another_search_model_or_service() {
        let registry = configured(&[
            (vars::SEARCH_URL, " http://127.0.0.1:4000/find?q={q} "),
            (vars::CLAUDE_MODEL, "claude-sonnet-5-6"),
            (vars::GEMINI_MODEL, ""),
            (vars::LOCAL_MODEL, "hf.co/org/model:Q4"),
            (vars::LOCAL_URL, "http://localhost:8080/v1/chat/completions"),
            (vars::AI, "Claude"),
        ])
        .unwrap();
        assert_eq!((registry.search(), registry.ai()), (Custom, Claude));
        let Ok(LaunchTarget::Results(address)) = registry.target(Custom, "a b") else {
            panic!()
        };
        assert_eq!(address.url(), "http://127.0.0.1:4000/find?q=a%20b");
        let model = |id| registry.get(id).unwrap().ai().unwrap().model;
        assert_eq!(model(Claude), "claude-sonnet-5-6");
        assert_eq!(model(Gemini), models::GEMINI);
        assert_eq!(model(Local), "hf.co/org/model:Q4");
        // One that cannot be used says which it is.
        for (var, value) in [
            (vars::SEARCH_URL, "https://s.test/"),
            (vars::CLAUDE_MODEL, "a model"),
            (vars::CLAUDE_MODEL, &"a".repeat(MAX_MODEL_BYTES + 1)),
            (vars::GEMINI_MODEL, "é"),
            (vars::CHATGPT_MODEL, "a\nb"),
            (vars::LOCAL_MODEL, "a b"),
            (vars::LOCAL_URL, "https://ai.test/v1"),
            (vars::AI, "google"),
        ] {
            let e = configured(&[(var, value)]).unwrap_err();
            assert!(e.0.starts_with(&format!("{var}: ")), "{e}");
        }
    }

    #[test]
    fn a_configuration_that_cannot_be_used_is_told_without_its_secrets() {
        let search = |url: &str| (vars::SEARCH_URL, url.to_owned());
        let local = |url: &str| (vars::LOCAL_URL, url.to_owned());
        for ((var, url), why) in [
            (
                search("http://s.test/find?token=SECRET&q={q}"),
                "`http://s.test` is plain HTTP",
            ),
            (
                search("https://me:SECRET@s.test/find?q={q}"),
                "a user name or password",
            ),
            (
                search("me:SECRET@s.test/find?q={q}"),
                "is not an http(s) URL",
            ),
            (
                search("SECRET@s.test/find?q={q}"),
                "a user name or password",
            ),
            (
                search("https://s.test/find?token=SECRET&q=%s"),
                "has `{q}` once",
            ),
            (search("https://s.test:0/SECRET?q={q}"), "has a bad port"),
            (search("SECRET:{q}"), "is not an http(s) URL"),
            (
                search("https://{q}.s.test/SECRET"),
                "goes in the path or the query",
            ),
            (
                local("http://me:SECRET@127.0.0.1:1/v1"),
                "a user name or password",
            ),
            (
                local("http://ai.test:81/v1?key=SECRET"),
                "`http://ai.test:81` is plain HTTP",
            ),
            (
                local("https://ai.test:81/SECRET?key=SECRET"),
                "`ai.test:81` is not on this",
            ),
            (local("127.0.0.1:1/v1?key=SECRET"), "is not an http(s) URL"),
            (local("http://127.0.0.1:1/v1?key=SECRET\\"), "a backslash"),
        ] {
            let e = configured(&[(var, &url)]).unwrap_err().to_string();
            assert!(
                e.starts_with(&format!("{var}: ")) && e.contains(why),
                "{url}: {e}"
            );
            assert!(!e.contains("SECRET"), "{e}");
        }
    }

    #[test]
    fn a_key_is_never_shown() {
        let key = Secret::new(" key-1234 \n");
        assert_eq!(key.text(), Some("key-1234"));
        assert_eq!(format!("{key:?}"), "Secret(..)");
        assert_eq!(key.taken_out_of("no key-1234 here"), "no … here");
        // Nor a part of it, which a service may write of one it does not take.
        for (said, shown) in [
            ("no key-***\n", "no …\n"),
            ("(***1234), 123", "… 123"),
            ("a key: 12-34", "a key: 12-34"),
        ] {
            assert_eq!(key.taken_out_of(said), shown);
        }
        assert_eq!(Secret::new("abc").taken_out_of("abc ab"), "… ab");
        // One a header cannot carry is none.
        for bad in ["", "  ", "a b", "a\nb", "é"] {
            assert_eq!(Secret::new(bad).text(), None, "{bad:?}");
        }
        assert_eq!(Secret::new("").taken_out_of("as it was"), "as it was");
    }
}
