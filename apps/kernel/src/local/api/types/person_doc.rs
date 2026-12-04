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

/// Local 1031: one file of the person's is at most this large, checked where it enters this kernel.
pub const PERSON_ASSET_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Local 1031: all of the person's files on this kernel together are at most this large.
pub const PERSON_ASSETS_MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Local 1031: one `ReadPersonAsset` answer or `WritePersonAsset` chunk carries at most this many
/// bytes (512 KiB; ~699 KB in base64, fitting under both the relay's 768 KiB small-request bound
/// and its 1 MiB reply ceiling).
pub const PERSON_ASSET_CHUNK_BYTES: u64 = 512 * 1024;

/// Local 1031: up to `PERSON_ASSET_CHUNK_BYTES` of a person asset this kernel holds, from `offset`.
/// Owner only, as `SyncPersonDoc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadPersonAssetRequest {
    /// The asset reference's sha256 (lowercase hex).
    pub sha256: String,
    pub offset: u64,
}

/// Local 1031: one chunk of an upload of the file an asset reference names. Chunks continue at the
/// bytes this kernel has of the upload (several may be in flight; one ahead waits briefly for those
/// before it), and a chunk it already has changes nothing, so an interrupted upload resumes at the
/// answer's `received`. The file is kept when its last chunk lands and its bytes hash to `sha256`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WritePersonAssetRequest {
    /// The asset reference's sha256 (lowercase hex).
    pub sha256: String,
    /// The whole file's size, as in the asset reference.
    pub size: u64,
    pub offset: u64,
    /// At most `PERSON_ASSET_CHUNK_BYTES` once decoded.
    pub data_base64: String,
}

impl std::fmt::Debug for WritePersonAssetRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WritePersonAssetRequest")
            .field("sha256", &self.sha256)
            .field("size", &self.size)
            .field("offset", &self.offset)
            .field("encoded_bytes", &self.data_base64.len())
            .finish()
    }
}
