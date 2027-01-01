// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Each machine reads the same archive, even for a security-only subscription.
use super::{KernelRuntimeState, GENERATOR};
use crate::config::EventGeneratorManagementTarget;
use crate::durable_state::workflow_notifications::software_updates::{archive, progress::Follow};
use crate::runtime::event_catalog_control::{
    aegs_management_agent_builder, event_generator_detail,
};
use crate::session::unix_epoch_ms;
use std::io::Read;
use std::sync::atomic::Ordering;
use std::time::Duration;
use url::Url;

struct Archive {
    agent: ureq::Agent,
    root: Url,
}

impl Archive {
    fn new(target: &EventGeneratorManagementTarget) -> Result<Self, String> {
        let url = Url::parse(&target.url).map_err(|_| "Invalid Software updates URL")?;
        let local = !target.registry_discovered
            && url.scheme() == "http"
            && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
        if (!local && url.scheme() != "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("Software updates requires an HTTPS service origin".into());
        }
        let root = url
            .join("/public/")
            .map_err(|_| "Invalid Software updates origin")?;
        let agent = aegs_management_agent_builder(target)
            .redirects(0)
            .timeout(Duration::from_secs(30))
            .build();
        Ok(Self { agent, root })
    }

    // Only the literal index and names derived from verified descriptors reach here.
    fn get(&self, name: &str, limit: usize) -> Result<Vec<u8>, String> {
        let url = self
            .root
            .join(name)
            .map_err(|_| "Invalid Software updates file name")?;
        let response = self
            .agent
            .get(url.as_str())
            .set("Accept-Encoding", "identity")
            .call()
            .map_err(|_| "Could not download Software updates. Retrying.")?;
        if response.status() != 200 {
            return Err(format!(
                "Software updates returned HTTP {}",
                response.status()
            ));
        }
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Software updates download was interrupted")?;
        if bytes.len() > limit {
            return Err("Software updates download exceeds the size limit".into());
        }
        Ok(bytes)
    }
}

impl KernelRuntimeState {
    async fn archive_target(&self) -> Result<EventGeneratorManagementTarget, String> {
        let config = &self.owned.config_projection;
        if let Some(target) = config
            .snapshot()
            .event_generator_management_targets
            .get(GENERATOR)
        {
            return Ok(target.clone());
        }
        let detail = event_generator_detail(config, GENERATOR, None)
            .await
            .map_err(|e| e.to_string())?;
        if detail.summary.generator_id != GENERATOR
            || detail.summary.publisher.id != "dev.chariox"
            || detail.authorization["kind"] != "none"
        {
            return Err("Unexpected Software updates catalog entry".into());
        }
        let url = detail
            .summary
            .management_url
            .ok_or("Software updates archive unavailable")?;
        Ok(EventGeneratorManagementTarget {
            url,
            registry_discovered: true,
        })
    }

    pub(super) async fn refresh_software_archive(
        &self,
        connection: (String, String),
    ) -> Result<(), String> {
        let owner = self.kernel_owner_user_id();
        let store = &self.owned.durable_state_store;
        let kernel = self.owned.config_projection.snapshot().daemon_id;
        let mut projects = Vec::new();
        for user in self.feed_owners()? {
            for project in self
                .owned
                .followed_software_projects(&user)
                .map_err(|e| e.to_string())?
            {
                projects.push(Follow::load(store, &kernel, project).map_err(|e| e.to_string())?);
            }
        }
        let Some(start) = projects.iter().map(Follow::next_hour).min() else {
            return Ok(());
        };
        let announcement = store
            .announced_software_hour(&owner)
            .map_err(|e| e.to_string())?;
        let now = unix_epoch_ms() / 3_600_000;
        let refresh = &self.owned.software_archive_refresh;
        if !refresh.swap(false, Ordering::AcqRel)
            && start >= now
            && announcement.is_none_or(|a| a < start)
            && !projects.iter().any(Follow::needs_refresh)
        {
            return Ok(());
        }
        // A reconnect also refreshes this hour's warnings, including after a
        // failed final download when all complete hours are already durable.
        let result = self
            .download_software_hours(owner, connection, kernel, start, projects)
            .await;
        if result.is_err() {
            refresh.store(true, Ordering::Release);
        }
        result
    }

    async fn download_software_hours(
        &self,
        owner: String,
        connection: (String, String),
        kernel: String,
        start: u64,
        mut projects: Vec<Follow>,
    ) -> Result<(), String> {
        let target = self.archive_target().await?;
        let archive = std::sync::Arc::new(Archive::new(&target)?);
        let still_active = || -> Result<bool, String> {
            Ok(self.kernel_owner_user_id() == owner
                && self.feed_connection()?.as_ref() == Some(&connection))
        };
        if !still_active()? {
            return Ok(());
        }
        let index_reader = archive.clone();
        let files = tokio::task::spawn_blocking(move || {
            let index = index_reader.get("index.json", archive::MAX_INDEX_BYTES)?;
            archive::catch_up(&index, start)
        })
        .await
        .map_err(|e| e.to_string())??;
        let behind = files
            .last()
            .is_some_and(|file| file.hour() < unix_epoch_ms() / 3_600_000);
        let mut failure = None;
        // Never leave an entire week's catch-up running in a detached
        // blocking task if the delivery connector shuts down.
        for file in files {
            if !still_active()? {
                return Ok(());
            }
            if !projects.iter().any(|project| project.needs(&file)) {
                continue;
            }
            let reader = archive.clone();
            let (file, facts) = tokio::task::spawn_blocking(move || {
                let bytes = reader.get(&file.name(), archive::MAX_DOWNLOAD_BYTES)?;
                file.decode(&bytes).map(|facts| (file, facts))
            })
            .await
            .map_err(|e| e.to_string())??;
            if !still_active()? {
                return Ok(());
            }
            let state = self.clone();
            let home = kernel.clone();
            // The archive is downloaded once. Only projects that accepted this
            // file can progress to later files in the same pass.
            (projects, failure) = tokio::task::spawn_blocking(move || {
                let store = &state.owned.durable_state_store;
                projects.retain_mut(|project| match project.apply(store, &home, &file, &facts) {
                    Ok(()) => true,
                    Err(error) => {
                        failure.get_or_insert(error.to_string());
                        false
                    }
                });
                (projects, failure)
            })
            .await
            .map_err(|e| e.to_string())?;
        }
        if behind {
            failure.get_or_insert_with(|| {
                "Software updates is waiting for the next hourly file.".to_owned()
            });
        }
        failure.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn software_updates_archive_uses_only_the_management_origin() {
        let mut target = EventGeneratorManagementTarget {
            url: "https://updates.example.org/v1".to_string(),
            registry_discovered: true,
        };
        assert_eq!(
            Archive::new(&target).unwrap().root.as_str(),
            "https://updates.example.org/public/"
        );
        for invalid in [
            "http://updates.example.org",
            "https://updates.example.org/?name=x",
            "http://127.0.0.1:8080",
        ] {
            target.url = invalid.into();
            assert!(Archive::new(&target).is_err());
        }
        target.registry_discovered = false;
        assert!(Archive::new(&target).is_ok());
    }
}
