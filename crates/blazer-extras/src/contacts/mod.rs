//! Native Contacts Connector (`contacts_read`, `contacts_write`).
//!
//! Resolves names, aliases, roles, organizations, and email addresses
//! (`nombre <-> correo`) for Mail, Calendar, GitHub, and personal assistant
//! workflows without requiring Google Contacts OAuth.
//!
//! Storage lives in `~/.blazer/contacts.json` (overridable via
//! `BLAZER_CONTACTS_PATH`), with built-in vCard (`.vcf`) import and export so
//! the person can sync with CardDAV, Nextcloud, Thunderbird, Apple/Android
//! Contacts, or `mail-hub`.

use crate::ToolResult;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContactEntry {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emails: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phones: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ContactsStore {
    #[serde(default)]
    pub contacts: Vec<ContactEntry>,
}

impl ContactsStore {
    pub fn default_path() -> Result<PathBuf> {
        if let Ok(custom) = std::env::var("BLAZER_CONTACTS_PATH") {
            let trimmed = custom.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed));
            }
        }
        let home = dirs::home_dir().ok_or_else(|| anyhow!("Could not resolve home directory"))?;
        Ok(home.join(".blazer").join("contacts.json"))
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read contacts file {}", path.display()))?;
        if raw.trim().is_empty() {
            return Ok(Self::default());
        }
        // Accept either `{"contacts": [...]}` or a bare `[...]` array.
        if let Ok(store) = serde_json::from_str::<ContactsStore>(&raw) {
            return Ok(store);
        }
        if let Ok(contacts) = serde_json::from_str::<Vec<ContactEntry>>(&raw) {
            return Ok(Self { contacts });
        }
        Err(anyhow!(
            "Invalid JSON structure in contacts file {}",
            path.display()
        ))
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create directory {}", parent.display()))?;
        }
        let serialized = serde_json::to_string_pretty(self)?;
        std::fs::write(path, format!("{serialized}\n"))
            .with_context(|| format!("Failed to write contacts file {}", path.display()))
    }
}

fn slugify_id(input: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                slug.push(lower);
            }
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "contact".to_string()
    } else {
        trimmed
    }
}

fn now_iso_date() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

fn string_list_arg(args: &Value, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
        Some(Value::String(single)) => single
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    }
}

fn format_contact_card(entry: &ContactEntry) -> String {
    let mut lines = Vec::new();
    let mut header = format!("- **{}** (`{}`)", entry.name, entry.id);
    if let Some(role) = entry.role.as_deref().filter(|s| !s.is_empty()) {
        if let Some(org) = entry.organization.as_deref().filter(|s| !s.is_empty()) {
            header.push_str(&format!(" — {role} @ {org}"));
        } else {
            header.push_str(&format!(" — {role}"));
        }
    } else if let Some(org) = entry.organization.as_deref().filter(|s| !s.is_empty()) {
        header.push_str(&format!(" — {org}"));
    }
    lines.push(header);

    if !entry.emails.is_empty() {
        lines.push(format!("  - Emails: {}", entry.emails.join(", ")));
    }
    if !entry.aliases.is_empty() {
        lines.push(format!("  - Aliases: {}", entry.aliases.join(", ")));
    }
    if !entry.phones.is_empty() {
        lines.push(format!("  - Phones: {}", entry.phones.join(", ")));
    }
    if !entry.tags.is_empty() {
        lines.push(format!("  - Tags: {}", entry.tags.join(", ")));
    }
    if let Some(notes) = entry.notes.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!("  - Notes: {notes}"));
    }
    lines.join("\n")
}

fn matches_query(entry: &ContactEntry, query: &str) -> bool {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if terms.is_empty() {
        return true;
    }

    let haystack = format!(
        "{} {} {} {} {} {} {} {} {}",
        entry.id,
        entry.name,
        entry.aliases.join(" "),
        entry.emails.join(" "),
        entry.phones.join(" "),
        entry.organization.as_deref().unwrap_or(""),
        entry.role.as_deref().unwrap_or(""),
        entry.tags.join(" "),
        entry.notes.as_deref().unwrap_or("")
    )
    .to_lowercase();

    terms.iter().all(|term| haystack.contains(term))
}

fn export_to_vcard(contacts: &[&ContactEntry]) -> String {
    let mut out = String::new();
    for c in contacts {
        out.push_str("BEGIN:VCARD\r\nVERSION:3.0\r\n");
        out.push_str(&format!("UID:{}\r\n", c.id));
        out.push_str(&format!("FN:{}\r\n", c.name));
        if !c.aliases.is_empty() {
            out.push_str(&format!("NICKNAME:{}\r\n", c.aliases.join(",")));
        }
        for email in &c.emails {
            out.push_str(&format!("EMAIL;TYPE=INTERNET:{email}\r\n"));
        }
        for phone in &c.phones {
            out.push_str(&format!("TEL;TYPE=CELL:{phone}\r\n"));
        }
        if let Some(org) = c.organization.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(&format!("ORG:{org}\r\n"));
        }
        if let Some(role) = c.role.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(&format!("TITLE:{role}\r\n"));
        }
        if !c.tags.is_empty() {
            out.push_str(&format!("CATEGORIES:{}\r\n", c.tags.join(",")));
        }
        if let Some(notes) = c.notes.as_deref().filter(|s| !s.is_empty()) {
            let escaped = notes.replace('\r', "").replace('\n', "\\n");
            out.push_str(&format!("NOTE:{escaped}\r\n"));
        }
        out.push_str("END:VCARD\r\n");
    }
    out
}

pub fn parse_vcards(vcf: &str) -> Vec<ContactEntry> {
    let mut results = Vec::new();
    let mut in_card = false;
    let mut name = String::new();
    let mut fallback_n = String::new();
    let mut uid = String::new();
    let mut aliases: Vec<String> = Vec::new();
    let mut emails: Vec<String> = Vec::new();
    let mut phones: Vec<String> = Vec::new();
    let mut organization = None;
    let mut role = None;
    let mut tags = Vec::new();
    let mut notes = None;

    for raw_line in vcf.lines() {
        let line = raw_line.trim();
        if line.eq_ignore_ascii_case("BEGIN:VCARD") {
            in_card = true;
            name.clear();
            fallback_n.clear();
            uid.clear();
            aliases.clear();
            emails.clear();
            phones.clear();
            organization = None;
            role = None;
            tags.clear();
            notes = None;
            continue;
        }
        if line.eq_ignore_ascii_case("END:VCARD") {
            if in_card {
                let final_name = if !name.is_empty() {
                    name.clone()
                } else if !fallback_n.is_empty() {
                    fallback_n.clone()
                } else if let Some(first_email) = emails.first() {
                    first_email
                        .split('@')
                        .next()
                        .unwrap_or(first_email)
                        .to_string()
                } else {
                    String::new()
                };

                if !final_name.is_empty() || !emails.is_empty() {
                    let id = if !uid.is_empty() {
                        slugify_id(&uid)
                    } else {
                        slugify_id(&final_name)
                    };
                    results.push(ContactEntry {
                        id,
                        name: final_name,
                        aliases: aliases.clone(),
                        emails: emails.clone(),
                        phones: phones.clone(),
                        organization: organization.clone(),
                        role: role.clone(),
                        tags: tags.clone(),
                        notes: notes.clone(),
                        updated_at: now_iso_date(),
                    });
                }
            }
            in_card = false;
            continue;
        }
        if !in_card {
            continue;
        }
        let Some((prop, val)) = line.split_once(':') else {
            continue;
        };
        let val = val.trim();
        if val.is_empty() {
            continue;
        }
        let key = prop
            .split(';')
            .next()
            .unwrap_or(prop)
            .trim()
            .to_ascii_uppercase();
        match key.as_str() {
            "FN" => name = val.to_string(),
            "N" => {
                // N:Last;First;Middle;Prefix;Suffix
                let parts: Vec<&str> = val
                    .split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if parts.len() >= 2 {
                    fallback_n = format!("{} {}", parts[1], parts[0]);
                } else if let Some(first) = parts.first() {
                    fallback_n = (*first).to_string();
                }
            }
            "UID" => uid = val.to_string(),
            "NICKNAME" => {
                for item in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    if !aliases
                        .iter()
                        .any(|a: &String| a.eq_ignore_ascii_case(item))
                    {
                        aliases.push(item.to_string());
                    }
                }
            }
            "EMAIL" => {
                if !emails.iter().any(|e: &String| e.eq_ignore_ascii_case(val)) {
                    emails.push(val.to_string());
                }
            }
            "TEL" => {
                if !phones.iter().any(|p: &String| p == val) {
                    phones.push(val.to_string());
                }
            }
            "ORG" => {
                let cleaned = val.trim_matches(';').replace(';', " / ");
                if !cleaned.is_empty() {
                    organization = Some(cleaned);
                }
            }
            "TITLE" | "ROLE" => {
                role = Some(val.to_string());
            }
            "CATEGORIES" => {
                for item in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    if !tags.iter().any(|t: &String| t.eq_ignore_ascii_case(item)) {
                        tags.push(item.to_string());
                    }
                }
            }
            "NOTE" => {
                notes = Some(val.replace("\\n", "\n"));
            }
            _ => {}
        }
    }
    results
}

pub async fn contacts_read(args: &Value) -> Result<ToolResult> {
    let store_path = ContactsStore::default_path()?;
    contacts_read_at(args, &store_path)
}

pub fn contacts_read_at(args: &Value, store_path: &Path) -> Result<ToolResult> {
    let store = ContactsStore::load_from(store_path)?;
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let id = args
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let tag_filter = args
        .get("tag")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let org_filter = args
        .get("organization")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let default_action = if id.is_some() {
        "get"
    } else if query.is_some() {
        "search"
    } else {
        "list"
    };
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or(default_action)
        .trim()
        .to_lowercase();

    match action.as_str() {
        "get" => {
            let target = id
                .or(query)
                .ok_or_else(|| anyhow!("contacts_read(action='get') requires `id` or `query`"))?;
            let target_lower = target.to_lowercase();
            let found = store.contacts.iter().find(|c| {
                c.id.eq_ignore_ascii_case(target)
                    || c.name.eq_ignore_ascii_case(target)
                    || c.aliases.iter().any(|a| a.eq_ignore_ascii_case(target))
                    || c.emails.iter().any(|e| e.eq_ignore_ascii_case(target))
                    || c.name.to_lowercase().contains(&target_lower)
            });
            match found {
                Some(entry) => Ok(ToolResult::ok(format_contact_card(entry))),
                None => Ok(ToolResult::ok(format!(
                    "No contact found matching `{target}` in `{}`.",
                    store_path.display()
                ))),
            }
        }
        "search" | "lookup" | "list" => {
            let mut matches: Vec<&ContactEntry> = store
                .contacts
                .iter()
                .filter(|c| {
                    if let Some(q) = query {
                        if !matches_query(c, q) {
                            return false;
                        }
                    }
                    if let Some(tag) = tag_filter {
                        if !c.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                            return false;
                        }
                    }
                    if let Some(org) = org_filter {
                        let org_lower = org.to_lowercase();
                        let entry_org = c.organization.as_deref().unwrap_or("").to_lowercase();
                        if !entry_org.contains(&org_lower) {
                            return false;
                        }
                    }
                    true
                })
                .collect();

            matches.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

            if matches.is_empty() {
                if store.contacts.is_empty() {
                    return Ok(ToolResult::ok(format!(
                        "Address book is currently empty (`{}`). Use `contacts_write` to add or import contacts.",
                        store_path.display()
                    )));
                }
                return Ok(ToolResult::ok(format!(
                    "No contacts matched the filter (total contacts in book: {}).",
                    store.contacts.len()
                )));
            }

            let mut out = format!(
                "Contacts ({} matched / {} total):\n",
                matches.len(),
                store.contacts.len()
            );
            for entry in matches {
                out.push('\n');
                out.push_str(&format_contact_card(entry));
            }
            Ok(ToolResult::ok(out))
        }
        "export_vcf" | "vcf" => {
            let matches: Vec<&ContactEntry> = store
                .contacts
                .iter()
                .filter(|c| query.map_or(true, |q| matches_query(c, q)))
                .collect();
            let vcf = export_to_vcard(&matches);
            Ok(ToolResult::ok(format!(
                "Exported {} contact(s) in vCard 3.0 format:\n\n```vcard\n{}```",
                matches.len(),
                vcf
            )))
        }
        other => Err(anyhow!(
            "Unknown contacts_read action `{other}`. Valid actions: search, list, get, export_vcf."
        )),
    }
}

pub async fn contacts_write(args: &Value) -> Result<ToolResult> {
    let store_path = ContactsStore::default_path()?;
    contacts_write_at(args, &store_path)
}

pub fn contacts_write_at(args: &Value, store_path: &Path) -> Result<ToolResult> {
    let mut store = ContactsStore::load_from(store_path)?;
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("upsert")
        .trim()
        .to_lowercase();

    match action.as_str() {
        "upsert" | "save" | "add" | "update" => {
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let explicit_id = args
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let mut emails = string_list_arg(args, "emails");
            if let Some(single_email) = args
                .get("email")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !emails.iter().any(|e| e.eq_ignore_ascii_case(single_email)) {
                    emails.insert(0, single_email.to_string());
                }
            }
            let mut aliases = string_list_arg(args, "aliases");
            if let Some(single_alias) = args
                .get("alias")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !aliases.iter().any(|a| a.eq_ignore_ascii_case(single_alias)) {
                    aliases.push(single_alias.to_string());
                }
            }
            let mut phones = string_list_arg(args, "phones");
            if let Some(single_phone) = args
                .get("phone")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !phones.iter().any(|p| p == single_phone) {
                    phones.push(single_phone.to_string());
                }
            }
            let tags = string_list_arg(args, "tags");
            let organization = args
                .get("organization")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .map(String::from);
            let role = args
                .get("role")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .map(String::from);
            let notes = args
                .get("notes")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .map(String::from);

            let existing_idx = store.contacts.iter().position(|c| {
                if let Some(id) = explicit_id {
                    if c.id.eq_ignore_ascii_case(id) {
                        return true;
                    }
                }
                if let Some(n) = name {
                    if c.name.eq_ignore_ascii_case(n) {
                        return true;
                    }
                }
                emails
                    .iter()
                    .any(|e| c.emails.iter().any(|ce| ce.eq_ignore_ascii_case(e)))
            });

            if let Some(idx) = existing_idx {
                let existing = &mut store.contacts[idx];
                if let Some(n) = name {
                    existing.name = n.to_string();
                }
                if let Some(id) = explicit_id {
                    existing.id = slugify_id(id);
                }
                for email in emails {
                    if !existing
                        .emails
                        .iter()
                        .any(|e| e.eq_ignore_ascii_case(&email))
                    {
                        existing.emails.push(email);
                    }
                }
                for alias in aliases {
                    if !existing
                        .aliases
                        .iter()
                        .any(|a| a.eq_ignore_ascii_case(&alias))
                    {
                        existing.aliases.push(alias);
                    }
                }
                for phone in phones {
                    if !existing.phones.iter().any(|p| p == &phone) {
                        existing.phones.push(phone);
                    }
                }
                for tag in tags {
                    if !existing.tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                        existing.tags.push(tag);
                    }
                }
                if let Some(org) = organization {
                    existing.organization = (!org.is_empty()).then_some(org);
                }
                if let Some(r) = role {
                    existing.role = (!r.is_empty()).then_some(r);
                }
                if let Some(n) = notes {
                    existing.notes = (!n.is_empty()).then_some(n);
                }
                existing.updated_at = now_iso_date();
                let card = format_contact_card(existing);
                store.save_to(store_path)?;
                Ok(ToolResult::ok(format!("Updated contact:\n{card}")))
            } else {
                let resolved_name = name
                    .map(String::from)
                    .or_else(|| {
                        emails
                            .first()
                            .map(|e| e.split('@').next().unwrap_or(e).to_string())
                    })
                    .ok_or_else(|| {
                        anyhow!("Creating a new contact requires at least `name` or `email`")
                    })?;
                let resolved_id = explicit_id
                    .map(slugify_id)
                    .unwrap_or_else(|| slugify_id(&resolved_name));
                let entry = ContactEntry {
                    id: resolved_id,
                    name: resolved_name,
                    aliases,
                    emails,
                    phones,
                    organization: organization.filter(|s| !s.is_empty()),
                    role: role.filter(|s| !s.is_empty()),
                    tags,
                    notes: notes.filter(|s| !s.is_empty()),
                    updated_at: now_iso_date(),
                };
                let card = format_contact_card(&entry);
                store.contacts.push(entry);
                store.save_to(store_path)?;
                Ok(ToolResult::ok(format!("Saved new contact:\n{card}")))
            }
        }
        "delete" | "remove" => {
            let target = args
                .get("id")
                .or_else(|| args.get("email"))
                .or_else(|| args.get("name"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    anyhow!("contacts_write(action='delete') requires `id`, `email`, or `name`")
                })?;

            let before = store.contacts.len();
            store.contacts.retain(|c| {
                !c.id.eq_ignore_ascii_case(target)
                    && !c.name.eq_ignore_ascii_case(target)
                    && !c.emails.iter().any(|e| e.eq_ignore_ascii_case(target))
            });
            let removed = before.saturating_sub(store.contacts.len());
            if removed == 0 {
                return Ok(ToolResult::ok(format!(
                    "No contact matched `{target}`; nothing deleted."
                )));
            }
            store.save_to(store_path)?;
            Ok(ToolResult::ok(format!(
                "Deleted {removed} contact(s) matching `{target}`."
            )))
        }
        "import_vcf" => {
            let raw_vcf = if let Some(content) = args
                .get("vcf_content")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
            {
                content.to_string()
            } else if let Some(path_str) = args
                .get("path")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let security = blazer_common::tools::SecurityRules::default();
                if security.is_path_blocked(path_str) || path_str.contains(".blazer/auth.json") {
                    return Err(anyhow!("Blocked sensitive file path `{path_str}`"));
                }
                let ext_ok = Path::new(path_str)
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| {
                        e.eq_ignore_ascii_case("vcf") || e.eq_ignore_ascii_case("vcard")
                    });
                if !ext_ok {
                    return Err(anyhow!(
                        "contacts_write(action='import_vcf') only accepts `.vcf` or `.vcard` files"
                    ));
                }
                std::fs::read_to_string(path_str)
                    .with_context(|| format!("Failed to read vCard file {path_str}"))?
            } else {
                return Err(anyhow!(
                    "contacts_write(action='import_vcf') requires `path` or `vcf_content`"
                ));
            };

            let imported = parse_vcards(&raw_vcf);
            if imported.is_empty() {
                return Err(anyhow!("No valid BEGIN:VCARD entries found to import"));
            }

            let mut added = 0usize;
            let mut updated = 0usize;
            for incoming in imported {
                if let Some(existing) = store.contacts.iter_mut().find(|c| {
                    c.id.eq_ignore_ascii_case(&incoming.id)
                        || c.name.eq_ignore_ascii_case(&incoming.name)
                        || incoming
                            .emails
                            .iter()
                            .any(|ie| c.emails.iter().any(|ce| ce.eq_ignore_ascii_case(ie)))
                }) {
                    for e in incoming.emails {
                        if !existing.emails.iter().any(|ce| ce.eq_ignore_ascii_case(&e)) {
                            existing.emails.push(e);
                        }
                    }
                    for a in incoming.aliases {
                        if !existing
                            .aliases
                            .iter()
                            .any(|ca| ca.eq_ignore_ascii_case(&a))
                        {
                            existing.aliases.push(a);
                        }
                    }
                    for p in incoming.phones {
                        if !existing.phones.iter().any(|cp| cp == &p) {
                            existing.phones.push(p);
                        }
                    }
                    if existing.organization.is_none() {
                        existing.organization = incoming.organization;
                    }
                    if existing.role.is_none() {
                        existing.role = incoming.role;
                    }
                    if existing.notes.is_none() {
                        existing.notes = incoming.notes;
                    }
                    existing.updated_at = now_iso_date();
                    updated += 1;
                } else {
                    store.contacts.push(incoming);
                    added += 1;
                }
            }
            store.save_to(store_path)?;
            Ok(ToolResult::ok(format!(
                "Imported vCard contacts: {added} added, {updated} updated (total: {}).",
                store.contacts.len()
            )))
        }
        other => Err(anyhow!(
            "Unknown contacts_write action `{other}`. Valid actions: upsert, delete, import_vcf."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    #[test]
    fn contacts_upsert_search_and_vcard_roundtrip() {
        let dir = TempDir::new().unwrap();
        let store_path = dir.path().join("contacts.json");

        let r1 = contacts_write_at(
            &json!({
                "action": "upsert",
                "name": "Ana García",
                "aliases": ["Ana", "anag"],
                "email": "ana@example.com",
                "organization": "Example",
                "role": "Hardware Lead",
                "tags": ["pcb", "esp32"],
                "notes": "Responsable de revisión de esquemáticos ESP32-P4"
            }),
            &store_path,
        )
        .unwrap();
        assert!(r1.success);
        assert!(r1.output.contains("Ana García"));

        // Upsert by alias/name adds a second email without duplicating the contact
        let r2 = contacts_write_at(
            &json!({
                "action": "upsert",
                "name": "Ana García",
                "email": "ana.personal@proton.me"
            }),
            &store_path,
        )
        .unwrap();
        assert!(r2.output.contains("ana@example.com"));
        assert!(r2.output.contains("ana.personal@proton.me"));

        // Lookup by alias or email or role resolves nombre <-> correo
        let search_by_alias =
            contacts_read_at(&json!({"action": "search", "query": "anag"}), &store_path).unwrap();
        assert!(search_by_alias.output.contains("Ana García"));
        assert!(search_by_alias.output.contains("ana@example.com"));

        let search_by_email = contacts_read_at(
            &json!({"action": "search", "query": "ana@example.com"}),
            &store_path,
        )
        .unwrap();
        assert!(search_by_email.output.contains("Hardware Lead @ Example"));

        // Export vCard and import into a second store
        let exported = contacts_read_at(&json!({"action": "export_vcf"}), &store_path).unwrap();
        assert!(exported.output.contains("BEGIN:VCARD"));
        assert!(exported.output.contains("FN:Ana García"));

        let store_path_2 = dir.path().join("contacts2.json");
        let vcf_block = exported
            .output
            .split("```vcard\n")
            .nth(1)
            .unwrap()
            .split("```")
            .next()
            .unwrap();
        let import_res = contacts_write_at(
            &json!({
                "action": "import_vcf",
                "vcf_content": vcf_block
            }),
            &store_path_2,
        )
        .unwrap();
        assert!(import_res.output.contains("1 added"));
    }
}

/// What this connector teaches the model when it is on.
pub const GUIDE: &str = include_str!("guide.md");
