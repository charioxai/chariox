use std::path::PathBuf;

use serde::{Deserialize, Serialize};

const MAX_UPLOAD_FILES: usize = 20;
const MAX_UPLOAD_PATH_BYTES: usize = 4_096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "UncheckedDownloadCancellation")]
pub struct BrowserDownloadCancellation {
    pub browser_generation: u64,
    pub guid: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UncheckedDownloadCancellation {
    browser_generation: u64,
    guid: String,
}

impl TryFrom<UncheckedDownloadCancellation> for BrowserDownloadCancellation {
    type Error = String;
    fn try_from(value: UncheckedDownloadCancellation) -> Result<Self, Self::Error> {
        Self::new(value.browser_generation, value.guid)
    }
}

impl BrowserDownloadCancellation {
    pub fn new(browser_generation: u64, guid: String) -> Result<Self, String> {
        if browser_generation == 0
            || browser_generation > 9_007_199_254_740_991
            || guid.is_empty()
            || guid.len() > 128
            || !guid
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(
                "download cancellation requires a bounded observed GUID and browser generation"
                    .into(),
            );
        }
        Ok(Self {
            browser_generation,
            guid,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserControllerDownloadCancellationResult {
    pub browser_generation: u64,
    pub guid: String,
    pub cancellation_requested: bool,
}

impl BrowserControllerDownloadCancellationResult {
    pub fn validate(&self, request: &BrowserDownloadCancellation) -> Result<(), String> {
        if self.browser_generation != request.browser_generation
            || self.guid != request.guid
            || !self.cancellation_requested
        {
            return Err(
                "browser controller returned a mismatched download cancellation acknowledgement"
                    .into(),
            );
        }
        Ok(())
    }
}

// MP-08/MP-10/MP-11: configured paths and approved opaque bytes share receipts.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum BrowserUploadFiles {
    Paths(Vec<PathBuf>),
    Artifacts {
        artifacts: Vec<crate::runtime::browser_artifact::BrowserArtifactBytes>,
    },
}
impl<'de> Deserialize<'de> for BrowserUploadFiles {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged, deny_unknown_fields)]
        enum Wire {
            Paths(Vec<PathBuf>),
            Artifacts {
                artifacts: Vec<crate::runtime::browser_artifact::BrowserArtifactBytes>,
            },
        }
        match Wire::deserialize(deserializer)? {
            Wire::Paths(paths) => Self::new(paths),
            Wire::Artifacts { artifacts } => Self::from_artifacts(artifacts),
        }
        .map_err(serde::de::Error::custom)
    }
}
impl std::fmt::Debug for BrowserUploadFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserUploadFiles")
            .field("file_count", &self.file_count())
            .finish()
    }
}
impl BrowserUploadFiles {
    pub fn new(paths: Vec<PathBuf>) -> Result<Self, String> {
        if paths.is_empty() || paths.len() > MAX_UPLOAD_FILES {
            return Err("invalid Browser upload file count".into());
        }
        for path in &paths {
            let value = path
                .to_str()
                .ok_or("browser upload paths must be valid UTF-8")?;
            if !path.is_absolute() || value.len() > MAX_UPLOAD_PATH_BYTES || value.contains('\0') {
                return Err("browser upload paths must be bounded absolute paths".into());
            }
        }
        Ok(Self::Paths(paths))
    }
    pub fn from_artifacts(
        artifacts: Vec<crate::runtime::browser_artifact::BrowserArtifactBytes>,
    ) -> Result<Self, String> {
        if artifacts.is_empty() || artifacts.len() > MAX_UPLOAD_FILES {
            return Err("invalid Browser upload artifact count".into());
        }
        let mut total = 0;
        for artifact in &artifacts {
            total += artifact.decode()?.len();
        }
        if total > crate::runtime::browser_artifact::MAX_BROWSER_ARTIFACT_BYTES {
            return Err("Browser upload artifact byte bound exceeded".into());
        }
        Ok(Self::Artifacts { artifacts })
    }
    pub fn file_count(&self) -> usize {
        match self {
            Self::Paths(paths) => paths.len(),
            Self::Artifacts { artifacts } => artifacts.len(),
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn controller_paths(&self) -> Vec<&str> {
        match self {
            Self::Paths(paths) => paths.iter().filter_map(|p| p.to_str()).collect(),
            _ => vec![],
        }
    }
    pub fn controller_params(&self) -> serde_json::Value {
        match self {
            Self::Paths(paths) => serde_json::json!({ "file_paths": paths }),
            Self::Artifacts { artifacts } => serde_json::json!({ "artifact_files": artifacts }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserControllerDownloadsResult {
    pub browser_generation: u64,
    pub target_id: String,
    pub document_id: String,
    pub enabled: bool,
}

impl BrowserControllerDownloadsResult {
    pub fn validate(&self, target_id: &str, document_id: &str) -> Result<(), String> {
        if self.browser_generation == 0 || !self.enabled {
            return Err("browser controller did not enable downloads".to_string());
        }
        validate_identity(&self.target_id, &self.document_id, target_id, document_id)
    }

    pub fn into_room_result(
        self,
        session_id: String,
        environment_id: String,
        runtime_generation: u64,
        tab_id: String,
        document_revision: u64,
    ) -> RoomBrowserDownloadsResult {
        RoomBrowserDownloadsResult {
            session_id,
            environment_id,
            runtime_generation,
            tab_id,
            document_revision,
            enabled: self.enabled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomBrowserDownloadsResult {
    pub session_id: String,
    pub environment_id: String,
    pub runtime_generation: u64,
    pub tab_id: String,
    pub document_revision: u64,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserControllerUploadResult {
    pub browser_generation: u64,
    pub target_id: String,
    pub document_id: String,
    pub file_count: usize,
    pub total_bytes: u64,
}

impl BrowserControllerUploadResult {
    pub fn validate(
        &self,
        target_id: &str,
        document_id: &str,
        expected_file_count: usize,
    ) -> Result<(), String> {
        if self.browser_generation == 0 || self.file_count != expected_file_count {
            return Err("browser controller changed the upload file count".to_string());
        }
        validate_identity(&self.target_id, &self.document_id, target_id, document_id)
    }

    pub fn into_room_result(
        self,
        session_id: String,
        environment_id: String,
        runtime_generation: u64,
        tab_id: String,
        document_revision: u64,
        element_ref: String,
    ) -> RoomBrowserUploadResult {
        RoomBrowserUploadResult {
            session_id,
            environment_id,
            runtime_generation,
            tab_id,
            document_revision,
            element_ref,
            file_count: self.file_count,
            total_bytes: self.total_bytes,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomBrowserUploadResult {
    pub session_id: String,
    pub environment_id: String,
    pub runtime_generation: u64,
    pub tab_id: String,
    pub document_revision: u64,
    pub element_ref: String,
    pub file_count: usize,
    pub total_bytes: u64,
}

fn validate_identity(
    target_id: &str,
    document_id: &str,
    expected_target_id: &str,
    expected_document_id: &str,
) -> Result<(), String> {
    if target_id != expected_target_id || document_id != expected_document_id {
        return Err("browser controller changed target or document identity".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::BrowserUploadFiles;

    #[test]
    fn download_cancellation_requires_observed_identity_and_matching_acknowledgement() {
        use super::{BrowserControllerDownloadCancellationResult, BrowserDownloadCancellation};
        for value in [
            serde_json::json!({"browser_generation":0,"guid":"download-a"}),
            serde_json::json!({"browser_generation":1,"guid":"../private"}),
            serde_json::json!({"browser_generation":1,"guid":""}),
            serde_json::json!({"browser_generation":1,"guid":"x".repeat(129)}),
        ] {
            assert!(serde_json::from_value::<BrowserDownloadCancellation>(value).is_err());
        }
        let cancellation: BrowserDownloadCancellation =
            serde_json::from_value(serde_json::json!({"browser_generation":2,"guid":"download-a"}))
                .unwrap();
        let mut result = BrowserControllerDownloadCancellationResult {
            browser_generation: 2,
            guid: "download-a".into(),
            cancellation_requested: true,
        };
        assert!(result.validate(&cancellation).is_ok());
        result.guid = "download-b".into();
        assert!(result.validate(&cancellation).is_err());
        result.guid = "download-a".into();
        result.browser_generation = 1;
        assert!(result.validate(&cancellation).is_err());
        result.browser_generation = 2;
        result.cancellation_requested = false;
        assert!(result.validate(&cancellation).is_err());
    }

    #[test]
    fn upload_files_require_bounded_absolute_utf8_paths() {
        let files = BrowserUploadFiles::new(vec![PathBuf::from("/workspace/report.txt")])
            .expect("safe upload path");
        assert_eq!(files.controller_paths(), vec!["/workspace/report.txt"]);
        assert!(BrowserUploadFiles::new(Vec::new()).is_err());
        assert!(BrowserUploadFiles::new(vec![PathBuf::from("relative.txt")]).is_err());
        assert!(BrowserUploadFiles::new(
            (0..21)
                .map(|index| PathBuf::from(format!("/workspace/{index}")))
                .collect(),
        )
        .is_err());
    }
}
