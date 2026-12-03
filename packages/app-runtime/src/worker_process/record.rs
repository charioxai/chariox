use super::WorkerError;

pub(super) const CONTINUE: &[u8; 8] = b"CXAWGO01";
/// Sent instead of the ready record by a worker that cannot enter its OS
/// containment; it exits without running App code.
pub(super) const UNCONTAINED: &[u8; 8] = b"CXAWC001";

pub(super) enum PreparedLaunch {
    #[cfg(any(test, feature = "test-fixtures"))]
    Fixture(LaunchRecord),
    Gate {
        generation: String,
        entry_id: String,
        module_sha256: String,
    },
    Wasm {
        generation: String,
        installation: String,
        release_digest: String,
    },
    Node {
        generation: String,
        installation: String,
        release_digest: String,
    },
}
#[cfg(any(test, feature = "test-fixtures"))]
impl From<LaunchRecord> for PreparedLaunch {
    fn from(record: LaunchRecord) -> Self {
        Self::Fixture(record)
    }
}
impl PreparedLaunch {
    pub fn generation(&self) -> &str {
        match self {
            #[cfg(any(test, feature = "test-fixtures"))]
            Self::Fixture(record) => &record.generation,
            Self::Wasm { generation, .. }
            | Self::Node { generation, .. }
            | Self::Gate { generation, .. } => generation,
        }
    }
    pub fn installation(&self) -> &str {
        match self {
            #[cfg(any(test, feature = "test-fixtures"))]
            Self::Fixture(record) => &record.installation,
            Self::Wasm { installation, .. } | Self::Node { installation, .. } => installation,
            Self::Gate { entry_id, .. } => entry_id,
        }
    }
    pub fn release_digest(&self) -> &str {
        match self {
            #[cfg(any(test, feature = "test-fixtures"))]
            Self::Fixture(record) => &record.release_digest,
            Self::Wasm { release_digest, .. } | Self::Node { release_digest, .. } => release_digest,
            Self::Gate { module_sha256, .. } => module_sha256,
        }
    }
    pub fn encode(&self) -> Result<Vec<u8>, WorkerError> {
        match self {
            #[cfg(any(test, feature = "test-fixtures"))]
            Self::Fixture(record) => record.encode(),
            Self::Wasm { .. } | Self::Node { .. } | Self::Gate { .. } => {
                self.validate()?;
                Ok(Vec::new())
            }
        }
    }
    fn validate(&self) -> Result<(), WorkerError> {
        let generation = self
            .generation()
            .parse::<u64>()
            .map_err(|_| WorkerError::Identity)?;
        if generation == 0
            || generation > i64::MAX as u64
            || generation.to_string() != self.generation()
            || self.installation().is_empty()
            || self.installation().len() > 128
            || !self
                .installation()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            || self.release_digest().len() != 71
            || !self.release_digest().starts_with("sha256:")
            || !self.release_digest()[7..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(WorkerError::Identity);
        }
        Ok(())
    }
    pub fn ready(&self) -> Vec<u8> {
        let mut frame = if matches!(self, Self::Gate { .. }) {
            b"CXGWR001".to_vec()
        } else {
            b"CXAWR001".to_vec()
        };
        for value in [
            self.generation(),
            self.installation(),
            &self.release_digest()[7..],
        ] {
            string(&mut frame, value);
        }
        frame
    }
}

/// Internal native ABI, never deserialized from a terminal or App request.
#[cfg(any(test, feature = "test-fixtures"))]
pub(super) struct LaunchRecord {
    pub generation: String,
    pub installation: String,
    pub release_digest: String,
    pub roots: [String; 4],
    pub bootstrap: String,
    pub nofile: u32,
    pub cpu_seconds: u32,
    pub heap_mib: u32,
    pub v8_threads: u32,
    pub max_file_bytes: u64,
}

#[cfg(any(test, feature = "test-fixtures"))]
impl LaunchRecord {
    pub fn encode(&self) -> Result<Vec<u8>, WorkerError> {
        let generation = self
            .generation
            .parse::<u64>()
            .map_err(|_| WorkerError::Preparation)?;
        if generation == 0
            || generation > i64::MAX as u64
            || generation.to_string() != self.generation
            || self.installation.is_empty()
            || self.installation.len() > 128
            || !self
                .installation
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            || self.release_digest.len() != 71
            || !self.release_digest.starts_with("sha256:")
            || !self.release_digest[7..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !(32..=4096).contains(&self.nofile)
            || !(1..=86400).contains(&self.cpu_seconds)
            || !(16..=65536).contains(&self.heap_mib)
            || !(1..=4).contains(&self.v8_threads)
            || !(1..=1_u64 << 40).contains(&self.max_file_bytes)
            || self.bootstrap.is_empty()
            || self.bootstrap.len() > 262144
            || self.bootstrap.contains('\0')
        {
            return Err(WorkerError::Preparation);
        }
        for (index, root) in self.roots.iter().enumerate() {
            if !root.starts_with('/')
                || root.len() < 2
                || root.len() > 1024
                || root.bytes().any(|b| b.is_ascii_control())
                || root
                    .split('/')
                    .skip(1)
                    .any(|component| matches!(component, "" | "." | ".."))
                || self.roots[..index].iter().any(|other| {
                    root == other
                        || root.starts_with(&format!("{other}/"))
                        || other.starts_with(&format!("{root}/"))
                })
            {
                return Err(WorkerError::Preparation);
            }
        }
        let mut payload = Vec::new();
        for value in [
            self.nofile,
            self.cpu_seconds,
            self.heap_mib,
            self.v8_threads,
        ] {
            payload.extend_from_slice(&value.to_be_bytes());
        }
        payload.extend_from_slice(&self.max_file_bytes.to_be_bytes());
        for value in [
            &self.generation,
            &self.installation,
            &self.release_digest[7..],
            &self.roots[0],
            &self.roots[1],
            &self.roots[2],
            &self.roots[3],
            &self.bootstrap,
        ] {
            string(&mut payload, value);
        }
        if payload.len() > 280000 {
            return Err(WorkerError::Preparation);
        }
        let mut frame = Vec::with_capacity(payload.len() + 12);
        frame.extend_from_slice(b"CXAWL001");
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(&payload);
        Ok(frame)
    }
}

fn string(output: &mut Vec<u8>, value: &str) {
    output.extend_from_slice(&(value.len() as u32).to_be_bytes());
    output.extend_from_slice(value.as_bytes());
}
