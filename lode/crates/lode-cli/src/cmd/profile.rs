//! Offline compatibility check for the public PSina installation list.
//! This is not an enrollment decision. Never echo file contents or parser errors.

use crate::error::{OpError, OpResult};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

// The only published suite v1 pairing. Its label does not attest a pinned read.
const M10: &str = "1.0+psina.740450a4";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    schema_version: u64,
    issuer: String,
    installations: Vec<Installation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Installation {
    product: String,
    instance: String,
    installation_id: String,
    origin: String,
    client_id: String,
    product_version: String,
    adapter_version: String,
    contract_version: u64,
    capability_version: u64,
    capabilities: Vec<String>,
    projects: Vec<Mapping>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Mapping {
    Depot {
        project_id: String,
        local_project: String,
        depot: String,
        depot_id: u64,
    },
    Other {
        project_id: String,
        local_project: String,
    },
}

#[derive(Debug)]
enum Problem {
    Unavailable,
    Invalid,
    Version,
    Binding,
    Operation,
}

fn report(compatible: bool) -> Value {
    json!({
        "product": "lode", "stage": "profile",
        "version": env!("CARGO_PKG_VERSION"), "build": lode_build::VERSION,
        "api": lode_proto::consts::API_VERSION,
        "profile_compatible": compatible,
        "online_checked": false, "adapter_verified": false,
        "identity_checked": false, "resource_access": "not_checked",
    })
}

impl Problem {
    fn error(self) -> OpError {
        let (code, message) = match self {
            Self::Unavailable => (
                "profile_unavailable",
                "Select a readable local profile file",
            ),
            Self::Invalid => (
                "invalid_profile",
                "Check the profile fields and HTTPS origins",
            ),
            Self::Version => (
                "unsupported_version",
                "Use the supported suite v1 profile and Lode adapter versions",
            ),
            Self::Binding => (
                "binding_mismatch",
                "Check installation, client and project mappings for conflicts",
            ),
            Self::Operation => (
                "unsupported_operation",
                "Check the declared Lode operations against the pilot profile",
            ),
        };
        OpError::failed(code, message).with_details(report(false))
    }
}

fn name(s: &str, max: usize, extra: &str) -> bool {
    s.len() <= max
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

// Parse locally. Comparing the canonical origin also excludes credentials,
// query strings, paths, fragments and non-canonical port spellings.
fn host(origin: &str) -> Result<String, Problem> {
    let url = reqwest::Url::parse(origin).map_err(|_| Problem::Invalid)?;
    if url.scheme() != "https"
        || url.port() == Some(0)
        || url.origin().ascii_serialization() != origin
    {
        return Err(Problem::Invalid);
    }
    let host = url.host_str().ok_or(Problem::Invalid)?;
    if !host
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
    {
        return Err(Problem::Invalid);
    }
    Ok(host.to_owned())
}

impl Installation {
    fn validate(&self) -> Result<(), Problem> {
        if self.contract_version != 1 || self.capability_version != 1 {
            return Err(Problem::Version);
        }
        let lode = self.product == "lode";
        if !matches!(self.product.as_str(), "lode" | "smelter" | "shnir")
            || !name(&self.instance, 128, "._-")
            || !name(&self.installation_id, 96, "_-")
            || !(1..=256).contains(&self.client_id.len())
            || !self
                .client_id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
            || !name(&self.product_version, 128, "._-")
            || !name(&self.adapter_version, 128, ".+_-")
            || self.projects.is_empty()
        {
            return Err(Problem::Invalid);
        }
        if lode && (self.product_version != "0.5.4" || self.adapter_version != M10) {
            return Err(Problem::Version);
        }
        let mut operations = HashSet::new();
        for operation in &self.capabilities {
            if !name(operation, 128, "._-") || !operations.insert(operation) {
                return Err(Problem::Invalid);
            }
            if lode && !matches!(operation.as_str(), "revision.read" | "shelf.propose") {
                return Err(Problem::Operation);
            }
        }

        let mut projects = HashSet::new();
        let mut locals = HashSet::new();
        let mut depots = HashSet::new();
        for mapping in &self.projects {
            let (project, local) = match mapping {
                Mapping::Depot {
                    project_id,
                    local_project,
                    depot,
                    depot_id,
                } if lode => {
                    if !(1..=9_007_199_254_740_991).contains(depot_id) {
                        return Err(Problem::Invalid);
                    }
                    if depot != local_project || !depots.insert(depot_id) {
                        return Err(Problem::Binding);
                    }
                    (project_id, local_project)
                }
                Mapping::Other {
                    project_id,
                    local_project,
                } if !lode => (project_id, local_project),
                _ => return Err(Problem::Invalid),
            };
            if !name(project, 96, "_-") || !name(local, 96, "_-") {
                return Err(Problem::Invalid);
            }
            if !projects.insert(project) || !locals.insert(local) {
                return Err(Problem::Binding);
            }
        }
        Ok(())
    }
}

fn validate(profile: Profile) -> Result<Value, Problem> {
    let issuer = host(&profile.issuer)?;
    let mut ids = HashSet::new();
    let mut clients = HashSet::new();
    let mut instances = HashSet::new();
    let mut installations = Vec::new();
    for entry in &profile.installations {
        entry.validate()?;
        if host(&entry.origin)? == issuer
            || !ids.insert(&entry.installation_id)
            || !clients.insert(&entry.client_id)
            || !instances.insert((&entry.product, &entry.instance))
        {
            return Err(Problem::Binding);
        }
        if entry.product == "lode" {
            // Only allowlisted operation names may reach the output.
            let human: Vec<_> = entry
                .capabilities
                .iter()
                .filter(|op| *op == "revision.read")
                .collect();
            installations.push(json!({
                "adapter_version": M10,
                "roles": {"human": human, "agent": entry.capabilities, "service": []}
            }));
        }
    }
    if installations.is_empty() {
        return Err(Problem::Binding);
    }
    let mut result = report(true);
    result["schema_version"] = json!(profile.schema_version);
    result["profile_mode"] = json!("connected");
    result["installations"] = json!(installations);
    result["pinned_read"] = json!(false);
    Ok(result)
}

fn read(dir: Option<&Path>, file: &Path) -> Result<Profile, Problem> {
    let path = dir.unwrap_or_else(|| Path::new("")).join(file);
    // Do not open a UNC share, device or named pipe as an offline profile.
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        use std::path::Prefix;
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return Err(Problem::Unavailable);
        }
    }
    if !path.is_file() {
        return Err(Problem::Unavailable);
    }
    let bytes = fs::read(path).map_err(|_| Problem::Unavailable)?;
    // Identify future schemas before applying v1 rules. Serde structs also
    // accept positional arrays, which are not part of the JSON contract.
    let doc: Value = serde_json::from_slice(&bytes).map_err(|_| Problem::Invalid)?;
    match doc["schema_version"].as_u64() {
        Some(1) => {}
        Some(_) => return Err(Problem::Version),
        None => return Err(Problem::Invalid),
    }
    for entry in doc["installations"].as_array().ok_or(Problem::Invalid)? {
        let projects = entry["projects"].as_array().ok_or(Problem::Invalid)?;
        if !projects.iter().all(Value::is_object) {
            return Err(Problem::Invalid);
        }
    }
    // Parse the original bytes so duplicate fields are rejected too.
    serde_json::from_slice(&bytes).map_err(|_| Problem::Invalid)
}

/// Check only the supplied file. No product credentials or clients are needed.
pub(crate) fn check(dir: Option<&Path>, file: &Path) -> OpResult<Value> {
    read(dir, file).and_then(validate).map_err(Problem::error)
}
