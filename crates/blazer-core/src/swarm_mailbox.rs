use crate::session::blazer_dir;
use crate::{AgentEventEnvelope, AgentEventId, AgentSessionId};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;

#[cfg(target_os = "linux")]
use std::ffi::CString;
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStrExt;

const DEFAULT_DELIVERED_RETENTION: usize = 1024;
const ORDERED_COMPONENT_WIDTH: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailboxState {
    Pending,
    Processing,
    Delivered,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnqueueResult {
    Enqueued { file_name: String },
    AlreadyExists { state: MailboxState },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AckResult {
    Delivered,
    AlreadyDelivered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NackResult {
    Requeued,
    AlreadyPending,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    pub promoted: usize,
    pub requeued: usize,
    pub quarantined: usize,
}

#[derive(Debug)]
pub enum MailboxError {
    Io(io::Error),
    Json(serde_json::Error),
    InvalidIdentifier {
        field: &'static str,
        value: String,
    },
    InvalidEvent {
        reason: String,
    },
    InvalidFilename {
        name: String,
    },
    WrongRecipient {
        expected: AgentSessionId,
        actual: AgentSessionId,
    },
    InvalidClaim {
        file_name: String,
    },
    ClaimNotFound {
        file_name: String,
    },
    UnsafeLayout {
        path: PathBuf,
        reason: String,
    },
}

impl fmt::Display for MailboxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "mailbox I/O error: {error}"),
            Self::Json(error) => write!(formatter, "mailbox JSON error: {error}"),
            Self::InvalidIdentifier { field, value } => {
                write!(formatter, "invalid {field} identifier: {value:?}")
            }
            Self::InvalidEvent { reason } => write!(formatter, "invalid mailbox event: {reason}"),
            Self::InvalidFilename { name } => {
                write!(formatter, "invalid mailbox filename: {name:?}")
            }
            Self::WrongRecipient { expected, actual } => write!(
                formatter,
                "mailbox recipient mismatch: expected {expected}, got {actual}"
            ),
            Self::InvalidClaim { file_name } => {
                write!(formatter, "invalid mailbox claim: {file_name:?}")
            }
            Self::ClaimNotFound { file_name } => {
                write!(formatter, "mailbox claim no longer exists: {file_name:?}")
            }
            Self::UnsafeLayout { path, reason } => {
                write!(
                    formatter,
                    "unsafe mailbox layout at {}: {reason}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for MailboxError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for MailboxError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for MailboxError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailboxClaim {
    event: AgentEventEnvelope,
    file_name: String,
    mailbox_session_id: AgentSessionId,
    mailbox_identity: PathBuf,
}

impl MailboxClaim {
    pub fn event(&self) -> &AgentEventEnvelope {
        &self.event
    }

    pub fn event_id(&self) -> &AgentEventId {
        &self.event.event_id
    }

    pub fn file_name(&self) -> &str {
        &self.file_name
    }
}

#[derive(Clone, Debug)]
pub struct SwarmMailbox {
    runtime_root: PathBuf,
    mailbox_dir: PathBuf,
    session_id: AgentSessionId,
    delivered_retention: usize,
}

impl SwarmMailbox {
    pub fn new(
        runtime_root: impl AsRef<Path>,
        session_id: AgentSessionId,
    ) -> Result<Self, MailboxError> {
        validate_identifier("session_id", &session_id)?;
        let requested_root = runtime_root.as_ref().to_path_buf();
        ensure_directory_tree_durable(&requested_root)?;
        let runtime_root = fs::canonicalize(&requested_root)?;
        if !runtime_root.is_dir() {
            return Err(unsafe_layout(
                &runtime_root,
                "runtime root is not a directory",
            ));
        }
        let mailbox_dir = runtime_root.join("mailboxes").join(session_id.as_str());
        let mailbox = Self {
            runtime_root,
            mailbox_dir,
            session_id,
            delivered_retention: DEFAULT_DELIVERED_RETENTION,
        };
        mailbox.ensure_layout()?;
        Ok(mailbox)
    }

    pub fn for_session(session_id: AgentSessionId) -> Result<Self, MailboxError> {
        Self::new(blazer_dir().join("swarm-runtime"), session_id)
    }

    pub fn with_delivered_retention(mut self, limit: usize) -> Self {
        self.delivered_retention = limit;
        self
    }

    pub fn runtime_root(&self) -> &Path {
        &self.runtime_root
    }

    pub fn enqueue(&self, event: &AgentEventEnvelope) -> Result<EnqueueResult, MailboxError> {
        self.ensure_layout()?;
        let file_name = self.validate_event(event)?;
        let _lock = self.acquire_lock()?;

        self.recover_temps_locked(&mut RecoveryReport::default())?;
        if let Some(state) = self.find_event_locked(&event.event_id)? {
            return Ok(EnqueueResult::AlreadyExists { state });
        }

        let temp_path = self.write_temp(event, &file_name)?;
        let final_path = self.pending_dir().join(&file_name);
        match atomic_rename_noreplace(&temp_path, &final_path) {
            Ok(()) => {
                sync_directory(&self.pending_dir())?;
                Ok(EnqueueResult::Enqueued { file_name })
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                remove_file_durable(&temp_path)?;
                if let Some(state) = self.find_event_locked(&event.event_id)? {
                    Ok(EnqueueResult::AlreadyExists { state })
                } else {
                    Err(error.into())
                }
            }
            Err(error) => {
                remove_file_durable(&temp_path)?;
                Err(error.into())
            }
        }
    }

    pub fn claim_next(&self) -> Result<Option<MailboxClaim>, MailboxError> {
        self.ensure_layout()?;
        let _lock = self.acquire_lock()?;
        self.recover_temps_locked(&mut RecoveryReport::default())?;

        for file_name in self.file_names(&self.pending_dir(), ".json")? {
            let source = self.pending_dir().join(&file_name);
            let event = match self.inspect_file(&source, &file_name) {
                Ok(event) => event,
                Err(_) => {
                    self.quarantine_file(&source, &file_name)?;
                    continue;
                }
            };
            let destination = self.processing_dir().join(&file_name);
            match atomic_rename_noreplace(&source, &destination) {
                Ok(()) => {
                    sync_directory(&self.pending_dir())?;
                    sync_directory(&self.processing_dir())?;
                    return Ok(Some(MailboxClaim {
                        event,
                        file_name,
                        mailbox_session_id: self.session_id.clone(),
                        mailbox_identity: self.mailbox_dir.clone(),
                    }));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Ok(None)
    }

    pub fn ack(&self, claim: &MailboxClaim) -> Result<AckResult, MailboxError> {
        self.validate_claim(claim)?;
        self.ensure_layout()?;
        let _lock = self.acquire_lock()?;
        let source = self.processing_dir().join(&claim.file_name);
        let destination = self.delivered_dir().join(&claim.file_name);
        if !source.exists() {
            if self.file_contains_event(&destination, &claim.file_name, &claim.event)? {
                return Ok(AckResult::AlreadyDelivered);
            }
            return Err(MailboxError::ClaimNotFound {
                file_name: claim.file_name.clone(),
            });
        }
        if !self.file_contains_event(&source, &claim.file_name, &claim.event)? {
            return Err(MailboxError::InvalidClaim {
                file_name: claim.file_name.clone(),
            });
        }
        match atomic_rename_noreplace(&source, &destination) {
            Ok(()) => {
                sync_directory(&self.processing_dir())?;
                sync_directory(&self.delivered_dir())?;
                self.prune_delivered_locked()?;
                Ok(AckResult::Delivered)
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if self.file_contains_event(&destination, &claim.file_name, &claim.event)? {
                    remove_file_durable(&source)?;
                    Ok(AckResult::AlreadyDelivered)
                } else {
                    Err(error.into())
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    pub fn nack(&self, claim: &MailboxClaim) -> Result<NackResult, MailboxError> {
        self.validate_claim(claim)?;
        self.ensure_layout()?;
        let _lock = self.acquire_lock()?;
        let source = self.processing_dir().join(&claim.file_name);
        let destination = self.pending_dir().join(&claim.file_name);
        if !source.exists() {
            if self.file_contains_event(&destination, &claim.file_name, &claim.event)? {
                return Ok(NackResult::AlreadyPending);
            }
            return Err(MailboxError::ClaimNotFound {
                file_name: claim.file_name.clone(),
            });
        }
        if !self.file_contains_event(&source, &claim.file_name, &claim.event)? {
            return Err(MailboxError::InvalidClaim {
                file_name: claim.file_name.clone(),
            });
        }
        atomic_rename_noreplace(&source, &destination)?;
        sync_directory(&self.processing_dir())?;
        sync_directory(&self.pending_dir())?;
        Ok(NackResult::Requeued)
    }

    pub fn recover_processing(&self) -> Result<RecoveryReport, MailboxError> {
        self.ensure_layout()?;
        let _lock = self.acquire_lock()?;
        let mut report = RecoveryReport::default();
        self.recover_temps_locked(&mut report)?;

        for file_name in self.file_names(&self.processing_dir(), ".json")? {
            let source = self.processing_dir().join(&file_name);
            if self.inspect_file(&source, &file_name).is_err() {
                self.quarantine_file(&source, &file_name)?;
                report.quarantined += 1;
                continue;
            }
            let destination = self.pending_dir().join(&file_name);
            match atomic_rename_noreplace(&source, &destination) {
                Ok(()) => {
                    report.requeued += 1;
                    sync_directory(&self.processing_dir())?;
                    sync_directory(&self.pending_dir())?;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    let duplicate = self.file_contains_event(
                        &destination,
                        &file_name,
                        &self.read_event(&source)?,
                    )?;
                    if duplicate {
                        remove_file_durable(&source)?;
                    } else {
                        self.quarantine_file(&source, &file_name)?;
                        report.quarantined += 1;
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(report)
    }

    pub fn contains(&self, event_id: &AgentEventId) -> Result<bool, MailboxError> {
        validate_identifier_event("event_id", event_id)?;
        self.ensure_layout()?;
        let _lock = self.acquire_lock()?;
        Ok(self.find_event_locked(event_id)?.is_some())
    }

    pub fn pending_count(&self) -> Result<usize, MailboxError> {
        self.ensure_layout()?;
        let _lock = self.acquire_lock()?;
        self.recover_temps_locked(&mut RecoveryReport::default())?;
        self.count_valid_locked(MailboxState::Pending)
    }

    /// Whether pending mail contains at least one event whose policy permits
    /// an idle host to start a turn. Malformed entries are quarantined just as
    /// they are during a normal claim, so a bad file cannot cause a permanent
    /// wake loop.
    pub fn has_wakeable_pending(&self) -> Result<bool, MailboxError> {
        self.ensure_layout()?;
        let _lock = self.acquire_lock()?;
        self.recover_temps_locked(&mut RecoveryReport::default())?;
        for file_name in self.file_names(&self.pending_dir(), ".json")? {
            let path = self.pending_dir().join(&file_name);
            match self.inspect_file(&path, &file_name) {
                Ok(event) => {
                    if !matches!(event.wake_policy, crate::swarm_event::WakePolicy::NeverWake) {
                        return Ok(true);
                    }
                }
                Err(_) => self.quarantine_file(&path, &file_name)?,
            }
        }
        Ok(false)
    }

    fn ensure_layout(&self) -> Result<(), MailboxError> {
        let current_root = fs::canonicalize(&self.runtime_root)?;
        if current_root != self.runtime_root || !current_root.is_dir() {
            return Err(unsafe_layout(
                &self.runtime_root,
                "runtime root changed or is not a directory",
            ));
        }
        let mailboxes =
            ensure_child_directory(&self.runtime_root, "mailboxes", &self.runtime_root)?;
        let mailbox =
            ensure_child_directory(&mailboxes, self.session_id.as_str(), &self.runtime_root)?;
        if mailbox != self.mailbox_dir {
            return Err(unsafe_layout(
                &mailbox,
                "mailbox path is not the canonical session directory",
            ));
        }
        ensure_child_directory(&mailbox, "pending", &self.runtime_root)?;
        ensure_child_directory(&mailbox, "processing", &self.runtime_root)?;
        ensure_child_directory(&mailbox, "delivered", &self.runtime_root)?;
        ensure_child_directory(&mailbox, "quarantine", &self.runtime_root)?;
        Ok(())
    }

    fn acquire_lock(&self) -> Result<MailboxLock, MailboxError> {
        MailboxLock::acquire(&self.mailbox_dir.join(".mailbox.lock"))
    }

    fn pending_dir(&self) -> PathBuf {
        self.mailbox_dir.join("pending")
    }

    fn processing_dir(&self) -> PathBuf {
        self.mailbox_dir.join("processing")
    }

    fn delivered_dir(&self) -> PathBuf {
        self.mailbox_dir.join("delivered")
    }

    fn quarantine_dir(&self) -> PathBuf {
        self.mailbox_dir.join("quarantine")
    }

    fn validate_event(&self, event: &AgentEventEnvelope) -> Result<String, MailboxError> {
        validate_identifier_event("event_id", &event.event_id)?;
        validate_identifier("to_session_id", &event.to_session_id)?;
        if event.to_session_id != self.session_id {
            return Err(MailboxError::WrongRecipient {
                expected: self.session_id.clone(),
                actual: event.to_session_id.clone(),
            });
        }
        self.file_name_for_event(event)
    }

    fn file_name_for_event(&self, event: &AgentEventEnvelope) -> Result<String, MailboxError> {
        validate_identifier_event("event_id", &event.event_id)?;
        let unix_nanos =
            event
                .created_at
                .timestamp_nanos_opt()
                .ok_or_else(|| MailboxError::InvalidEvent {
                    reason: "created_at is outside the nanosecond range".into(),
                })?;
        if unix_nanos < 0 {
            return Err(MailboxError::InvalidEvent {
                reason: "created_at must not precede the Unix epoch".into(),
            });
        }
        Ok(format!(
            "{:0width$}-{:0width$}-{}.json",
            unix_nanos as u128,
            event.sequence,
            event.event_id,
            width = ORDERED_COMPONENT_WIDTH
        ))
    }

    fn validate_claim(&self, claim: &MailboxClaim) -> Result<(), MailboxError> {
        if claim.mailbox_identity != self.mailbox_dir {
            return Err(MailboxError::InvalidClaim {
                file_name: claim.file_name.clone(),
            });
        }
        if claim.mailbox_session_id != self.session_id {
            return Err(MailboxError::InvalidClaim {
                file_name: claim.file_name.clone(),
            });
        }
        let expected = self.validate_event(&claim.event)?;
        if expected != claim.file_name || parse_filename(&claim.file_name).is_err() {
            return Err(MailboxError::InvalidClaim {
                file_name: claim.file_name.clone(),
            });
        }
        Ok(())
    }

    fn write_temp(
        &self,
        event: &AgentEventEnvelope,
        file_name: &str,
    ) -> Result<PathBuf, MailboxError> {
        let temp_path = self.pending_dir().join(format!(".{file_name}.tmp"));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        let payload = serde_json::to_vec(event)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        drop(file);
        sync_directory(&self.pending_dir())?;
        Ok(temp_path)
    }

    fn recover_temps_locked(&self, report: &mut RecoveryReport) -> Result<(), MailboxError> {
        for temp_name in self.file_names(&self.pending_dir(), ".tmp")? {
            let source = self.pending_dir().join(&temp_name);
            let final_name = match parse_temp_filename(&temp_name) {
                Ok(identity) => identity.file_name,
                Err(_) => {
                    self.quarantine_file(&source, &temp_name)?;
                    report.quarantined += 1;
                    continue;
                }
            };
            let event = match self.inspect_file(&source, &final_name) {
                Ok(event) => event,
                Err(_) => {
                    self.quarantine_file(&source, &temp_name)?;
                    report.quarantined += 1;
                    continue;
                }
            };
            if self.find_event_locked(&event.event_id)?.is_some() {
                remove_file_durable(&source)?;
                continue;
            }
            let destination = self.pending_dir().join(&final_name);
            match atomic_rename_noreplace(&source, &destination) {
                Ok(()) => {
                    report.promoted += 1;
                    sync_directory(&self.pending_dir())?;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if self.file_contains_event(&destination, &final_name, &event)? {
                        remove_file_durable(&source)?;
                    } else {
                        self.quarantine_file(&source, &temp_name)?;
                        report.quarantined += 1;
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    fn find_event_locked(
        &self,
        event_id: &AgentEventId,
    ) -> Result<Option<MailboxState>, MailboxError> {
        for (state, directory) in [
            (MailboxState::Pending, self.pending_dir()),
            (MailboxState::Processing, self.processing_dir()),
            (MailboxState::Delivered, self.delivered_dir()),
        ] {
            for file_name in self.file_names(&directory, ".json")? {
                let path = directory.join(&file_name);
                match self.inspect_file(&path, &file_name) {
                    Ok(event) if &event.event_id == event_id => return Ok(Some(state)),
                    Ok(_) => {}
                    Err(_) => self.quarantine_file(&path, &file_name)?,
                }
            }
        }
        Ok(None)
    }

    fn count_valid_locked(&self, state: MailboxState) -> Result<usize, MailboxError> {
        let directory = self.directory_for_state(state);
        let mut count = 0;
        for file_name in self.file_names(&directory, ".json")? {
            let path = directory.join(&file_name);
            if self.inspect_file(&path, &file_name).is_ok() {
                count += 1;
            } else {
                self.quarantine_file(&path, &file_name)?;
            }
        }
        Ok(count)
    }

    fn prune_delivered_locked(&self) -> Result<(), MailboxError> {
        let directory = self.delivered_dir();
        let mut names = Vec::new();
        for name in self.file_names(&directory, ".json")? {
            let path = directory.join(&name);
            if self.inspect_file(&path, &name).is_ok() {
                names.push(name);
            } else {
                self.quarantine_file(&path, &name)?;
            }
        }
        names.sort();
        let excess = names.len().saturating_sub(self.delivered_retention);
        for name in names.into_iter().take(excess) {
            remove_file_durable(&directory.join(name))?;
        }
        Ok(())
    }

    fn inspect_file(&self, path: &Path, file_name: &str) -> Result<AgentEventEnvelope, String> {
        let event: AgentEventEnvelope = serde_json::from_slice(
            &fs::read(path).map_err(|error| format!("read failed: {error}"))?,
        )
        .map_err(|error| format!("JSON failed: {error}"))?;
        self.validate_event(&event)
            .map_err(|error| error.to_string())?;
        let expected = self
            .file_name_for_event(&event)
            .map_err(|error| error.to_string())?;
        if expected != file_name {
            return Err(format!(
                "filename does not match envelope: expected {expected}, got {file_name}"
            ));
        }
        Ok(event)
    }

    fn read_event(&self, path: &Path) -> Result<AgentEventEnvelope, MailboxError> {
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    }

    fn file_contains_event(
        &self,
        path: &Path,
        file_name: &str,
        expected: &AgentEventEnvelope,
    ) -> Result<bool, MailboxError> {
        Ok(self
            .inspect_file(path, file_name)
            .map(|actual| actual == *expected)
            .unwrap_or(false))
    }

    fn directory_for_state(&self, state: MailboxState) -> PathBuf {
        match state {
            MailboxState::Pending => self.pending_dir(),
            MailboxState::Processing => self.processing_dir(),
            MailboxState::Delivered => self.delivered_dir(),
        }
    }

    fn file_names(&self, directory: &Path, suffix: &str) -> Result<Vec<String>, MailboxError> {
        let mut names = Vec::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(suffix) {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    fn quarantine_file(&self, source: &Path, original_name: &str) -> Result<(), MailboxError> {
        if !source.exists() {
            return Ok(());
        }
        let mut destination = self.quarantine_dir().join(original_name);
        if destination.exists() {
            destination = self.quarantine_dir().join(format!(
                "{original_name}.quarantine-{}.invalid",
                uuid::Uuid::new_v4()
            ));
        }
        let source_directory = source.parent().ok_or_else(|| {
            MailboxError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "quarantine source has no parent directory",
            ))
        })?;
        atomic_rename_noreplace(source, &destination)?;
        sync_directory(source_directory)?;
        sync_directory(&self.quarantine_dir())?;
        Ok(())
    }

    #[cfg(test)]
    fn runtime_root_for_test(&self) -> &Path {
        &self.runtime_root
    }

    #[cfg(test)]
    fn mailbox_dir_for_test(&self) -> PathBuf {
        self.mailbox_dir.clone()
    }

    #[cfg(test)]
    fn pending_dir_for_test(&self) -> PathBuf {
        self.pending_dir()
    }

    #[cfg(test)]
    fn processing_dir_for_test(&self) -> PathBuf {
        self.processing_dir()
    }

    #[cfg(test)]
    fn delivered_dir_for_test(&self) -> PathBuf {
        self.delivered_dir()
    }

    #[cfg(test)]
    fn quarantine_dir_for_test(&self) -> PathBuf {
        self.quarantine_dir()
    }

    #[cfg(test)]
    fn file_name_for_test(&self, event: &AgentEventEnvelope) -> Result<String, MailboxError> {
        self.file_name_for_event(event)
    }

    #[cfg(test)]
    fn parse_filename_for_test(&self, name: &str) -> Result<(), MailboxError> {
        parse_filename(name).map(|_| ())
    }

    #[cfg(test)]
    fn write_temp_for_test(&self, event: &AgentEventEnvelope) -> Result<PathBuf, MailboxError> {
        let file_name = self.file_name_for_event(event)?;
        self.write_temp(event, &file_name)
    }

    #[cfg(test)]
    fn delivered_count_for_test(&self) -> usize {
        self.file_names(&self.delivered_dir(), ".json")
            .unwrap()
            .len()
    }

    #[cfg(test)]
    fn delivered_event_for_test(
        &self,
        event_id: &AgentEventId,
    ) -> Result<AgentEventEnvelope, MailboxError> {
        let _lock = self.acquire_lock()?;
        for file_name in self.file_names(&self.delivered_dir(), ".json")? {
            let path = self.delivered_dir().join(&file_name);
            if let Ok(event) = self.inspect_file(&path, &file_name) {
                if &event.event_id == event_id {
                    return Ok(event);
                }
            }
        }
        Err(MailboxError::ClaimNotFound {
            file_name: event_id.to_string(),
        })
    }
}

#[derive(Clone, Debug)]
struct FilenameIdentity {
    file_name: String,
    _unix_nanos: u128,
    _sequence: u64,
    _event_id: AgentEventId,
}

fn unsafe_layout(path: &Path, reason: impl Into<String>) -> MailboxError {
    MailboxError::UnsafeLayout {
        path: path.to_path_buf(),
        reason: reason.into(),
    }
}

fn ensure_directory_tree_durable(path: &Path) -> Result<(), MailboxError> {
    let mut missing = Vec::new();
    let mut current = path.to_path_buf();

    loop {
        match fs::symlink_metadata(&current) {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing.push(current.clone());
                let Some(parent) = current.parent() else {
                    break;
                };
                if parent.as_os_str().is_empty() {
                    break;
                }
                current = parent.to_path_buf();
            }
            Err(error) => return Err(error.into()),
        }
    }

    for directory in missing.into_iter().rev() {
        match fs::create_dir(&directory) {
            Ok(()) => sync_parent_directory(&directory)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn ensure_child_directory(
    parent: &Path,
    name: &str,
    runtime_root: &Path,
) -> Result<PathBuf, MailboxError> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') {
        return Err(unsafe_layout(parent, "directory component is unsafe"));
    }
    let path = parent.join(name);
    match fs::create_dir(&path) {
        Ok(()) => sync_parent_directory(&path)?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let metadata = fs::symlink_metadata(&path)?;
    if metadata.file_type().is_symlink() {
        return Err(unsafe_layout(&path, "symlink state directory is forbidden"));
    }
    if !metadata.is_dir() {
        return Err(unsafe_layout(
            &path,
            "mailbox state path is not a directory",
        ));
    }
    let canonical = fs::canonicalize(&path)?;
    if !canonical.starts_with(runtime_root) {
        return Err(unsafe_layout(
            &path,
            "mailbox state directory escapes the runtime root",
        ));
    }
    Ok(canonical)
}

fn sync_parent_directory(path: &Path) -> Result<(), MailboxError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    sync_directory(parent)
}

fn validate_identifier(
    field: &'static str,
    identifier: &AgentSessionId,
) -> Result<(), MailboxError> {
    let parsed = AgentSessionId::from_str(identifier.as_str()).map_err(|_| {
        MailboxError::InvalidIdentifier {
            field,
            value: identifier.as_str().to_string(),
        }
    })?;
    if parsed.as_str() != identifier.as_str() {
        return Err(MailboxError::InvalidIdentifier {
            field,
            value: identifier.as_str().to_string(),
        });
    }
    Ok(())
}

fn validate_identifier_event(
    field: &'static str,
    identifier: &AgentEventId,
) -> Result<(), MailboxError> {
    let parsed = AgentEventId::from_str(identifier.as_str()).map_err(|_| {
        MailboxError::InvalidIdentifier {
            field,
            value: identifier.as_str().to_string(),
        }
    })?;
    if parsed.as_str() != identifier.as_str() {
        return Err(MailboxError::InvalidIdentifier {
            field,
            value: identifier.as_str().to_string(),
        });
    }
    Ok(())
}

fn parse_filename(name: &str) -> Result<FilenameIdentity, MailboxError> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || !name.ends_with(".json") {
        return Err(MailboxError::InvalidFilename {
            name: name.to_string(),
        });
    }
    let stem = &name[..name.len() - ".json".len()];
    let mut parts = stem.splitn(3, '-');
    let nanos = parts.next().ok_or_else(|| invalid_filename(name))?;
    let sequence = parts.next().ok_or_else(|| invalid_filename(name))?;
    let event_id = parts.next().ok_or_else(|| invalid_filename(name))?;
    if nanos.len() != ORDERED_COMPONENT_WIDTH
        || sequence.len() != ORDERED_COMPONENT_WIDTH
        || !nanos.bytes().all(|byte| byte.is_ascii_digit())
        || !sequence.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(invalid_filename(name));
    }
    let event_id = AgentEventId::from_str(event_id).map_err(|_| invalid_filename(name))?;
    if event_id.as_str() != event_id_string(name) {
        return Err(invalid_filename(name));
    }
    Ok(FilenameIdentity {
        file_name: name.to_string(),
        _unix_nanos: nanos.parse().map_err(|_| invalid_filename(name))?,
        _sequence: sequence.parse().map_err(|_| invalid_filename(name))?,
        _event_id: event_id,
    })
}

fn event_id_string(name: &str) -> &str {
    let stem = &name[..name.len() - ".json".len()];
    stem.splitn(3, '-').nth(2).unwrap_or_default()
}

fn invalid_filename(name: &str) -> MailboxError {
    MailboxError::InvalidFilename {
        name: name.to_string(),
    }
}

fn parse_temp_filename(name: &str) -> Result<FilenameIdentity, MailboxError> {
    if !name.starts_with('.') || !name.ends_with(".tmp") {
        return Err(invalid_filename(name));
    }
    let file_name = &name[1..name.len() - ".tmp".len()];
    let mut identity = parse_filename(file_name)?;
    identity.file_name = file_name.to_string();
    Ok(identity)
}

struct MailboxLock {
    #[allow(dead_code)]
    file: File,
}

impl MailboxLock {
    fn acquire(path: &Path) -> Result<Self, MailboxError> {
        match fs::symlink_metadata(path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(unsafe_layout(path, "mailbox lock symlink is forbidden"));
                }
                if !metadata.is_file() {
                    return Err(unsafe_layout(path, "mailbox lock path is not a file"));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)?;
        file.lock()?;
        Ok(Self { file })
    }
}

impl Drop for MailboxLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn atomic_rename_noreplace(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let source = CString::new(source.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in source path"))?;
        let destination = CString::new(destination.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in destination path"))?;
        let result = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                source.as_ptr(),
                libc::AT_FDCWD,
                destination.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        fs::hard_link(source, destination)?;
        remove_file_durable(source).map_err(mailbox_error_to_io)
    }
}

fn remove_file_durable(path: &Path) -> Result<(), MailboxError> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    let parent = path.parent().ok_or_else(|| {
        MailboxError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "removed file has no parent directory",
        ))
    })?;
    sync_directory(parent)
}

#[cfg(not(target_os = "linux"))]
fn mailbox_error_to_io(error: MailboxError) -> io::Error {
    match error {
        MailboxError::Io(error) => error,
        other => io::Error::new(io::ErrorKind::Other, other.to_string()),
    }
}

fn sync_directory(path: &Path) -> Result<(), MailboxError> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AgentEndpoint, AgentEventEnvelope, AgentEventId, AgentEventKind, AgentSessionId,
        EndpointKind, SessionEntry, SessionStore, WakePolicy,
    };
    use chrono::{TimeZone, Utc};
    use std::collections::HashSet;
    use std::fs;
    use std::sync::{Arc, Barrier, Mutex};
    use std::thread;
    use tempfile::TempDir;

    fn setup() -> (TempDir, AgentSessionId, SwarmMailbox) {
        let root = TempDir::new().unwrap();
        let target = AgentSessionId::new();
        let mailbox = SwarmMailbox::new(root.path(), target.clone()).unwrap();
        (root, target, mailbox)
    }

    fn event(target: &AgentSessionId, sequence: u64, body: &str) -> AgentEventEnvelope {
        AgentEventEnvelope {
            version: 1,
            event_id: AgentEventId::new(),
            swarm_id: None,
            from: AgentEndpoint {
                kind: EndpointKind::Agent,
                session_id: Some(AgentSessionId::new()),
                display_name: Some("worker".into()),
                role: Some("research".into()),
            },
            to_session_id: target.clone(),
            kind: AgentEventKind::Message,
            body: body.into(),
            description: None,
            correlation_id: None,
            reason: None,
            wake_policy: WakePolicy::IfIdleStartTurn,
            created_at: Utc.timestamp_opt(1_700_000_000, 123_000_000).unwrap(),
            sequence,
        }
    }

    fn enqueued(result: EnqueueResult) -> String {
        match result {
            EnqueueResult::Enqueued { file_name } => file_name,
            EnqueueResult::AlreadyExists { .. } => panic!("expected a new enqueue"),
        }
    }

    fn sorted_pending_names(mailbox: &SwarmMailbox) -> Vec<String> {
        let mut names = fs::read_dir(mailbox.pending_dir_for_test())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".json"))
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    #[test]
    fn enqueue_orders_variable_length_sequences_and_uses_envelope_identity() {
        let (_root, target, mailbox) = setup();
        let second = event(&target, 2, "second");
        let tenth = event(&target, 10, "tenth");

        let second_name = enqueued(mailbox.enqueue(&second).unwrap());
        let tenth_name = enqueued(mailbox.enqueue(&tenth).unwrap());

        assert!(second_name < tenth_name);
        assert!(second_name.contains("-00000000000000000002-"));
        assert!(tenth_name.contains("-00000000000000000010-"));
        assert_eq!(
            sorted_pending_names(&mailbox),
            vec![second_name, tenth_name]
        );

        let duplicate = SwarmMailbox::new(mailbox.runtime_root_for_test(), target)
            .unwrap()
            .enqueue(&second)
            .unwrap();
        assert_eq!(
            duplicate,
            EnqueueResult::AlreadyExists {
                state: MailboxState::Pending
            }
        );
    }

    #[test]
    fn independent_producers_are_concurrently_idempotent() {
        let (root, target, mailbox) = setup();
        let message = event(&target, 1, "same event");
        let first = SwarmMailbox::new(root.path(), target.clone()).unwrap();
        let second = SwarmMailbox::new(root.path(), target.clone()).unwrap();
        let first_event = message.clone();
        let second_event = message;
        let barrier = Arc::new(Barrier::new(2));
        let first_barrier = Arc::clone(&barrier);
        let second_barrier = Arc::clone(&barrier);

        let first_thread = thread::spawn(move || {
            first_barrier.wait();
            first.enqueue(&first_event).unwrap()
        });
        let second_thread = thread::spawn(move || {
            second_barrier.wait();
            second.enqueue(&second_event).unwrap()
        });
        let results = [first_thread.join().unwrap(), second_thread.join().unwrap()];

        assert_eq!(
            results
                .iter()
                .filter(|result| matches!(result, EnqueueResult::Enqueued { .. }))
                .count(),
            1
        );
        assert_eq!(
            results
                .iter()
                .filter(|result| matches!(
                    result,
                    EnqueueResult::AlreadyExists {
                        state: MailboxState::Pending
                    }
                ))
                .count(),
            1
        );
        assert_eq!(mailbox.pending_count().unwrap(), 1);
        assert_eq!(sorted_pending_names(&mailbox).len(), 1);
    }

    #[test]
    fn concurrent_first_use_creates_one_durable_layout_and_one_event() {
        for iteration in 0..32 {
            let root = TempDir::new().unwrap();
            let target = AgentSessionId::new();
            let message = event(&target, 1, "first use");
            let barrier = Arc::new(Barrier::new(2));
            let first_root = root.path().to_path_buf();
            let second_root = first_root.clone();
            let first_target = target.clone();
            let second_target = target.clone();
            let first_event = message.clone();
            let second_event = message;
            let first_barrier = Arc::clone(&barrier);
            let second_barrier = Arc::clone(&barrier);

            let first_thread = thread::spawn(move || {
                first_barrier.wait();
                SwarmMailbox::new(first_root, first_target)
                    .and_then(|mailbox| mailbox.enqueue(&first_event))
            });
            let second_thread = thread::spawn(move || {
                second_barrier.wait();
                SwarmMailbox::new(second_root, second_target)
                    .and_then(|mailbox| mailbox.enqueue(&second_event))
            });

            let first_result = first_thread.join().unwrap();
            let second_result = second_thread.join().unwrap();
            assert!(
                first_result.is_ok(),
                "iteration {iteration}: first operation failed: {first_result:?}"
            );
            assert!(
                second_result.is_ok(),
                "iteration {iteration}: second operation failed: {second_result:?}"
            );

            let results = [first_result.unwrap(), second_result.unwrap()];
            assert_eq!(
                results
                    .iter()
                    .filter(|result| matches!(result, EnqueueResult::Enqueued { .. }))
                    .count(),
                1
            );
            assert_eq!(
                results
                    .iter()
                    .filter(|result| matches!(
                        result,
                        EnqueueResult::AlreadyExists {
                            state: MailboxState::Pending
                        }
                    ))
                    .count(),
                1
            );

            let mailbox = SwarmMailbox::new(root.path(), target).unwrap();
            assert_eq!(mailbox.pending_count().unwrap(), 1);
            assert_eq!(sorted_pending_names(&mailbox).len(), 1);
        }
    }

    #[test]
    fn a_claim_cannot_cross_runtime_roots_with_the_same_session_id() {
        let root_a = TempDir::new().unwrap();
        let root_b = TempDir::new().unwrap();
        let target = AgentSessionId::new();
        let mailbox_a = SwarmMailbox::new(root_a.path(), target.clone()).unwrap();
        let mailbox_b = SwarmMailbox::new(root_b.path(), target.clone()).unwrap();
        let item = event(&target, 1, "root-bound claim");

        mailbox_a.enqueue(&item).unwrap();
        let claim = mailbox_a.claim_next().unwrap().unwrap();

        assert!(matches!(
            mailbox_b.ack(&claim),
            Err(MailboxError::InvalidClaim { .. })
        ));
        assert!(matches!(
            mailbox_b.nack(&claim),
            Err(MailboxError::InvalidClaim { .. })
        ));
        assert!(mailbox_b
            .processing_dir_for_test()
            .read_dir()
            .unwrap()
            .next()
            .is_none());

        assert_eq!(mailbox_a.ack(&claim).unwrap(), AckResult::Delivered);
    }

    #[test]
    fn independent_consumers_cannot_claim_the_same_event() {
        let (root, target, mailbox) = setup();
        let events = (0..12)
            .map(|sequence| event(&target, sequence, "queued"))
            .collect::<Vec<_>>();
        for item in &events {
            mailbox.enqueue(item).unwrap();
        }

        let first = SwarmMailbox::new(root.path(), target.clone()).unwrap();
        let second = SwarmMailbox::new(root.path(), target).unwrap();
        let first_results = Arc::new(Mutex::new(Vec::new()));
        let first_results_for_thread = Arc::clone(&first_results);
        let second_results = Arc::clone(&first_results);
        let barrier = Arc::new(Barrier::new(2));
        let first_barrier = Arc::clone(&barrier);
        let second_barrier = Arc::clone(&barrier);
        let expected = events.len();

        let first_thread = thread::spawn(move || {
            first_barrier.wait();
            for _ in 0..expected {
                if let Some(claim) = first.claim_next().unwrap() {
                    first_results_for_thread
                        .lock()
                        .unwrap()
                        .push(claim.event_id().clone());
                }
            }
        });
        let second_thread = thread::spawn(move || {
            second_barrier.wait();
            for _ in 0..expected {
                if let Some(claim) = second.claim_next().unwrap() {
                    second_results
                        .lock()
                        .unwrap()
                        .push(claim.event_id().clone());
                }
            }
        });
        first_thread.join().unwrap();
        second_thread.join().unwrap();

        let claimed = Arc::try_unwrap(first_results)
            .unwrap()
            .into_inner()
            .unwrap();
        assert_eq!(claimed.len(), expected);
        let unique = claimed.iter().collect::<HashSet<_>>();
        assert_eq!(unique.len(), expected);
    }

    #[test]
    fn claim_ack_nack_and_recovery_preserve_identity_and_order() {
        let (root, target, mailbox) = setup();
        let first = event(&target, 2, "first");
        let second = event(&target, 10, "second");
        mailbox.enqueue(&first).unwrap();
        mailbox.enqueue(&second).unwrap();

        let claimed = mailbox.claim_next().unwrap().unwrap();
        assert_eq!(claimed.event_id(), &first.event_id);
        assert_eq!(mailbox.nack(&claimed).unwrap(), NackResult::Requeued);
        let retried = mailbox.claim_next().unwrap().unwrap();
        assert_eq!(retried.event_id(), &first.event_id);
        assert_eq!(mailbox.ack(&retried).unwrap(), AckResult::Delivered);

        let next = mailbox.claim_next().unwrap().unwrap();
        assert_eq!(next.event_id(), &second.event_id);
        drop(mailbox);

        let restarted = SwarmMailbox::new(root.path(), target).unwrap();
        assert_eq!(restarted.recover_processing().unwrap().requeued, 1);
        let recovered = restarted.claim_next().unwrap().unwrap();
        assert_eq!(recovered.event_id(), &second.event_id);
        restarted.ack(&recovered).unwrap();
        assert_eq!(restarted.pending_count().unwrap(), 0);
    }

    #[test]
    fn duplicate_payload_conflicts_do_not_replace_pending_processing_or_delivered() {
        let (_root, target, mailbox) = setup();
        let original = event(&target, 1, "original");
        let mut altered = original.clone();
        altered.body = "altered".into();
        altered.sequence = 99;

        mailbox.enqueue(&original).unwrap();
        assert_eq!(
            mailbox.enqueue(&altered).unwrap(),
            EnqueueResult::AlreadyExists {
                state: MailboxState::Pending
            }
        );
        let claim = mailbox.claim_next().unwrap().unwrap();
        assert_eq!(claim.event().body, "original");
        assert_eq!(
            mailbox.enqueue(&altered).unwrap(),
            EnqueueResult::AlreadyExists {
                state: MailboxState::Processing
            }
        );
        mailbox.ack(&claim).unwrap();
        assert_eq!(
            mailbox.enqueue(&altered).unwrap(),
            EnqueueResult::AlreadyExists {
                state: MailboxState::Delivered
            }
        );
        assert_eq!(
            mailbox
                .delivered_event_for_test(&original.event_id)
                .unwrap()
                .body,
            "original"
        );
    }

    #[test]
    fn malformed_json_is_quarantined_and_does_not_block_a_valid_event() {
        let (_root, target, mailbox) = setup();
        let malformed_name = format!(
            "00000000000000000000-00000000000000000000-{}.json",
            AgentEventId::new()
        );
        fs::write(
            mailbox.pending_dir_for_test().join(&malformed_name),
            b"{not-json",
        )
        .unwrap();
        let valid = event(&target, 1, "valid");
        mailbox.enqueue(&valid).unwrap();

        let claim = mailbox.claim_next().unwrap().unwrap();
        assert_eq!(claim.event_id(), &valid.event_id);
        assert!(mailbox
            .quarantine_dir_for_test()
            .join(&malformed_name)
            .exists());
    }

    #[test]
    fn inconsistent_filename_and_wrong_recipient_are_quarantined_or_rejected() {
        let (_root, target, mailbox) = setup();
        let wrong_target = AgentSessionId::new();
        let wrong_event = event(&wrong_target, 1, "wrong target");
        assert!(matches!(
            mailbox.enqueue(&wrong_event),
            Err(MailboxError::WrongRecipient { .. })
        ));

        let filename_event = event(&target, 2, "filename identity");
        let envelope_event = event(&target, 3, "envelope identity");
        let filename = mailbox.file_name_for_test(&filename_event).unwrap();
        fs::write(
            mailbox.pending_dir_for_test().join(&filename),
            serde_json::to_vec(&envelope_event).unwrap(),
        )
        .unwrap();

        let claim = mailbox.claim_next().unwrap();
        assert!(claim.is_none());
        assert!(mailbox.quarantine_dir_for_test().join(filename).exists());

        let disk_wrong = event(&wrong_target, 4, "disk wrong target");
        let wrong_filename = mailbox.file_name_for_test(&disk_wrong).unwrap();
        fs::write(
            mailbox.pending_dir_for_test().join(&wrong_filename),
            serde_json::to_vec(&disk_wrong).unwrap(),
        )
        .unwrap();
        assert!(mailbox.claim_next().unwrap().is_none());
        assert!(mailbox
            .quarantine_dir_for_test()
            .join(wrong_filename)
            .exists());
    }

    #[test]
    fn invalid_ids_and_filename_segments_cannot_escape_the_mailbox() {
        let root = TempDir::new().unwrap();
        assert!(matches!(
            SwarmMailbox::new(root.path(), AgentSessionId("../escape".into())),
            Err(MailboxError::InvalidIdentifier { .. })
        ));

        let (_root, target, mailbox) = setup();
        let mut invalid_event = event(&target, 1, "invalid id");
        invalid_event.event_id = AgentEventId("../../outside".into());
        assert!(matches!(
            mailbox.enqueue(&invalid_event),
            Err(MailboxError::InvalidIdentifier { .. })
        ));
        for name in ["../escape.json", "..", "", "not-a-mailbox-file.json"] {
            assert!(mailbox.parse_filename_for_test(name).is_err());
        }
    }

    #[test]
    fn restart_recovery_requeues_multiple_processing_claims() {
        let (root, target, mailbox) = setup();
        let events = (0..4)
            .map(|sequence| event(&target, sequence, "recover me"))
            .collect::<Vec<_>>();
        for item in &events {
            mailbox.enqueue(item).unwrap();
        }
        while mailbox.claim_next().unwrap().is_some() {}

        let restarted = SwarmMailbox::new(root.path(), target).unwrap();
        let report = restarted.recover_processing().unwrap();
        assert_eq!(report.requeued, events.len());
        assert_eq!(restarted.pending_count().unwrap(), events.len());
    }

    #[test]
    fn delivered_retention_removes_only_old_delivered_files() {
        let (_root, target, mailbox) = setup();
        let mailbox = mailbox.with_delivered_retention(2);
        for sequence in 0..3 {
            let item = event(&target, sequence, "retain");
            mailbox.enqueue(&item).unwrap();
            let claim = mailbox.claim_next().unwrap().unwrap();
            mailbox.ack(&claim).unwrap();
        }

        assert_eq!(mailbox.delivered_count_for_test(), 2);
        assert_eq!(mailbox.pending_count().unwrap(), 0);
        assert!(mailbox
            .processing_dir_for_test()
            .read_dir()
            .unwrap()
            .next()
            .is_none());
    }

    #[test]
    fn complete_temp_is_promoted_and_partial_temp_is_quarantined() {
        let (root, target, mailbox) = setup();
        let complete = event(&target, 1, "complete temp");
        let complete_temp = mailbox.write_temp_for_test(&complete).unwrap();
        assert!(complete_temp.exists());

        let partial = event(&target, 2, "partial temp");
        let partial_name = format!(".{}.tmp", mailbox.file_name_for_test(&partial).unwrap());
        fs::write(
            mailbox.pending_dir_for_test().join(&partial_name),
            b"partial",
        )
        .unwrap();

        let restarted = SwarmMailbox::new(root.path(), target).unwrap();
        let report = restarted.recover_processing().unwrap();
        assert_eq!(report.promoted, 1);
        assert_eq!(report.quarantined, 1);
        let claim = restarted.claim_next().unwrap().unwrap();
        assert_eq!(claim.event_id(), &complete.event_id);
        restarted.ack(&claim).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_runtime_root_symlink_is_allowed_and_canonicalized() {
        use std::os::unix::fs::symlink;

        let link_parent = TempDir::new().unwrap();
        let real_root = TempDir::new().unwrap();
        let root_link = link_parent.path().join("runtime-root");
        symlink(real_root.path(), &root_link).unwrap();

        let target = AgentSessionId::new();
        let mailbox = SwarmMailbox::new(&root_link, target).unwrap();
        assert_eq!(
            mailbox.runtime_root(),
            fs::canonicalize(real_root.path()).unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn mailbox_and_state_symlinks_are_rejected_without_touching_external_paths() {
        use std::os::unix::fs::symlink;

        let root = TempDir::new().unwrap();
        let outside_mailbox = TempDir::new().unwrap();
        let target = AgentSessionId::new();
        fs::create_dir(root.path().join("mailboxes")).unwrap();
        symlink(
            outside_mailbox.path(),
            root.path().join("mailboxes").join(target.as_str()),
        )
        .unwrap();
        assert!(matches!(
            SwarmMailbox::new(root.path(), target.clone()),
            Err(MailboxError::UnsafeLayout { .. })
        ));
        assert!(outside_mailbox.path().read_dir().unwrap().next().is_none());

        let root = TempDir::new().unwrap();
        let outside_state = TempDir::new().unwrap();
        let mailbox = SwarmMailbox::new(root.path(), target.clone()).unwrap();
        fs::remove_dir(mailbox.pending_dir_for_test()).unwrap();
        symlink(outside_state.path(), mailbox.pending_dir_for_test()).unwrap();

        assert!(matches!(
            mailbox.pending_count(),
            Err(MailboxError::UnsafeLayout { .. })
        ));
        assert!(outside_state.path().read_dir().unwrap().next().is_none());

        let root = TempDir::new().unwrap();
        let outside_lock = TempDir::new().unwrap();
        let mailbox = SwarmMailbox::new(root.path(), target).unwrap();
        let external_lock = outside_lock.path().join("lock");
        fs::write(&external_lock, b"sentinel").unwrap();
        symlink(
            &external_lock,
            mailbox.mailbox_dir_for_test().join(".mailbox.lock"),
        )
        .unwrap();

        assert!(matches!(
            mailbox.pending_count(),
            Err(MailboxError::UnsafeLayout { .. })
        ));
        assert_eq!(fs::read(&external_lock).unwrap(), b"sentinel");
    }

    #[test]
    fn crash_after_pending_rename_leaves_one_deliverable_copy() {
        let (root, target, mailbox) = setup();
        let item = event(&target, 1, "after pending rename");
        mailbox.enqueue(&item).unwrap();
        drop(mailbox);

        let restarted = SwarmMailbox::new(root.path(), target).unwrap();
        let claim = restarted.claim_next().unwrap().unwrap();
        assert_eq!(claim.event_id(), &item.event_id);
        restarted.ack(&claim).unwrap();
        assert_eq!(restarted.delivered_count_for_test(), 1);
    }

    #[test]
    fn crash_after_claim_is_recovered_without_duplication() {
        let (root, target, mailbox) = setup();
        let item = event(&target, 1, "after claim");
        mailbox.enqueue(&item).unwrap();
        let claim = mailbox.claim_next().unwrap().unwrap();
        assert_eq!(claim.event_id(), &item.event_id);
        drop(claim);
        drop(mailbox);

        let restarted = SwarmMailbox::new(root.path(), target).unwrap();
        assert_eq!(restarted.recover_processing().unwrap().requeued, 1);
        let recovered = restarted.claim_next().unwrap().unwrap();
        assert_eq!(recovered.event_id(), &item.event_id);
        restarted.ack(&recovered).unwrap();
    }

    #[test]
    fn append_crash_recovery_uses_session_event_index_before_ack() {
        let (root, target, mailbox) = setup();
        let item = event(&target, 1, "append before crash");
        mailbox.enqueue(&item).unwrap();
        let claim = mailbox.claim_next().unwrap().unwrap();

        let session_root = root.path().join("sessions");
        let mut session = SessionStore::new_in_dir(&session_root, target.as_str()).unwrap();
        session
            .append(&SessionEntry::AgentEvent {
                event: claim.event().clone(),
                ts: "2026-08-02T00:00:00Z".into(),
            })
            .unwrap();
        assert!(session.contains_event_id(&item.event_id));
        drop(session);
        drop(claim);
        drop(mailbox);

        let restarted_session = SessionStore::new_in_dir(&session_root, target.as_str()).unwrap();
        let loaded_before_replay = restarted_session.load().unwrap();
        assert!(loaded_before_replay.iter().any(
            |entry| matches!(entry, SessionEntry::AgentEvent { event, .. } if event.event_id == item.event_id)
        ));
        assert!(restarted_session.contains_event_id(&item.event_id));

        let restarted = SwarmMailbox::new(root.path(), target.clone()).unwrap();
        restarted.recover_processing().unwrap();
        let replay = restarted.claim_next().unwrap().unwrap();
        if restarted_session.contains_event_id(replay.event_id()) {
            restarted.ack(&replay).unwrap();
        } else {
            panic!("recovered event was not found in the session index");
        }

        let entries = restarted_session.load().unwrap();
        assert_eq!(
            entries
                .iter()
                .filter(|entry| matches!(entry, SessionEntry::AgentEvent { event, .. } if event.event_id == item.event_id))
                .count(),
            1
        );
        assert_eq!(restarted.delivered_count_for_test(), 1);
    }

    #[test]
    fn crash_before_ack_requeues_exactly_one_claim() {
        let (root, target, mailbox) = setup();
        let item = event(&target, 1, "before ack");
        mailbox.enqueue(&item).unwrap();
        let claim = mailbox.claim_next().unwrap().unwrap();
        drop(claim);
        drop(mailbox);

        let restarted = SwarmMailbox::new(root.path(), target).unwrap();
        assert_eq!(restarted.recover_processing().unwrap().requeued, 1);
        let recovered = restarted.claim_next().unwrap().unwrap();
        restarted.ack(&recovered).unwrap();
        assert!(restarted.claim_next().unwrap().is_none());
        assert_eq!(restarted.delivered_count_for_test(), 1);
    }

    #[test]
    fn production_constructor_uses_blazer_dir_runtime_root() {
        let guard = crate::test_support::blazer_home_guard();
        let target = AgentSessionId::new();
        let mailbox = SwarmMailbox::for_session(target.clone()).unwrap();
        // The folder the mailbox reports is the real one, and on Windows
        // `canonicalize` answers with the `\\?\` form; the expectation goes
        // through the same door (lote 130).
        assert_eq!(
            mailbox.mailbox_dir_for_test(),
            std::fs::canonicalize(guard.path())
                .unwrap()
                .join("swarm-runtime")
                .join("mailboxes")
                .join(target.as_str())
        );
    }

    #[test]
    fn new_handle_recreates_missing_directories_and_sees_existing_pending() {
        let root = TempDir::new().unwrap();
        let target = AgentSessionId::new();
        let first = SwarmMailbox::new(root.path(), target.clone()).unwrap();
        let item = event(&target, 1, "restart");
        first.enqueue(&item).unwrap();
        drop(first);

        let restarted = SwarmMailbox::new(root.path(), target).unwrap();
        assert_eq!(restarted.pending_count().unwrap(), 1);
        assert!(restarted.pending_dir_for_test().exists());
        assert!(restarted.processing_dir_for_test().exists());
        assert!(restarted.delivered_dir_for_test().exists());
        assert!(restarted.quarantine_dir_for_test().exists());
    }
}
