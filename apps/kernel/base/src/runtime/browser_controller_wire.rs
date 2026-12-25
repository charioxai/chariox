// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Browser controller wire snapshot types and cancellation signal shared across crates.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::session::CanonicalViewport;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserControllerProcessState {
    Stopped,
    Starting,
    Ready,
    Unhealthy,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserControllerProcessSnapshot {
    pub state: BrowserControllerProcessState,
    pub process_id: Option<u32>,
    pub diagnostic_code: Option<String>,
    pub runtime_generation: u64,
    pub restart_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserControllerReconciliation {
    pub process: BrowserControllerProcessSnapshot,
    pub browser: BrowserControllerBrowserSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserControllerResourceInventory {
    pub browser_ids: Vec<String>,
    pub profile_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserControllerBrowserSnapshot {
    pub browser_generation: u64,
    #[serde(default)]
    pub event_cursor: u64,
    pub tabs: Vec<BrowserControllerTabSnapshot>,
    pub focused_target_id: Option<String>,
    pub resource_inventory: BrowserControllerResourceInventory,
    pub viewport: BrowserControllerViewport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserControllerTabSnapshot {
    pub target_id: String,
    pub document_id: String,
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserControllerViewport {
    pub css_width: u32,
    pub css_height: u32,
    pub device_scale_factor: u32,
    pub desktop_pixel_width: u32,
    pub desktop_pixel_height: u32,
}

impl BrowserControllerBrowserSnapshot {
    pub fn validate(&self, expected_viewport: &CanonicalViewport) -> Result<(), String> {
        if self.browser_generation == 0 {
            return Err("browser controller returned zero browser generation".to_string());
        }
        self.resource_inventory.validate()?;
        if self.viewport.css_width != expected_viewport.css_width
            || self.viewport.css_height != expected_viewport.css_height
            || self.viewport.device_scale_factor != expected_viewport.device_scale_factor
            || self.viewport.desktop_pixel_width != expected_viewport.desktop_pixel_width
            || self.viewport.desktop_pixel_height != expected_viewport.desktop_pixel_height
        {
            return Err("browser controller did not apply the canonical viewport".to_string());
        }
        let mut target_ids = BTreeSet::new();
        for tab in &self.tabs {
            if tab.target_id.is_empty() || tab.document_id.is_empty() {
                return Err(
                    "browser controller returned an empty target or document identity".to_string(),
                );
            }
            if !target_ids.insert(tab.target_id.as_str()) {
                return Err(format!(
                    "browser controller returned duplicate target `{}`",
                    tab.target_id
                ));
            }
        }
        if let Some(focused_target_id) = &self.focused_target_id {
            if !target_ids.contains(focused_target_id.as_str()) {
                return Err(format!(
                    "browser controller focused unknown target `{focused_target_id}`"
                ));
            }
        }
        Ok(())
    }
}

impl BrowserControllerResourceInventory {
    pub fn validate(&self) -> Result<(), String> {
        validate_resource_identities(&self.browser_ids, "browser")?;
        validate_resource_identities(&self.profile_ids, "profile")?;
        Ok(())
    }
}

fn validate_resource_identities(identities: &[String], kind: &str) -> Result<(), String> {
    let mut unique = BTreeSet::new();
    for identity in identities {
        if identity.trim().is_empty() {
            return Err(format!(
                "browser controller returned an empty {kind} identity"
            ));
        }
        if !unique.insert(identity) {
            return Err(format!(
                "browser controller returned duplicate {kind} identity `{identity}`"
            ));
        }
    }
    if identities.len() != 1 {
        return Err(format!(
            "browser controller must observe exactly one {kind} identity, got {}",
            identities.len()
        ));
    }
    Ok(())
}

#[derive(Default)]
pub struct CancellationSignal {
    parent: Option<Arc<CancellationSignal>>,
    authority: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    pub requested: AtomicBool,
    pub stopped: AtomicBool,
    accepted: AtomicBool,
    fenced: AtomicBool,
}

impl CancellationSignal {
    pub fn for_authority(
        parent: Arc<Self>,
        authority: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            parent: Some(parent),
            authority: Some(Box::new(authority)),
            ..Self::default()
        }
    }

    pub fn request_cancel(&self) {
        self.requested.store(true, Ordering::Release);
    }

    pub fn requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
            || self
                .parent
                .as_ref()
                .is_some_and(|parent| parent.requested())
            || self
                .authority
                .as_ref()
                .is_some_and(|authority| !authority())
    }

    pub fn confirm_stop(&self) {
        self.accepted.store(true, Ordering::Release);
        self.stopped.store(true, Ordering::Release);
    }

    pub fn reject_after_stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }

    pub fn confirm_fence(&self) {
        self.fenced.store(true, Ordering::Release);
        self.confirm_stop();
    }

    pub fn fenced(&self) -> bool {
        self.fenced.load(Ordering::Acquire)
    }

    pub fn accepted(&self) -> bool {
        self.accepted.load(Ordering::Acquire)
    }
}
