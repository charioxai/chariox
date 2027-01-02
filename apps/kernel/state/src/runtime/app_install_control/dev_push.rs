// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Development enters the same durable reservation and pump as file installs.
use super::*;
use crate::{
    durable_state::app_installation_operations::{InstallInput, UpdateTarget},
    local::*,
};
use chariox_app_runtime::installation::channel::{AcquisitionSource, InstallationChannel};

impl AppInstallControl {
    pub(in crate::runtime) fn sign_private_build(
        &self,
        owner: &str,
        build: &mut crate::runtime::app_dev_push::Build,
    ) -> Result<(), &'static str> {
        use sha2::{Digest, Sha256};
        let Some(private) = &mut build.private else {
            return Ok(());
        };
        let _unlock = private.unlock.take_for_signing()?;
        let generation = private
            .update
            .as_ref()
            .map_or(0, |target| target.expected_generation);
        build.bytes = self.0.shared.preparation.sign_personal_release(
            owner,
            &build.bytes,
            generation,
            &private.owner_turn_active,
        )?;
        build.digest = format!("sha256:{:x}", Sha256::digest(&build.bytes));
        Ok(())
    }

    pub async fn dev_push_status(
        &self,
        owner: &str,
        session: &str,
        id: &str,
        personal_release: bool,
    ) -> Result<Option<LocalDaemonResponse>, AppRequestErrorCode> {
        let permit = self
            .0
            .shared
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| AppRequestErrorCode::Busy)?;
        let store = self.0.shared.store.clone();
        let (owner, session, id) = (owner.to_owned(), session.to_owned(), id.to_owned());
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            match store.first_app_install_status(&owner, &id) {
                Ok(value) => {
                    if !value.input.as_ref().is_some_and(|input| {
                        input.session_id == session
                            && (input.source == AcquisitionSource::DevPush
                                || (personal_release
                                    && input.personal_release
                                    && input.source == AcquisitionSource::LocalFile
                                    && input.owner_turn_consent.is_some()))
                    }) {
                        return Err(AppRequestErrorCode::NotFound);
                    }
                    Ok(Some(requests::projection(value)))
                }
                Err(InstallOperationError::NotFound) => Ok(None),
                Err(error) => Err(requests::code(error)),
            }
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
    }

    pub(in crate::runtime) async fn begin_built_dev_push(
        &self,
        owner: String,
        session: String,
        id: String,
        upload: String,
        build: crate::runtime::app_dev_push::Build,
    ) -> Result<(), AppRequestErrorCode> {
        let crate::runtime::app_dev_push::Build {
            digest,
            app_id,
            private,
            ..
        } = build;
        let permit = self
            .0
            .shared
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| AppRequestErrorCode::Busy)?;
        let store = self.0.shared.store.clone();
        let key = (owner.clone(), id.clone());
        let stopped = self.0.stopped.clone();
        let budget = AppOperationBudget::from_supervisor(move || stopped.load(Ordering::Acquire));
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let personal_release = private.is_some();
            let (source, target, owner_turn_consent) = match private {
                Some(project) => (
                    AcquisitionSource::LocalFile,
                    project.update,
                    Some(project.consent),
                ),
                None => (
                    AcquisitionSource::DevPush,
                    build_target(&store, &owner, &app_id, Some(&session))?,
                    None,
                ),
            };
            let input = InstallInput {
                source,
                personal_release,
                expected_upload_digest: (source == AcquisitionSource::DevPush)
                    .then(|| digest.clone()),
                session_id: session,
                upload_handle: upload,
                update: target,
                deployment: None,
                owner_turn_consent,
            };
            store
                .reserve_app_install(&owner, &id, input, &digest, budget)
                .map_err(requests::code)?;
            Ok::<_, AppRequestErrorCode>(())
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)??;
        self.notify(key);
        Ok(())
    }
}

pub(in crate::runtime) fn build_target(
    store: &crate::durable_state::DurableKernelStateStore,
    owner: &str,
    app_id: &str,
    dev_room: Option<&str>,
) -> Result<Option<UpdateTarget>, AppRequestErrorCode> {
    let mut after = None;
    let mut target = None;
    loop {
        let page = store
            .list_app_installations_without_copies(owner, after.as_deref(), 100)
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        for installation in page.installations {
            if installation.app_id == app_id
                && installation
                    .data_release()
                    .is_some_and(|active| match dev_room {
                        Some(session) => {
                            installation.channel == InstallationChannel::Dev
                                && installation.dev_room_id.as_deref() == Some(session)
                        }
                        None => {
                            installation.channel == InstallationChannel::Release
                                && active.release.publisher_id
                                    == chariox_app_package::v2::PERSONAL_PUBLISHER_ID
                        }
                    })
            {
                if target.is_some() {
                    return Err(AppRequestErrorCode::Conflict);
                }
                target = Some(UpdateTarget {
                    installation_id: installation.installation_id,
                    expected_generation: installation.generation,
                });
            }
        }
        after = page.next_cursor;
        if after.is_none() {
            break;
        }
    }
    Ok(target)
}
