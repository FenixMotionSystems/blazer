//! Browser notices that survive a closed tab (Web Push, RFC 8030/8291/8188).
//!
//! The page can announce a session that needs its person while the tab is open
//! (`web/src/lib/notifications.ts`). With the tab closed only the server can
//! reach them, and this module is that half: the VAPID pair, the subscriptions
//! the browsers handed over, the presence that keeps the server quiet for the
//! session somebody is looking at and remembers which browser opened it, and
//! the decision of when to push and to whom.
//!
//! A subscription is one browser, not one person: Blazer has a single person
//! and usually several browsers. A notice about a session goes to the browser
//! that opened it; a session no browser opened (a TUI remote session, a coder
//! job) is announced to every browser.
//!
//! Nothing here is allowed to break a turn: a push that cannot be built, signed
//! or delivered is logged and counted, and the session carries on.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};
use web_push::request_builder::build_request;
use web_push::{
    ContentEncoding, SubscriptionInfo, VapidSignatureBuilder, WebPushMessageBuilder,
};

use crate::config::Config;

/// How long a "this tab has the session open and in front" note is believed.
/// The page refreshes it every 30 s; a closed tab stops refreshing, so the
/// notice comes back after this.
const PRESENCE_TTL: Duration = Duration::from_secs(45);

/// How long a permission or a question waits with nobody in front of it before
/// it is worth a notice (lote 211, from decision 6.4). Immediate would be noise
/// while the person reads the card; a minute is a turn parked too long. A
/// constant, not a preference: two clocks is one too many.
pub const ASK_GRACE: Duration = Duration::from_secs(15);

/// Who to contact about this sender, the VAPID `sub` claim. Apple's push
/// service refuses a signature without one, and Mozilla's asks for it; it
/// must be a `mailto:` or an `https:` URL. `BLAZER_VAPID_SUBJECT` overrides
/// the project page for an installation that wants its own contact.
const DEFAULT_VAPID_SUBJECT: &str = "https://github.com/FenixMotionSystems/blazer";

fn vapid_subject() -> String {
    std::env::var("BLAZER_VAPID_SUBJECT")
        .ok()
        .map(|subject| subject.trim().to_string())
        .filter(|subject| subject.starts_with("mailto:") || subject.starts_with("https://"))
        .unwrap_or_else(|| DEFAULT_VAPID_SUBJECT.to_string())
}

/// Where the VAPID pair and the subscriptions live: the server's data folder,
/// beside the session surfaces (`<storage.sessions_dir>/push`).
pub fn push_dir(config: &Config) -> PathBuf {
    PathBuf::from(&config.storage.sessions_dir).join("push")
}

// ── What a notice is about ─────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushOrigin {
    Remote,
    Chat,
    Coder,
}

impl PushOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            PushOrigin::Remote => "remote",
            PushOrigin::Chat => "chat",
            PushOrigin::Coder => "coder",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushReason {
    Permission { tool: Option<String> },
    Answer,
    Done,
}

impl PushReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            PushReason::Permission { .. } => "permission",
            PushReason::Answer => "answer",
            PushReason::Done => "done",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushEvent {
    /// The session the notice is about. Presence is keyed by it.
    pub session_id: String,
    /// The id a click opens: the session itself, except for a coder job, where
    /// the list and the pane are keyed by the job.
    pub open_id: String,
    pub origin: PushOrigin,
    /// The session's name, or the job's task.
    pub title: String,
    /// The computer a remote session runs on; `None` for the server's own.
    pub machine: Option<String>,
    pub reason: PushReason,
    /// The turn (or job) took `long_task_seconds` or more of wall clock. Only
    /// the caller knows when the turn started, and only the long ones are news
    /// (decision 6.4): a chat that answers in two seconds is not.
    pub long: bool,
}

impl PushEvent {
    pub fn chat(session_id: &str, title: &str, reason: PushReason) -> Self {
        Self {
            session_id: session_id.to_string(),
            open_id: session_id.to_string(),
            origin: PushOrigin::Chat,
            title: title.to_string(),
            machine: None,
            reason,
            long: false,
        }
    }

    /// Say that this turn is one of the long ones. Set by whoever started it.
    pub fn long(mut self) -> Self {
        self.long = true;
        self
    }

    pub fn remote(session_id: &str, title: &str, machine: &str, reason: PushReason) -> Self {
        Self {
            session_id: session_id.to_string(),
            open_id: session_id.to_string(),
            origin: PushOrigin::Remote,
            title: title.to_string(),
            machine: Some(machine.to_string()),
            reason,
            long: false,
        }
    }

    /// The job is what the Coder tab opens and what presence carries, so both
    /// ids are the job's.
    pub fn coder(job_id: &str, title: &str, reason: PushReason) -> Self {
        Self {
            session_id: job_id.to_string(),
            open_id: job_id.to_string(),
            origin: PushOrigin::Coder,
            title: title.to_string(),
            machine: None,
            reason,
            long: false,
        }
    }
}

/// The JSON the service worker turns into a notification. The subscription's
/// language is the one the person was using when they turned notices on: the
/// server never sees the page, so it cannot ask.
pub fn payload_for(event: &PushEvent, locale: &str) -> serde_json::Value {
    let english = locale == "en";
    let label = event
        .machine
        .as_deref()
        .map(str::trim)
        .filter(|machine| !machine.is_empty())
        .unwrap_or_else(|| event.title.trim());
    let title = if label.is_empty() {
        "Blazer".to_string()
    } else {
        format!("Blazer · {label}")
    };
    let body = match (&event.reason, english) {
        (PushReason::Permission { tool: Some(tool) }, false) => {
            format!("espera tu permiso para {}", tool.trim())
        }
        (PushReason::Permission { tool: None }, false) => "espera tu permiso".to_string(),
        (PushReason::Permission { tool: Some(tool) }, true) => {
            format!("is waiting for your permission to {}", tool.trim())
        }
        (PushReason::Permission { tool: None }, true) => {
            "is waiting for your permission".to_string()
        }
        (PushReason::Answer, false) => "espera tu respuesta".to_string(),
        (PushReason::Answer, true) => "is waiting for your answer".to_string(),
        (PushReason::Done, false) => "ha terminado".to_string(),
        (PushReason::Done, true) => "has finished".to_string(),
    };
    serde_json::json!({
        "title": title,
        "body": body,
        "session_id": event.open_id,
        "origin": event.origin.as_str(),
        "reason": event.reason.as_str(),
    })
}

// ── The VAPID pair ─────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VapidKeys {
    /// The P-256 private scalar, base64url without padding, as `web-push` takes
    /// it. Never leaves this file.
    private_key: String,
    /// The uncompressed public point, base64url: what the browser passes as
    /// `applicationServerKey`.
    pub public_key: String,
}

fn generate_vapid() -> Result<VapidKeys> {
    let mut rng = rand::rng();
    loop {
        let mut bytes = [0u8; 32];
        rng.fill_bytes(&mut bytes);
        let private_key = URL_SAFE_NO_PAD.encode(bytes);
        // Not every 32-byte string is a scalar on the curve; the parser is the
        // one that knows, so ask it instead of writing the order down here.
        let Ok(builder) = VapidSignatureBuilder::from_base64_no_sub(&private_key) else {
            continue;
        };
        return Ok(VapidKeys {
            public_key: URL_SAFE_NO_PAD.encode(builder.get_public_key()),
            private_key,
        });
    }
}

#[cfg(unix)]
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

// ── Subscriptions ──────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionKeys {
    pub p256dh: String,
    pub auth: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSubscription {
    pub endpoint: String,
    pub keys: SubscriptionKeys,
    /// `es` or `en`: the words the notice should use. Unknown values fall back
    /// to Spanish.
    #[serde(default = "default_locale")]
    pub locale: String,
}

fn default_locale() -> String {
    "es".to_string()
}

#[derive(Default, Serialize, Deserialize)]
struct StoredSubscriptions {
    #[serde(default)]
    users: BTreeMap<String, Vec<PushSubscription>>,
}

/// The images of the VAPID pair and the browsers that asked to be woken, on
/// disk in the server's data folder. Small and rarely written, so plain file IO
/// behind one lock is enough.
pub struct PushStore {
    dir: PathBuf,
}

impl PushStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn vapid_path(&self) -> PathBuf {
        self.dir.join("vapid.json")
    }

    fn subscriptions_path(&self) -> PathBuf {
        self.dir.join("subscriptions.json")
    }

    /// The pair, generated the first time and kept. A fresh pair on every start
    /// would invalidate every subscription the browsers already hold.
    pub fn vapid(&self) -> Result<VapidKeys> {
        let path = self.vapid_path();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(keys) = serde_json::from_str::<VapidKeys>(&text) {
                return Ok(keys);
            }
            warn!(
                "web push: {} is unreadable, generating a new VAPID key",
                path.display()
            );
        }
        let keys = generate_vapid()?;
        std::fs::create_dir_all(&self.dir)?;
        write_private(&path, serde_json::to_vec_pretty(&keys)?.as_slice())?;
        info!("web push: generated a VAPID key in {}", path.display());
        Ok(keys)
    }

    fn read_subscriptions(&self) -> StoredSubscriptions {
        match std::fs::read_to_string(self.subscriptions_path()) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(stored) => stored,
                Err(error) => {
                    warn!("web push: subscriptions unreadable, starting empty: {error}");
                    StoredSubscriptions::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                StoredSubscriptions::default()
            }
            Err(error) => {
                warn!("web push: subscriptions unreadable, starting empty: {error}");
                StoredSubscriptions::default()
            }
        }
    }

    fn write_subscriptions(&self, stored: &StoredSubscriptions) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        write_private(
            &self.subscriptions_path(),
            serde_json::to_vec_pretty(stored)?.as_slice(),
        )?;
        Ok(())
    }

    /// One browser, one subscription: the same endpoint given again replaces
    /// the older copy, whichever user it was stored under.
    pub fn subscribe(&self, user: &str, subscription: PushSubscription) -> Result<()> {
        let mut stored = self.read_subscriptions();
        for list in stored.users.values_mut() {
            list.retain(|entry| entry.endpoint != subscription.endpoint);
        }
        stored
            .users
            .entry(user.to_string())
            .or_default()
            .push(subscription);
        self.write_subscriptions(&stored)
    }

    pub fn unsubscribe(&self, user: &str, endpoint: &str) -> Result<bool> {
        let mut stored = self.read_subscriptions();
        let Some(list) = stored.users.get_mut(user) else {
            return Ok(false);
        };
        let before = list.len();
        list.retain(|entry| entry.endpoint != endpoint);
        let removed = list.len() != before;
        self.write_subscriptions(&stored)?;
        Ok(removed)
    }

    /// Every subscription, for delivery. One entry per browser: which of them
    /// the notice is meant for is the notifier's decision, because only it
    /// knows whose session the notice is about.
    pub fn subscriptions(&self) -> Result<Vec<PushSubscription>> {
        Ok(self
            .read_subscriptions()
            .users
            .into_values()
            .flatten()
            .collect())
    }

    /// A push service saying 404/410 means that browser is gone.
    pub fn remove_endpoint(&self, endpoint: &str) -> Result<()> {
        let mut stored = self.read_subscriptions();
        for list in stored.users.values_mut() {
            list.retain(|entry| entry.endpoint != endpoint);
        }
        self.write_subscriptions(&stored)
    }
}

// ── Presence ───────────────────────────────────────────────────────────────

/// Which tab has which session open, and which browser opened it.
///
/// Two halves, with two lifetimes. `visible` is the short one: the page
/// refreshes it every 30 s and the entry expires on its own, so a closed tab
/// stops muting the notice. `owners` is the long one, and the reason a notice
/// can pick a browser: the tab that shows a session says so, and the session
/// stays that browser's after the tab closes — which is exactly when the
/// notice is needed. A session no browser ever opened (a TUI remote session, a
/// coder job, a chat created through the API) has no owner and is announced to
/// every browser.
pub struct Presence {
    visible: Mutex<HashMap<String, Instant>>,
    owners: Mutex<HashMap<String, BTreeSet<String>>>,
    ttl: Duration,
}

/// A push endpoint is an https URL. Anything else a page sends is ignored
/// rather than remembered: a browser whose push is off sends nothing at all.
fn is_push_endpoint(endpoint: &str) -> bool {
    endpoint
        .strip_prefix("https://")
        .is_some_and(|rest| !rest.trim().is_empty())
}

impl Presence {
    pub fn new(ttl: Duration) -> Self {
        Self {
            visible: Mutex::new(HashMap::new()),
            owners: Mutex::new(HashMap::new()),
            ttl,
        }
    }

    /// «This tab is showing that session» — and, when the tab has a push
    /// subscription, «this browser opened it». Ownership does not depend on
    /// `visible`: a tab that hides still owns the session it was showing.
    pub fn set(&self, session_id: &str, visible: bool, endpoint: Option<&str>) {
        if let Some(endpoint) = endpoint.map(str::trim).filter(|e| is_push_endpoint(e)) {
            self.owners
                .lock()
                .expect("presence poisoned")
                .entry(session_id.to_string())
                .or_default()
                .insert(endpoint.to_string());
        }
        let mut seen = self.visible.lock().expect("presence poisoned");
        if visible {
            seen.insert(session_id.to_string(), Instant::now());
        } else {
            seen.remove(session_id);
        }
    }

    pub fn is_visible(&self, session_id: &str) -> bool {
        let mut seen = self.visible.lock().expect("presence poisoned");
        seen.retain(|_, at| at.elapsed() < self.ttl);
        seen.contains_key(session_id)
    }

    /// The browsers that opened this session, if any did. Empty means «nobody
    /// claimed it», not «nobody may be told».
    pub fn owners(&self, session_id: &str) -> BTreeSet<String> {
        self.owners
            .lock()
            .expect("presence poisoned")
            .get(session_id)
            .cloned()
            .unwrap_or_default()
    }

    /// A subscription the push service no longer knows: forget the sessions it
    /// owned so the map does not keep growing with dead browsers.
    pub fn forget_endpoint(&self, endpoint: &str) {
        let mut owners = self.owners.lock().expect("presence poisoned");
        owners.retain(|_, endpoints| {
            endpoints.remove(endpoint);
            !endpoints.is_empty()
        });
    }
}

// ── Sending ────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushOutcome {
    Delivered,
    /// The push service no longer knows this browser (HTTP 404/410).
    Gone,
}

#[async_trait]
pub trait PushSender: Send + Sync {
    async fn send(&self, subscription: &PushSubscription, payload: &[u8]) -> Result<PushOutcome>;
}

/// The real sender: `web-push` builds and encrypts the request (RFC 8188), and
/// the reqwest the server already uses carries it, so no second HTTP client
/// and no OpenSSL come along.
pub struct WebPushSender {
    client: reqwest::Client,
    keys: VapidKeys,
}

impl WebPushSender {
    pub fn new(keys: VapidKeys) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        Self { client, keys }
    }
}

#[async_trait]
impl PushSender for WebPushSender {
    async fn send(&self, subscription: &PushSubscription, payload: &[u8]) -> Result<PushOutcome> {
        let info = SubscriptionInfo::new(
            &subscription.endpoint,
            &subscription.keys.p256dh,
            &subscription.keys.auth,
        );
        let mut message = WebPushMessageBuilder::new(&info);
        message.set_payload(ContentEncoding::Aes128Gcm, payload);
        message.set_ttl(3600);
        let mut signature = VapidSignatureBuilder::from_base64_no_sub(&self.keys.private_key)
            .map_err(|error| anyhow!("VAPID key rejected: {error}"))?
            .add_sub_info(&info);
        let subject = vapid_subject();
        signature.add_claim("sub", subject.as_str());
        let signature = signature
            .build()
            .map_err(|error| anyhow!("VAPID signing failed: {error}"))?;
        message.set_vapid_signature(signature);
        let message = message
            .build()
            .map_err(|error| anyhow!("push message could not be built: {error}"))?;

        let request = build_request::<Vec<u8>>(message);
        let (parts, body) = request.into_parts();
        let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())?;
        let mut outgoing = self
            .client
            .request(method, parts.uri.to_string())
            .body(body);
        for (name, value) in parts.headers.iter() {
            outgoing = outgoing.header(name.as_str(), value.as_bytes());
        }
        let response = outgoing.send().await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::GONE {
            return Ok(PushOutcome::Gone);
        }
        if !status.is_success() {
            return Err(anyhow!("push service answered {status}"));
        }
        Ok(PushOutcome::Delivered)
    }
}

/// What one notice did, so a test can see the decision without a push service.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PushReport {
    pub sent: usize,
    pub gone: usize,
    pub failed: usize,
    pub skipped_visible: bool,
    /// No browser opened this session, so none was woken: the notice had no
    /// owner to belong to.
    pub skipped_unowned: bool,
    /// The person's switch does not cover this one (or is off).
    pub skipped_switched_off: bool,
}

#[derive(Clone)]
pub struct PushNotifier {
    store: Arc<PushStore>,
    presence: Arc<Presence>,
    sender: Arc<dyn PushSender>,
    /// The person's answer to «may Blazer tell me?», live: a switch flipped in
    /// Ajustes is obeyed by the next notice, without a restart.
    settings: Arc<tokio::sync::RwLock<crate::notify_settings::NotifySettings>>,
}

/// Whether the person asked to be told about this one.
///
/// The master switch decides for everything; under it, the three boxes say
/// what. The Coder box covers every job because a job is never in front of
/// anybody; permissions and questions have their own, because a permission
/// waiting blocks the whole turn; and a finished turn is only news when it
/// took long enough, which is the «chat normal no avisa nunca» of the decision
/// (6.4).
pub fn is_announced(
    settings: &crate::notify_settings::NotifySettings,
    event: &PushEvent,
) -> bool {
    if !settings.enabled {
        return false;
    }
    match (&event.origin, &event.reason) {
        (PushOrigin::Coder, _) => settings.coder,
        (_, PushReason::Permission { .. }) | (_, PushReason::Answer) => settings.permissions,
        (_, PushReason::Done) => settings.long_tasks && event.long,
    }
}

impl PushNotifier {
    pub fn new(
        store: Arc<PushStore>,
        presence: Arc<Presence>,
        sender: Arc<dyn PushSender>,
        settings: Arc<tokio::sync::RwLock<crate::notify_settings::NotifySettings>>,
    ) -> Self {
        Self {
            store,
            presence,
            sender,
            settings,
        }
    }

    /// Send one notice. Never returns an error: every way it can fail is a
    /// log line and a count, because a dead push service must not touch the
    /// session that caused the notice.
    pub async fn notify(&self, event: &PushEvent) -> PushReport {
        let mut report = PushReport::default();
        let settings = *self.settings.read().await;
        if !is_announced(&settings, event) {
            debug!(
                "web push: no switched-on category covers {:?} {:?}, not notifying",
                event.origin, event.reason
            );
            report.skipped_switched_off = true;
            return report;
        }
        if self.presence.is_visible(&event.session_id) {
            debug!(
                "web push: {} is on screen, not notifying",
                event.session_id
            );
            report.skipped_visible = true;
            return report;
        }
        let subscriptions = match self.store.subscriptions() {
            Ok(subscriptions) => subscriptions,
            Err(error) => {
                warn!("web push: subscriptions unreadable: {error}");
                report.failed += 1;
                return report;
            }
        };
        // One subscription is one browser, and the session belongs to the
        // browser that opened it. Ownership outlives the tab on purpose: the
        // notice exists for the case where that tab is closed. A session no
        // browser claimed — a remote session, a coder job, a chat nobody has
        // opened yet — belongs to nobody, and so does one whose only owner has
        // rotated its endpoint or turned notices off: it is not announced
        // anywhere. Waking a phone for a conversation it does not hold is worse
        // than a notice nobody receives, and the decision is logged either way
        // (10-12).
        let owners = self.presence.owners(&event.session_id);
        if owners.is_empty() {
            debug!(
                "web push: nobody opened {}, not notifying",
                event.session_id
            );
            report.skipped_unowned = true;
            return report;
        }
        let targets: Vec<PushSubscription> = subscriptions
            .iter()
            .filter(|subscription| owners.contains(&subscription.endpoint))
            .cloned()
            .collect();
        if targets.is_empty() {
            debug!(
                "web push: the browser that opened {} is no longer subscribed, not notifying",
                event.session_id
            );
            report.skipped_unowned = true;
            return report;
        }
        for subscription in targets {
            let payload = payload_for(event, &subscription.locale);
            let body = match serde_json::to_vec(&payload) {
                Ok(body) => body,
                Err(error) => {
                    warn!("web push: payload could not be serialised: {error}");
                    report.failed += 1;
                    continue;
                }
            };
            match self.sender.send(&subscription, &body).await {
                Ok(PushOutcome::Delivered) => report.sent += 1,
                Ok(PushOutcome::Gone) => {
                    report.gone += 1;
                    self.presence.forget_endpoint(&subscription.endpoint);
                    if let Err(error) = self.store.remove_endpoint(&subscription.endpoint) {
                        warn!("web push: could not forget a gone subscription: {error}");
                    }
                }
                Err(error) => {
                    report.failed += 1;
                    warn!("web push delivery failed: {error}");
                }
            }
        }
        report
    }

    /// How long a turn has to take to count as a long one, and whether the
    /// long ones are announced at all: a caller that knows how long something
    /// took (a remote session, whose owner is another machine) can ask.
    pub async fn counts_as_long(&self, took: std::time::Duration) -> bool {
        let settings = *self.settings.read().await;
        settings.long_tasks && took >= std::time::Duration::from_secs(settings.long_task_seconds as u64)
    }

    /// The threshold the person set, in seconds. Read by the turn loop, which
    /// knows when its turn started.
    pub async fn long_task_seconds(&self) -> u32 {
        self.settings.read().await.long_task_seconds
    }

    /// The same, after `delay`. A permission or a question is announced only
    /// when it has waited with nobody in front of it (15 s, lote 211): sleeping
    /// first and asking presence again is exactly that rule, and an ask
    /// answered in the meantime is never announced at all.
    pub fn notify_after(&self, event: PushEvent, delay: std::time::Duration) {
        let this = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = this.notify(&event).await;
        });
    }

    /// The callers are inside a turn or a socket loop: hand the sending off and
    /// carry on.
    pub fn notify_in_background(&self, event: PushEvent) {
        let this = self.clone();
        tokio::spawn(async move {
            let _ = this.notify(&event).await;
        });
    }
}

/// The server's handle: the store, the presence and the notifier wired
/// together, plus the VAPID public key the page needs.
#[derive(Clone)]
pub struct PushService {
    pub store: Arc<PushStore>,
    pub presence: Arc<Presence>,
    notifier: PushNotifier,
}

impl PushService {
    pub fn open(
        config: &Config,
        settings: Arc<tokio::sync::RwLock<crate::notify_settings::NotifySettings>>,
    ) -> Self {
        let store = Arc::new(PushStore::new(push_dir(config)));
        let presence = Arc::new(Presence::new(PRESENCE_TTL));
        let sender: Arc<dyn PushSender> = match store.vapid() {
            Ok(keys) => Arc::new(WebPushSender::new(keys)),
            Err(error) => {
                // No key, no push: the page still gets notices while open, and
                // Ajustes says the closed-tab part is unavailable.
                warn!("web push unavailable: VAPID key could not be stored: {error}");
                Arc::new(UnavailableSender)
            }
        };
        let notifier = PushNotifier::new(store.clone(), presence.clone(), sender, settings);
        Self {
            store,
            presence,
            notifier,
        }
    }

    pub fn notifier(&self) -> PushNotifier {
        self.notifier.clone()
    }

}

struct UnavailableSender;

#[async_trait]
impl PushSender for UnavailableSender {
    async fn send(&self, _subscription: &PushSubscription, _payload: &[u8]) -> Result<PushOutcome> {
        Err(anyhow!("web push is unavailable on this server"))
    }
}

// ── Endpoints ──────────────────────────────────────────────────────────────

/// `GET /api/push/config` — what the page needs to subscribe.
pub async fn config_handler(State(state): State<Arc<crate::AppState>>) -> Response {
    match state.push.store.vapid() {
        Ok(keys) => Json(serde_json::json!({ "publicKey": keys.public_key })).into_response(),
        Err(error) => {
            warn!("web push config: {error}");
            (StatusCode::SERVICE_UNAVAILABLE, "web push unavailable").into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct SubscribeRequest {
    pub endpoint: String,
    pub keys: SubscriptionKeys,
    #[serde(default)]
    pub locale: Option<String>,
}

/// `POST /api/push/subscriptions` — one browser, stored under its account.
pub async fn subscribe_handler(
    State(state): State<Arc<crate::AppState>>,
    headers: HeaderMap,
    Json(body): Json<SubscribeRequest>,
) -> Response {
    let Some(user) = crate::api_auth::user_name(&state.accounts, &headers).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let endpoint = body.endpoint.trim();
    if !endpoint.starts_with("https://")
        || body.keys.p256dh.trim().is_empty()
        || body.keys.auth.trim().is_empty()
    {
        return (StatusCode::BAD_REQUEST, "invalid push subscription").into_response();
    }
    let locale = match body.locale.as_deref() {
        Some("en") => "en",
        _ => "es",
    };
    let subscription = PushSubscription {
        endpoint: endpoint.to_string(),
        keys: body.keys,
        locale: locale.to_string(),
    };
    match state.push.store.subscribe(&user, subscription) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => {
            warn!("web push: could not store a subscription: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct UnsubscribeRequest {
    pub endpoint: String,
}

/// `DELETE /api/push/subscriptions` — this account stops being woken here.
pub async fn unsubscribe_handler(
    State(state): State<Arc<crate::AppState>>,
    headers: HeaderMap,
    Json(body): Json<UnsubscribeRequest>,
) -> Response {
    let Some(user) = crate::api_auth::user_name(&state.accounts, &headers).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    match state.push.store.unsubscribe(&user, body.endpoint.trim()) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => {
            warn!("web push: could not remove a subscription: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[derive(Deserialize)]
pub struct PresenceRequest {
    pub session_id: String,
    pub visible: bool,
    /// The browser's push endpoint, when it has one: this is what makes the
    /// session that browser's for the next notice. Absent when push is off.
    #[serde(default)]
    pub endpoint: Option<String>,
}

/// `POST /api/push/presence` — «this tab is showing that session, and this is
/// the browser it is». The server reads it to keep quiet while the session is
/// on screen and to know whose notice it is once the tab is gone; the visible
/// half expires by itself, the ownership does not.
pub async fn presence_handler(
    State(state): State<Arc<crate::AppState>>,
    headers: HeaderMap,
    Json(body): Json<PresenceRequest>,
) -> Response {
    if crate::api_auth::user_name(&state.accounts, &headers)
        .await
        .is_none()
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let session_id = body.session_id.trim();
    if session_id.is_empty() {
        return (StatusCode::BAD_REQUEST, "session_id is required").into_response();
    }
    state
        .push
        .presence
        .set(session_id, body.visible, body.endpoint.as_deref());
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Recording {
        sent: Mutex<Vec<(String, serde_json::Value)>>,
        outcome: Mutex<Result<PushOutcome, String>>,
    }

    impl Recording {
        fn new(outcome: Result<PushOutcome, String>) -> Arc<Self> {
            Arc::new(Self {
                sent: Mutex::new(Vec::new()),
                outcome: Mutex::new(outcome),
            })
        }

        fn payloads(&self) -> Vec<serde_json::Value> {
            let mut list: Vec<_> = self
                .sent
                .lock()
                .expect("recording poisoned")
                .iter()
                .map(|(_, payload)| payload.clone())
                .collect();
            list.sort_by_key(|payload| payload["body"].as_str().unwrap_or_default().len());
            list
        }

        /// The browsers that were written to, in the order they were reached.
        fn endpoints(&self) -> Vec<String> {
            self.sent
                .lock()
                .expect("recording poisoned")
                .iter()
                .map(|(endpoint, _)| endpoint.clone())
                .collect()
        }
    }

    #[async_trait]
    impl PushSender for Recording {
        async fn send(
            &self,
            subscription: &PushSubscription,
            payload: &[u8],
        ) -> Result<PushOutcome> {
            let parsed: serde_json::Value = serde_json::from_slice(payload)?;
            self.sent
                .lock()
                .expect("recording poisoned")
                .push((subscription.endpoint.clone(), parsed));
            let outcome = {
                let guard = self.outcome.lock().expect("recording poisoned");
                match &*guard {
                    Ok(outcome) => Ok(*outcome),
                    Err(error) => Err(anyhow!("{error}")),
                }
            };
            outcome
        }
    }

    fn subscription(endpoint: &str, locale: &str) -> PushSubscription {
        PushSubscription {
            endpoint: endpoint.to_string(),
            keys: SubscriptionKeys {
                p256dh: "BOr3q2h0lF9Y6Q".to_string(),
                auth: "authsecret".to_string(),
            },
            locale: locale.to_string(),
        }
    }

    /// The presence a notice is decided against, with `session` claimed by the
    /// browsers that opened it, the way the page posts it. A session nobody
    /// claimed is announced nowhere, so every test that expects a delivery has
    /// to name its browser.
    fn presence_claiming(session: &str, endpoints: &[&str]) -> Arc<Presence> {
        let presence = Arc::new(Presence::new(PRESENCE_TTL));
        for endpoint in endpoints {
            presence.set(session, true, Some(endpoint));
        }
        presence.set(session, false, None);
        presence
    }

    fn notifier(
        store: Arc<PushStore>,
        presence: Arc<Presence>,
        sender: Arc<dyn PushSender>,
    ) -> PushNotifier {
        PushNotifier::new(store, presence, sender, switched_on())
    }

    /// The switch as somebody who turned the notices ON left it: every push
    /// test below is about the delivery, not about the switch, which has its
    /// own tests.
    fn switched_on() -> Arc<tokio::sync::RwLock<crate::notify_settings::NotifySettings>> {
        Arc::new(tokio::sync::RwLock::new(crate::notify_settings::NotifySettings {
            enabled: true,
            ..Default::default()
        }))
    }

    #[test]
    fn vapid_keys_are_generated_once_and_kept() {
        let dir = tempfile::tempdir().expect("temp dir");
        let first = PushStore::new(dir.path().to_path_buf())
            .vapid()
            .expect("first key");
        let again = PushStore::new(dir.path().to_path_buf())
            .vapid()
            .expect("stored key");
        assert_eq!(first, again, "a new pair per start would void every subscription");

        let public = URL_SAFE_NO_PAD
            .decode(first.public_key.as_str())
            .expect("public key is base64url");
        assert_eq!(public.len(), 65, "an uncompressed P-256 point");
        assert_eq!(public[0], 4);

        // The stored private key must actually sign, or nothing will ever be
        // delivered.
        let info = SubscriptionInfo::new("https://push.example/abc", "p256dh", "auth");
        let signature = VapidSignatureBuilder::from_base64_no_sub(&first.private_key)
            .expect("stored key parses")
            .add_sub_info(&info)
            .build();
        assert!(signature.is_ok(), "the VAPID key must sign");
    }

    #[test]
    fn a_browser_subscribes_once_and_is_removed_by_endpoint() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = PushStore::new(dir.path().to_path_buf());
        store
            .subscribe("user", subscription("https://push.example/a", "es"))
            .expect("first subscription");
        store
            .subscribe("user", subscription("https://push.example/a", "en"))
            .expect("same endpoint again");

        let stored = store.subscriptions().expect("subscriptions");
        assert_eq!(stored.len(), 1, "the same endpoint replaces the older copy");
        assert_eq!(stored[0].locale, "en");

        store
            .subscribe("otra", subscription("https://push.example/b", "es"))
            .expect("another browser");
        assert_eq!(store.subscriptions().expect("subscriptions").len(), 2);

        assert!(store
            .unsubscribe("user", "https://push.example/a")
            .expect("unsubscribe"));
        let left = store.subscriptions().expect("subscriptions");
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].endpoint, "https://push.example/b");
    }

    #[tokio::test]
    async fn every_subscription_gets_the_notice_in_its_own_language() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Arc::new(PushStore::new(dir.path().to_path_buf()));
        store
            .subscribe("user", subscription("https://push.example/es", "es"))
            .expect("spanish browser");
        store
            .subscribe("user", subscription("https://push.example/en", "en"))
            .expect("english browser");
        let sender = Recording::new(Ok(PushOutcome::Delivered));
        let presence = presence_claiming(
            "tui-workstation",
            &["https://push.example/es", "https://push.example/en"],
        );
        let report = notifier(store, presence, sender.clone())
            .notify(&PushEvent::remote(
                "tui-workstation",
                "Arreglar el build",
                "workstation",
                PushReason::Permission {
                    tool: Some("bash".to_string()),
                },
            ))
            .await;

        assert_eq!(report, PushReport { sent: 2, gone: 0, failed: 0, skipped_visible: false, skipped_unowned: false, skipped_switched_off: false });
        let payloads = sender.payloads();
        assert_eq!(payloads.len(), 2);
        assert_eq!(payloads[0]["title"], "Blazer · workstation");
        assert_eq!(payloads[1]["title"], "Blazer · workstation");
        let bodies: Vec<_> = payloads
            .iter()
            .map(|payload| payload["body"].as_str().unwrap_or_default())
            .collect();
        assert!(bodies.contains(&"espera tu permiso para bash"));
        assert!(bodies.contains(&"is waiting for your permission to bash"));
        assert_eq!(payloads[0]["session_id"], "tui-workstation");
        assert_eq!(payloads[0]["origin"], "remote");
        assert_eq!(payloads[0]["reason"], "permission");
    }

    #[tokio::test]
    async fn a_session_open_and_in_front_is_not_announced() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Arc::new(PushStore::new(dir.path().to_path_buf()));
        store
            .subscribe("user", subscription("https://push.example/a", "es"))
            .expect("subscription");
        let sender = Recording::new(Ok(PushOutcome::Delivered));
        let presence = Arc::new(Presence::new(PRESENCE_TTL));
        let push = PushNotifier::new(store, presence.clone(), sender.clone(), switched_on());

        presence.set("s1", true, Some("https://push.example/a"));
        let report = push
            .notify(&PushEvent::chat("s1", "USB", PushReason::Done).long())
            .await;
        assert_eq!(report.skipped_visible, true);
        assert_eq!(report.sent, 0);
        assert!(sender.payloads().is_empty());

        // Same session, tab no longer visible: the notice comes back, to the
        // browser that had opened it.
        presence.set("s1", false, None);
        let report = push
            .notify(&PushEvent::chat("s1", "USB", PushReason::Done).long())
            .await;
        assert_eq!(report.sent, 1);
    }

    /// One person, two browsers: a phone and a laptop, each with its own
    /// subscription. A subscription IS one browser — that is why the notice
    /// cannot go to "the person": it has to pick one.
    fn two_browsers(store: &PushStore) {
        store
            .subscribe("user", subscription("https://push.example/phone", "es"))
            .expect("phone");
        store
            .subscribe("user", subscription("https://push.example/laptop", "es"))
            .expect("laptop");
    }

    #[tokio::test]
    async fn a_notice_wakes_only_the_browser_that_opened_the_session() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Arc::new(PushStore::new(dir.path().to_path_buf()));
        two_browsers(&store);
        let sender = Recording::new(Ok(PushOutcome::Delivered));
        let presence = Arc::new(Presence::new(PRESENCE_TTL));
        presence.set("s1", true, Some("https://push.example/phone"));
        // The tab goes away (or is hidden): the session is still the phone's.
        presence.set("s1", false, Some("https://push.example/phone"));

        let report = notifier(store, presence, sender.clone())
            .notify(&PushEvent::chat("s1", "USB", PushReason::Done).long())
            .await;

        assert_eq!(report.sent, 1, "the laptop did not open this session");
        assert_eq!(sender.endpoints(), vec!["https://push.example/phone"]);
    }

    #[tokio::test]
    async fn a_session_no_browser_opened_is_not_announced_anywhere() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Arc::new(PushStore::new(dir.path().to_path_buf()));
        two_browsers(&store);
        let sender = Recording::new(Ok(PushOutcome::Delivered));

        // A remote session, a coder job or a chat nobody has opened yet: no
        // browser claimed it, so nobody is told. Picking one of the two at
        // random would wake a phone for a conversation it does not hold (10-12).
        let report = notifier(store, Arc::new(Presence::new(PRESENCE_TTL)), sender.clone())
            .notify(&PushEvent::chat("s1", "USB", PushReason::Done).long())
            .await;

        assert_eq!(report.sent, 0, "a notice nobody owns goes nowhere");
        assert!(
            report.skipped_unowned,
            "the decision is recorded, not silent: {report:?}"
        );
        assert!(sender.endpoints().is_empty());
    }

    #[tokio::test]
    async fn two_browsers_that_opened_the_same_session_both_get_the_notice() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Arc::new(PushStore::new(dir.path().to_path_buf()));
        two_browsers(&store);
        let sender = Recording::new(Ok(PushOutcome::Delivered));
        let presence = Arc::new(Presence::new(PRESENCE_TTL));
        presence.set("s1", true, Some("https://push.example/phone"));
        presence.set("s1", true, Some("https://push.example/laptop"));
        // Both tabs close: the notice is for this case.
        presence.set("s1", false, None);

        let report = notifier(store, presence, sender.clone())
            .notify(&PushEvent::chat("s1", "USB", PushReason::Done).long())
            .await;

        assert_eq!(report.sent, 2);
    }

    /// Two sessions, one browser each: the notice follows the session, never
    /// the person. The laptop is not told about what the phone is holding.
    #[tokio::test]
    async fn each_session_wakes_only_its_own_browser() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Arc::new(PushStore::new(dir.path().to_path_buf()));
        two_browsers(&store);
        let sender = Recording::new(Ok(PushOutcome::Delivered));
        let presence = Arc::new(Presence::new(PRESENCE_TTL));
        presence.set("chat-phone", true, Some("https://push.example/phone"));
        presence.set("chat-laptop", true, Some("https://push.example/laptop"));
        presence.set("chat-phone", false, None);
        presence.set("chat-laptop", false, None);
        let push = notifier(store, presence, sender.clone());

        let report = push
            .notify(&PushEvent::chat("chat-phone", "USB", PushReason::Done).long())
            .await;
        assert_eq!(report.sent, 1);
        assert_eq!(sender.endpoints(), vec!["https://push.example/phone"]);

        let report = push
            .notify(&PushEvent::chat("chat-laptop", "USB", PushReason::Done).long())
            .await;
        assert_eq!(report.sent, 1);
        assert_eq!(
            sender.endpoints(),
            vec![
                "https://push.example/phone",
                "https://push.example/laptop"
            ]
        );
    }

    #[tokio::test]
    async fn an_owner_that_is_no_longer_subscribed_gets_no_notice_anywhere() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Arc::new(PushStore::new(dir.path().to_path_buf()));
        two_browsers(&store);
        let sender = Recording::new(Ok(PushOutcome::Delivered));
        let presence = Arc::new(Presence::new(PRESENCE_TTL));
        // The browser that opened it rotated its endpoint or turned notices
        // off: its old subscription is gone. The browser that did not open the
        // session still does not hold it, so it is not the one to wake.
        presence.set("s1", true, Some("https://push.example/old-phone"));
        presence.set("s1", false, None);

        let report = notifier(store, presence, sender.clone())
            .notify(&PushEvent::chat("s1", "USB", PushReason::Done).long())
            .await;

        assert_eq!(report.sent, 0);
        assert!(report.skipped_unowned, "{report:?}");
        assert!(sender.endpoints().is_empty());
    }

    #[test]
    fn presence_remembers_who_opened_the_session_even_after_the_tab_hides() {
        let presence = Presence::new(PRESENCE_TTL);
        presence.set("s1", true, Some("https://push.example/phone"));
        presence.set("s1", false, Some("https://push.example/phone"));
        assert!(!presence.is_visible("s1"), "the tab is gone");
        assert_eq!(
            presence.owners("s1").into_iter().collect::<Vec<_>>(),
            vec!["https://push.example/phone".to_string()],
            "and the session is still the phone's"
        );
        assert!(presence.owners("otra").is_empty());
    }

    #[test]
    fn a_presence_post_from_a_browser_without_push_claims_nothing() {
        let presence = Presence::new(PRESENCE_TTL);
        presence.set("s1", true, None);
        assert!(presence.owners("s1").is_empty());
        // Nor does an endpoint that is not an https push service: the page
        // sends one, but nothing else may poison the list.
        presence.set("s1", true, Some("http://not-a-push-service"));
        assert!(presence.owners("s1").is_empty());
    }

    #[tokio::test]
    async fn a_failed_delivery_is_counted_and_never_stops_the_others() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Arc::new(PushStore::new(dir.path().to_path_buf()));
        store
            .subscribe("user", subscription("https://push.example/a", "es"))
            .expect("subscription");
        let sender = Recording::new(Err("push service down".to_string()));
        let presence = presence_claiming("job-1", &["https://push.example/a"]);
        let report = notifier(store, presence, sender)
            .notify(&PushEvent::coder("job-1", "Arreglar el build", PushReason::Done))
            .await;
        assert_eq!(report.failed, 1);
        assert_eq!(report.sent, 0);
    }

    #[tokio::test]
    async fn a_gone_subscription_is_forgotten() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Arc::new(PushStore::new(dir.path().to_path_buf()));
        store
            .subscribe("user", subscription("https://push.example/a", "es"))
            .expect("subscription");
        let sender = Recording::new(Ok(PushOutcome::Gone));
        let presence = presence_claiming("s1", &["https://push.example/a"]);
        let report = notifier(store.clone(), presence, sender)
            .notify(&PushEvent::chat("s1", "USB", PushReason::Done).long())
            .await;
        assert_eq!(report.gone, 1);
        assert!(store.subscriptions().expect("subscriptions").is_empty());
    }

    #[tokio::test]
    async fn the_endpoint_stores_and_removes_a_subscription_for_the_authenticated_user() {
        use axum::extract::State;
        use axum::http::header::AUTHORIZATION;

        let dir = tempfile::tempdir().expect("temp dir");
        let state = crate::project_root_tests::test_state_with_worktrees_dir(dir.path());
        state
            .accounts
            .write()
            .await
            .create_admin("user", "contrasena-larga")
            .expect("admin");
        let token = state
            .accounts
            .read()
            .await
            .login("user", "contrasena-larga")
            .expect("login")
            .0;
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            format!("Bearer {token}").parse().expect("header"),
        );

        let state = Arc::new(state);
        let endpoint = "https://push.example/abc".to_string();
        let response = subscribe_handler(
            State(state.clone()),
            headers.clone(),
            Json(SubscribeRequest {
                endpoint: endpoint.clone(),
                keys: SubscriptionKeys {
                    p256dh: "p256dh".to_string(),
                    auth: "auth".to_string(),
                },
                locale: Some("en".to_string()),
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let stored = state.push.store.subscriptions().expect("subscriptions");
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].locale, "en");

        let response = unsubscribe_handler(
            State(state.clone()),
            headers,
            Json(UnsubscribeRequest {
                endpoint: endpoint.clone(),
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(state
            .push
            .store
            .subscriptions()
            .expect("subscriptions")
            .is_empty());
    }

    #[tokio::test]
    async fn the_presence_endpoint_learns_the_browser_that_opened_the_session() {
        use axum::extract::State;
        use axum::http::header::AUTHORIZATION;

        let dir = tempfile::tempdir().expect("temp dir");
        let test_state = crate::project_root_tests::test_state_with_worktrees_dir(dir.path());
        test_state
            .accounts
            .write()
            .await
            .create_admin("user", "contrasena-larga")
            .expect("admin");
        let token = test_state
            .accounts
            .read()
            .await
            .login("user", "contrasena-larga")
            .expect("login")
            .0;
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            format!("Bearer {token}").parse().expect("header"),
        );
        let state = Arc::new(test_state);

        let response = presence_handler(
            State(state.clone()),
            headers,
            Json(PresenceRequest {
                session_id: "s1".to_string(),
                visible: false,
                endpoint: Some("https://push.example/phone".to_string()),
            }),
        )
        .await;

        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            state.push.presence.owners("s1").into_iter().collect::<Vec<_>>(),
            vec!["https://push.example/phone".to_string()]
        );
    }

    #[tokio::test]
    async fn a_subscription_without_an_account_is_refused() {
        use axum::extract::State;

        let dir = tempfile::tempdir().expect("temp dir");
        let state = Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(dir.path()));
        let response = subscribe_handler(
            State(state),
            HeaderMap::new(),
            Json(SubscribeRequest {
                endpoint: "https://push.example/abc".to_string(),
                keys: SubscriptionKeys {
                    p256dh: "p256dh".to_string(),
                    auth: "auth".to_string(),
                },
                locale: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    /// A notifier with the switch set exactly as a test needs it.
    fn notifier_switched(
        store: Arc<PushStore>,
        presence: Arc<Presence>,
        sender: Arc<dyn PushSender>,
        settings: crate::notify_settings::NotifySettings,
    ) -> PushNotifier {
        PushNotifier::new(
            store,
            presence,
            sender,
            Arc::new(tokio::sync::RwLock::new(settings)),
        )
    }

    fn a_browser_subscribed() -> (Arc<PushStore>, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Arc::new(PushStore::new(dir.path().to_path_buf()));
        store
            .subscribe("user", subscription("https://push.example/a", "es"))
            .expect("subscription");
        (store, dir)
    }

    /// Decision 6.4: **off from the factory**, and off is silent for
    /// everything. A device that was never asked is not a device that said yes.
    #[tokio::test]
    async fn with_the_switch_off_nothing_is_announced() {
        let (store, _dir) = a_browser_subscribed();
        let sender = Recording::new(Ok(PushOutcome::Delivered));
        let presence = presence_claiming("s1", &["https://push.example/a"]);
        let push = notifier_switched(
            store,
            presence,
            sender.clone(),
            crate::notify_settings::NotifySettings::default(),
        );

        for event in [
            PushEvent::chat("s1", "USB", PushReason::Done).long(),
            PushEvent::chat("s1", "USB", PushReason::Answer),
            PushEvent::coder("job-1", "Arreglar el build", PushReason::Done),
        ] {
            let report = push.notify(&event).await;
            assert!(report.skipped_switched_off, "{event:?}");
            assert_eq!(report.sent, 0, "{event:?}");
        }
        assert!(
            sender.payloads().is_empty(),
            "an unasked device is never woken: {:?}",
            sender.payloads()
        );
    }

    /// Under the master switch, each box covers its own category: a Coder job
    /// is news unless its box says no, a permission is news unless its box says
    /// no, and a finished *chat* turn only if it took long enough — the «no
    /// para el chat normal» of the decision.
    #[tokio::test]
    async fn each_box_covers_its_own_category() {
        let (store, _dir) = a_browser_subscribed();
        let sender = Recording::new(Ok(PushOutcome::Delivered));
        let presence = presence_claiming("s1", &["https://push.example/a"]);
        let push = notifier_switched(
            store,
            presence,
            sender.clone(),
            crate::notify_settings::NotifySettings {
                enabled: true,
                coder: false,
                long_tasks: true,
                permissions: false,
                long_task_seconds: 60,
            },
        );

        // The Coder box is off: a job is not announced.
        let report = push
            .notify(&PushEvent::coder("job-1", "Arreglar el build", PushReason::Done))
            .await;
        assert!(report.skipped_switched_off, "{report:?}");

        // Permissions are off: an ask is not announced.
        let report = push
            .notify(&PushEvent::chat("s1", "USB", PushReason::Answer))
            .await;
        assert!(report.skipped_switched_off, "{report:?}");

        // Long tasks are on, so a long chat turn is announced…
        let report = push
            .notify(&PushEvent::chat("s1", "USB", PushReason::Done).long())
            .await;
        assert_eq!(report.sent, 1, "{report:?}");

        // …and a short one never is.
        let report = push
            .notify(&PushEvent::chat("s1", "USB", PushReason::Done))
            .await;
        assert!(report.skipped_switched_off, "{report:?}");
        assert_eq!(sender.payloads().len(), 1, "only the long one was sent");
    }

    /// A turn of sixty seconds counts as long and a turn of two does not, and
    /// the threshold is the one the person set.
    #[tokio::test]
    async fn the_threshold_is_the_one_the_person_set() {
        let (store, _dir) = a_browser_subscribed();
        let sender = Recording::new(Ok(PushOutcome::Delivered));
        let push = notifier_switched(
            store,
            presence_claiming("s1", &["https://push.example/a"]),
            sender,
            crate::notify_settings::NotifySettings {
                enabled: true,
                long_task_seconds: 60,
                ..Default::default()
            },
        );

        assert!(
            push.counts_as_long(std::time::Duration::from_secs(60)).await,
            "sixty seconds is the factory's line"
        );
        assert!(!push.counts_as_long(std::time::Duration::from_secs(59)).await);
        assert_eq!(push.long_task_seconds().await, 60);
    }

    #[test]
    fn a_coder_notice_opens_the_job_and_presence_uses_the_same_id() {
        let event = PushEvent::coder("job-1", "Arreglar el build", PushReason::Done);
        let payload = payload_for(&event, "es");
        assert_eq!(payload["session_id"], "job-1");
        assert_eq!(payload["origin"], "coder");
        assert_eq!(event.session_id, "job-1");
    }

    #[test]
    fn wording_has_no_dangling_comma_and_says_finished() {
        let payload = payload_for(
            &PushEvent::chat("s1", "USB para comercializar", PushReason::Done).long(),
            "es",
        );
        assert_eq!(payload["title"], "Blazer · USB para comercializar");
        assert_eq!(payload["body"], "ha terminado");
        assert_eq!(payload["origin"], "chat");
    }
}
