use super::*;

/// One exchange of the person document with this kernel, both directions at
/// once: the caller sends the entries this kernel has not had from it and the
/// newest kernel sequence it saw. Only the kernel's owner may send it; every
/// entry is checked first and one refused entry refuses the request, so
/// nothing is stored. Watched as the `person_doc` kernel resource, whose
/// revision is the kernel's sequence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncPersonDocRequest {
    pub after: u64,
    /// Person document entries (`packages/kernel-client` `PersonDocEntry`).
    pub entries: Vec<serde_json::Value>,
}
